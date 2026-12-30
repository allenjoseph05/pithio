//! `pithio dashboard [--port N] [--no-open] [--config FILE]`: a page on this machine that shows what pithio did.
//!
//! Serves one built-in page (`dashboard.html`) and a small JSON API from the store and the savings log. Security:
//! listens on 127.0.0.1 only; every API call needs the random token from the printed address (sent as a header, so a
//! page on another site cannot call it without a CORS preflight, which is never answered); the Host header must name
//! this address (no DNS rebinding); responses carry a strict Content-Security-Policy and are never cached. Nothing is
//! fetched from or sent to the internet.

use crate::cli;
use pithio_core::pipeline;
use pithio_core::store::Store;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

mod jsonl;
mod meter;
mod usage;

use meter::MeterIndex;
use usage::UsageIndex;

const PAGE: &str = include_str!("dashboard.html");
const OVERVIEW: &str = include_str!("dashboard-overview.js");
const OVERVIEW_STYLES: &str = include_str!("dashboard-overview.css");
const USAGE: &str = "usage: pithio dashboard [--port N] [--no-open] [--config FILE]";
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct State {
    root: PathBuf,
    token: String,
    hosts: [String; 2],
    meter: Mutex<MeterIndex>,
    usage: Mutex<UsageIndex>,
    diagnosis: Mutex<()>,
}

pub fn main(args: &[&str]) -> i32 {
    let (mut port, mut open, mut config) = (0u16, true, None);
    let mut rest = args;
    while !rest.is_empty() {
        rest = match rest {
            ["--port", n, tail @ ..] => match n.parse() {
                Ok(p) => {
                    port = p;
                    tail
                }
                Err(_) => {
                    eprintln!("{USAGE}");
                    return 2;
                }
            },
            ["--no-open", tail @ ..] => {
                open = false;
                tail
            }
            ["--config", c, tail @ ..] => {
                config = Some(*c);
                tail
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        };
    }
    let root = match config {
        None => cli::home(),
        Some(c) => match crate::gateway::store_dir(c) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("pithio: {e}");
                return 1;
            }
        },
    };
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("pithio: cannot listen on 127.0.0.1:{port}: {e}");
            return 1;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        eprintln!("pithio: no random source for the access token");
        return 1;
    }
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let state = Arc::new(State {
        root,
        hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        token,
        meter: Mutex::default(),
        usage: Mutex::default(),
        diagnosis: Mutex::default(),
    });
    let url = format!("http://127.0.0.1:{port}/?t={}", state.token);
    println!("pithio dashboard: {url}");
    println!("Only this computer can open it. Press Ctrl+C to stop.");
    if open {
        open_browser(&url);
    }
    for stream in listener.incoming().flatten() {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(stream, &state)));
        });
    }
    0
}

fn open_browser(url: &str) {
    let spawned = if cfg!(windows) {
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if spawned.is_err() {
        println!("Open the address above in your browser.");
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Value,
}

fn query_param(query: &str, key: &str) -> Option<String> {
    let raw = query.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let mut reader = BufReader::new(stream.take(128 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let len: usize = headers.get("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let body = if len > 0 && len <= 64 * 1024 {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).ok()?;
        serde_json::from_slice(&buf).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Some(Request { method, path, query, headers, body })
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nContent-Security-Policy: {CSP}\r\n\
X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn json_reply(stream: &mut TcpStream, v: &Value) {
    respond(stream, "200 OK", "application/json; charset=utf-8", v.to_string().as_bytes());
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn serve(mut stream: TcpStream, st: &State) {
    let Some(req) = read_request(&mut stream) else { return };
    let host_ok = req.headers.get("host").is_some_and(|h| st.hosts.iter().any(|x| x == h));
    if !host_ok {
        respond(&mut stream, "421 Misdirected Request", "text/plain", b"wrong host");
        return;
    }
    if let Some(origin) = req.headers.get("origin") {
        if !st.hosts.iter().any(|h| origin == &format!("http://{h}")) {
            respond(&mut stream, "403 Forbidden", "text/plain", b"cross-site request refused");
            return;
        }
    }
    if req.method == "GET" && req.path == "/" {
        let token_ok = req.query.split('&').any(|kv| kv.strip_prefix("t=").is_some_and(|t| same(t, &st.token)));
        if !token_ok {
            respond(
                &mut stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                b"Open the full address that pithio dashboard printed (it carries an access token).",
            );
            return;
        }
        static EMBEDDED: OnceLock<String> = OnceLock::new();
        let page = EMBEDDED.get_or_init(|| {
            PAGE.replace(
                r#"<link rel="stylesheet" href="dashboard-overview.css">"#,
                &format!("<style>{OVERVIEW_STYLES}</style>"),
            )
            .replace(r#"<script src="dashboard-overview.js"></script>"#, &format!("<script>{OVERVIEW}</script>"))
        });
        respond(&mut stream, "200 OK", "text/html; charset=utf-8", page.as_bytes());
        return;
    }
    if req.method == "GET" && req.path == "/api/events" {
        let token_ok = query_param(&req.query, "t").is_some_and(|t| same(&t, &st.token));
        if !token_ok {
            respond(&mut stream, "403 Forbidden", "text/plain", b"missing or wrong token");
            return;
        }
        events(stream, st);
        return;
    }
    if req.method == "GET" && req.path == "/favicon.ico" {
        respond(&mut stream, "204 No Content", "text/plain", b"");
        return;
    }
    if req.method == "GET" {
        let asset: Option<(&str, &[u8])> = match req.path.as_str() {
            "/dashboard-mark.svg" => Some(("image/svg+xml", include_bytes!("dashboard-mark.svg"))),
            "/dashboard-instrument-sans.woff2" => {
                Some(("font/woff2", include_bytes!("dashboard-instrument-sans.woff2")))
            }
            "/dashboard-ibm-plex-mono.woff2" => Some(("font/woff2", include_bytes!("dashboard-ibm-plex-mono.woff2"))),
            "/dashboard-instrument-OFL.txt" => {
                Some(("text/plain; charset=utf-8", include_bytes!("../../dashboard/Instrument-Sans-OFL.txt")))
            }
            "/dashboard-ibm-plex-OFL.txt" => {
                Some(("text/plain; charset=utf-8", include_bytes!("../../dashboard/IBM-Plex-Mono-OFL.txt")))
            }
            _ => None,
        };
        if let Some((kind, body)) = asset {
            respond(&mut stream, "200 OK", kind, body);
            return;
        }
    }
    if !req.headers.get("x-pithio-token").is_some_and(|t| same(t, &st.token)) {
        respond(&mut stream, "403 Forbidden", "text/plain", b"missing or wrong token");
        return;
    }
    let Ok(store) = Store::new(&st.root) else {
        respond(&mut stream, "500 Internal Server Error", "text/plain", b"cannot open the store");
        return;
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/state") => json_reply(&mut stream, &state(st, &store)),
        ("GET", "/api/outputs") => {
            let rows = {
                let mut meter = st.meter.lock().unwrap();
                meter.refresh(&st.root, crate::gain::now());
                meter.activity(
                    &store,
                    query_param(&req.query, "before").as_deref(),
                    &query_param(&req.query, "q").unwrap_or_default(),
                    query_param(&req.query, "unchanged").as_deref() == Some("1"),
                )
            };
            json_reply(&mut stream, &rows);
        }
        ("POST", "/api/pause") | ("POST", "/api/resume") => {
            match cli::set_paused(req.body["app"].as_str(), req.path == "/api/pause") {
                Ok(()) => json_reply(&mut stream, &json!({"paused": cli::paused(), "paused_apps": cli::paused_apps()})),
                Err(e) => respond(&mut stream, "500 Internal Server Error", "text/plain", e.to_string().as_bytes()),
            }
        }
        ("GET", "/api/usage") => {
            let (api, days) = usage_range(&req.query);
            let page = query_param(&req.query, "page").and_then(|n| n.parse().ok()).unwrap_or(0);
            let result = st.usage.lock().unwrap().page(api, days, crate::gain::now(), page);
            json_reply(&mut stream, &result);
        }
        ("GET", "/api/diagnose") => {
            let Ok(_one_at_a_time) = st.diagnosis.try_lock() else {
                respond(&mut stream, "429 Too Many Requests", "text/plain", b"Spend analysis is already running.");
                return;
            };
            let (api, days) = usage_range(&req.query);
            let mut r = match api {
                usage::Source::Api => crate::diagnose::run_api(days),
                usage::Source::Codex => crate::diagnose::run_codex(days),
                usage::Source::Sessions => crate::diagnose::run(days, None),
            };
            if let Some(fields) = r.as_object_mut() {
                fields.retain(|key, _| matches!(key.as_str(), "parts" | "findings" | "subagents"));
            }
            json_reply(&mut stream, &r);
        }
        ("POST", "/api/settings") => match save_settings(&req.body) {
            Ok(v) => json_reply(&mut stream, &v),
            Err(e) => respond(&mut stream, "400 Bad Request", "text/plain; charset=utf-8", e.as_bytes()),
        },
        ("POST", "/api/forget") => {
            let n = store.forget();
            json_reply(&mut stream, &json!({"removed": n}));
        }
        ("GET", p) if p.starts_with("/api/output/") => match output(&store, &p["/api/output/".len()..]) {
            Some(v) => json_reply(&mut stream, &v),
            None => respond(&mut stream, "404 Not Found", "text/plain", b"not stored"),
        },
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

fn usage_range(query: &str) -> (usage::Source, u64) {
    let api = match query_param(query, "source").as_deref() {
        Some("api") => usage::Source::Api,
        Some("codex") => usage::Source::Codex,
        _ => usage::Source::Sessions,
    };
    let days = query_param(query, "days").and_then(|d| d.parse().ok()).filter(|n| [0, 7, 30].contains(n)).unwrap_or(30);
    (api, days)
}

fn events(mut stream: TcpStream, st: &State) {
    let head = "HTTP/1.1 200 OK
Content-Type: text/event-stream
Cache-Control: no-store
X-Content-Type-Options: nosniff
Connection: keep-alive

";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mark = || {
        let stamp = |p: std::path::PathBuf| std::fs::metadata(p).map(|m| (m.len(), m.modified().ok())).ok();
        let side = st.root.join(pithio_core::store::SANDBOX);
        let logs = [st.root.join("savings.jsonl"), side.join("savings.jsonl"), st.root.join(meter::CALLS)].map(stamp);
        let originals = (stamp(st.root.join("originals")), stamp(side.join("originals")));
        (logs, originals, cli::paused(), cli::paused_apps())
    };
    let mut last = mark();
    let mut quiet = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let now = mark();
        let msg = if now != last {
            last = now;
            quiet = 0;
            "data: changed

"
        } else {
            quiet += 1;
            if quiet < 15 {
                continue;
            }
            quiet = 0;
            ": still here

"
        };
        if stream.write_all(msg.as_bytes()).and_then(|_| stream.flush()).is_err() {
            return;
        }
    }
}

fn state(st: &State, store: &Store) -> Value {
    let now = crate::gain::now();
    let (history, gain, recent) = {
        let mut meter = st.meter.lock().unwrap();
        meter.refresh(&st.root, now);
        meter.overview(store, now)
    };
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "gain": gain,
        "history": history,
        "paused": cli::paused(),
        "paused_apps": cli::paused_apps(),
        "settings": settings_json(),
        "records": recent,
        "problems": problems(),
    })
}

fn problems() -> Vec<String> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>> = std::sync::Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match cache.as_ref() {
        Some((at, list)) if at.elapsed() < std::time::Duration::from_secs(300) => list.clone(),
        _ => {
            let list = crate::doctor::failures();
            *cache = Some((std::time::Instant::now(), list.clone()));
            list
        }
    }
}

fn output(store: &Store, handle: &str) -> Option<Value> {
    let original = store.original_text(handle)?;
    let (shown, reconstructed) = match store.shown(handle) {
        Some(s) => (s, false),
        None => {
            let dir = tempfile::tempdir().ok()?;
            let scratch = Store::new(dir.path()).ok()?;
            (pipeline::process(&original, &scratch, &cli::settings(), None).ok()?.text, true)
        }
    };
    let shown_tokens = pithio_core::formats::tokens::ntok(&shown);
    Some(json!({
        "original": original, "shown": shown, "shown_tokens": shown_tokens,
        "reconstructed": reconstructed,
    }))
}

const EDITABLE: [(&str, &str, u64, u64); 3] =
    [("retention_days", "days", 1, 30), ("html_links", "bool", 0, 1), ("terse", "bool", 0, 1)];

fn settings_json() -> Value {
    let (s, d) = (cli::settings(), pipeline::Settings::default());
    let pick = |s: &pipeline::Settings| json!({"html_links": s.html_links});
    let (mut current, mut defaults) = (pick(&s), pick(&d));
    current["retention_days"] = json!(pithio_core::store::retention_days(&cli::home()));
    defaults["retention_days"] = json!(pithio_core::store::DEFAULT_RETENTION_DAYS);
    current["terse"] = json!(cli::terse_on());
    defaults["terse"] = json!(false);
    json!({"current": current, "defaults": defaults, "file": crate::gateway::default_config().display().to_string()})
}

fn save_settings(body: &Value) -> Result<Value, String> {
    let path = crate::gateway::default_config();
    let mut cfg: Value = match std::fs::read_to_string(&path) {
        Ok(t) => serde_json::from_str(t.trim_start_matches('\u{feff}'))
            .map_err(|_| format!("{} is not valid JSON; fix or delete it first", path.display()))?,
        Err(_) => json!({}),
    };
    let top = cfg.as_object_mut().ok_or("the config file is not a JSON object")?;
    let st = top.entry("settings").or_insert(json!({})).as_object_mut().ok_or("\"settings\" is not an object")?;
    if body["reset"] == true {
        for (k, ..) in EDITABLE {
            st.remove(k);
        }
    } else {
        for (k, v) in body.as_object().ok_or("expected an object")? {
            let (_, kind, lo, hi) = EDITABLE.iter().find(|e| e.0 == k).ok_or(format!("unknown setting {k}"))?;
            match (*kind, v) {
                ("days", Value::Number(n)) if n.as_u64().is_some_and(|x| [1, 7, 30].contains(&x)) => {
                    st.insert(k.clone(), v.clone());
                }
                ("days", _) => return Err(format!("{k} must be 1, 7 or 30")),
                ("int", Value::Number(n)) if n.as_u64().is_some_and(|x| (*lo..=*hi).contains(&x)) => {
                    st.insert(k.clone(), v.clone());
                }
                ("int", _) => return Err(format!("{k} must be a whole number from {lo} to {hi}")),
                ("bool", Value::Bool(_)) => {
                    st.insert(k.clone(), v.clone());
                }
                _ => return Err(format!("{k} must be on or off")),
            }
        }
    }
    let dir = path.parent().ok_or("no config folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all((serde_json::to_string_pretty(&cfg).unwrap() + "\n").as_bytes()).map_err(|e| e.to_string())?;
    tmp.persist(&path).map_err(|e| e.to_string())?;
    Ok(settings_json())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pithio_core::usage::meter::Meter;

    fn start() -> (u16, String, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State {
            root: dir.path().to_path_buf(),
            token: "abc123".into(),
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            meter: Mutex::default(),
            usage: Mutex::default(),
            diagnosis: Mutex::default(),
        });
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                serve(s, &state);
            }
        });
        (port, "abc123".into(), dir)
    }

    fn get(port: u16, raw: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(raw.replace("{port}", &port.to_string()).as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(query_param("project=C%3A%5Cmy%20app&x=1", "project").as_deref(), Some(r"C:\my app"));
        assert_eq!(query_param("project=a+b%2", "project").as_deref(), Some("a b%2"));
        assert_eq!(query_param("x=1", "project"), None);
    }

    #[test]
    fn only_this_address_with_the_token_gets_in() {
        let _serial = crate::one_server_test_at_a_time();
        let (port, token, dir) = start();
        assert!(get(port, "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").starts_with("HTTP/1.1 403"));
        let page = get(port, &format!("GET /?t={token} HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\n\r\n"));
        assert!(
            page.starts_with("HTTP/1.1 200")
                && page.contains("Content-Security-Policy: default-src 'none'")
                && page.contains("<title>pithio dashboard</title>")
        );
        assert!(page.contains("renderPithioDashboard") && page.contains(".trend-plot"));
        assert!(!page.contains(r#"<script src="dashboard-overview.js""#));
        let logo = get(port, "GET /dashboard-mark.svg HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        assert!(logo.starts_with("HTTP/1.1 200") && logo.contains("Content-Type: image/svg+xml"));
        assert!(get(port, &format!("GET /?t={token} HTTP/1.1\r\nHost: evil.example:{{port}}\r\n\r\n"))
            .starts_with("HTTP/1.1 421"));
        assert!(get(port, &format!("GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\nOrigin: http://evil.example\r\nX-Pithio-Token: {token}\r\n\r\n")).starts_with("HTTP/1.1 403"));
        assert!(get(port, "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").starts_with("HTTP/1.1 403"));
        assert!(get(port, "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Pithio-Token: wrong1\r\n\r\n")
            .starts_with("HTTP/1.1 403"));
        let st = get(
            port,
            &format!("GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        assert!(st.starts_with("HTTP/1.1 200") && st.contains("\"records\":[]"), "{st}");
        let store = Store::new(dir.path()).unwrap();
        let mut text = String::new();
        for i in 0..80 {
            text.push_str(&format!("test tests::case_{i} ... ok\n"));
        }
        text.push_str("test tests::bad ... FAILED\nthread 'tests::bad' panicked at src/a.rs:3:5:\ntest result: FAILED. 80 passed; 1 failed\n");
        let o = pipeline::process(&text, &store, &pipeline::Settings::default(), None).unwrap();
        let h = Store::handle(&text);
        store.put_shown(&h, &o.text);
        Meter::new(dir.path()).record("shell", "cargo", o.tokens_in, o.tokens_out, &o.method, Some(&h));
        let st = get(
            port,
            &format!("GET /api/state HTTP/1.1\r\nHost: localhost:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        let body: Value = serde_json::from_str(st.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["records"][0]["stored"], true);
        assert_eq!(body["gain"]["periods"][2]["tokens"], o.tokens_in - o.tokens_out);
        assert_eq!(body["history"]["days"][0]["source"], "shell");
        assert_eq!(body["history"]["days"][0]["input"], o.tokens_in);
        assert_eq!(body["history"]["hours"][0]["saved"], o.tokens_in - o.tokens_out);
        assert!(body.get("audit").is_none() && body.get("doctor").is_none());
        let rows = get(
            port,
            &format!("GET /api/outputs HTTP/1.1\r\nHost: localhost:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        let rows: Value = serde_json::from_str(rows.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(rows["rows"][0]["handle"], h);
        let out = get(
            port,
            &format!("GET /api/output/{h} HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        let out: Value = serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(out["original"], text);
        assert_eq!(out["shown"], o.text);
        assert_eq!(out["shown_tokens"], pithio_core::formats::tokens::ntok(&o.text));
        assert_eq!(out["reconstructed"], false);
        assert!(get(
            port,
            &format!("GET /api/health HTTP/1.1\r\nHost: localhost:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n")
        )
        .starts_with("HTTP/1.1 404"));
        std::fs::remove_file(store.dir.join(format!("{h}.shown.txt"))).unwrap();
        let preview = get(
            port,
            &format!("GET /api/output/{h} HTTP/1.1\r\nHost: localhost:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        assert!(preview.contains("\"reconstructed\":true"));
        let del = get(
            port,
            &format!("POST /api/forget HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\nX-Pithio-Token: {token}\r\n\r\n"),
        );
        assert!(del.contains("\"removed\":1"), "{del}");
        assert!(store.original_text(&h).is_none() && store.shown(&h).is_none());
    }
}
