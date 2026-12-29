//! `pithio proxy`: a local proxy between an agent and the model provider (Anthropic Messages API first).
//!
//! By default every request is forwarded with its body byte for byte and its headers as sent (only
//! connection-level headers are handled locally), and every reply, streamed or not, goes back as it arrives. It
//! records each model call's usage as the provider reported it and what the request was made of (token counts by
//! part, never any text) in `~/.pithio/calls.jsonl` (`pithio_core::usage::bill`), read by `pithio diagnose --source api`.
//! Listens on 127.0.0.1 only. If the provider cannot be reached the agent gets a 502 with the reason.
//! With --shrink, only tool outputs change (Anthropic Messages, OpenAI Chat Completions, OpenAI Responses): the newest
//! turn's are shortened, and every later request carries the same shortened text in their place. When the request
//! offers the model a shell tool, the model can run `pithio more` for whatever a view leaves out, so every view is
//! allowed (focused on the user's last request, the original stored); otherwise only complete and repeats-only views,
//! the original not stored. The shortened text is kept in the store; when it cannot be, the output passes unchanged.

mod shrink;

#[cfg(feature = "dev")]
pub(crate) fn replay(body: &str) -> (usize, usize) {
    shrink::request(body.as_bytes()).map_or((0, 0), |(_, saved)| (saved.level1, saved.level2))
}

use pithio_core::usage::bill;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const USAGE: &str =
    "usage: pithio proxy [--shrink] [--port N (default 8788)] [--upstream URL (default https://api.anthropic.com)]";
pub const DEFAULT_PORT: u16 = 8788;
const DEFAULT_UPSTREAM: &str = "https://api.anthropic.com";
const HOP: [&str; 10] = [
    "host",
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "content-length",
    "accept-encoding",
    "upgrade",
    "te",
    "expect",
];

struct Req {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn bad(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_string())
}

const BODY_MAX: usize = 512 << 20;

fn read_part(r: &mut BufReader<TcpStream>, n: usize, body: &mut Vec<u8>) -> std::io::Result<()> {
    if n > BODY_MAX - body.len() {
        return Err(bad("request too large"));
    }
    if r.take(n as u64).read_to_end(body)? < n {
        return Err(bad("the request ended early"));
    }
    Ok(())
}

fn local(upstream: &str) -> bool {
    let Some(rest) = upstream.strip_prefix("http://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match authority.strip_prefix('[').and_then(|a| a.split_once(']')) {
        Some((host, port)) => (host, port),
        None => authority.split_at(authority.find(':').unwrap_or(authority.len())),
    };
    let port_ok = port.is_empty() || port.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok());
    port_ok
        && (host.eq_ignore_ascii_case("localhost")
            || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback()))
}

fn read_request(r: &mut BufReader<TcpStream>) -> std::io::Result<Option<Req>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.trim_end().splitn(3, ' ');
    let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("/").to_string());
    if method.is_empty() || !target.starts_with('/') {
        return Err(bad("not an HTTP request"));
    }
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end_matches(['\r', '\n']);
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
        if headers.len() > 200 {
            return Err(bad("too many headers"));
        }
    }
    if header(&headers, "expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        r.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let mut body = Vec::new();
    if header(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            r.read_line(&mut size)?;
            let n =
                usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16).map_err(|_| bad("bad chunk"))?;
            if n == 0 {
                loop {
                    let mut t = String::new();
                    if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            read_part(r, n, &mut body)?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf)?;
        }
    } else if let Some(n) = header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        read_part(r, n, &mut body)?;
    }
    Ok(Some(Req { method, target, headers, body }))
}

#[derive(Default)]
struct Reply {
    id: String,
    model: String,
    usage: serde_json::Map<String, Value>,
}

impl Reply {
    fn message(&mut self, m: &Value) {
        if let Some(id) = m.get("id").and_then(Value::as_str) {
            self.id = id.to_string()
        }
        if let Some(model) = m.get("model").and_then(Value::as_str) {
            self.model = model.to_string()
        }
        if let Some(u) = m.get("usage").and_then(Value::as_object) {
            self.usage.extend(u.clone())
        }
    }

    fn event(&mut self, data: &str) {
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(m) = v.get("message") {
                    self.message(m)
                }
            }
            Some("message_delta") => {
                if let Some(u) = v.get("usage").and_then(Value::as_object) {
                    for (k, x) in u {
                        if !x.is_null() {
                            self.usage.insert(k.clone(), x.clone());
                        }
                    }
                }
            }
            Some("response.created" | "response.completed" | "response.done" | "response.incomplete") => {
                if let Some(r) = v.get("response") {
                    self.message(r)
                }
            }
            None if v.get("choices").is_some() => self.message(&v),
            _ => {}
        }
    }

    fn json(&self) -> Value {
        json!({"id": self.id, "model": self.model, "usage": Value::Object(self.usage.clone())})
    }
}

fn sse_feed(buf: &mut Vec<u8>, data: &[u8], reply: &mut Reply) {
    buf.extend_from_slice(data);
    loop {
        let text = String::from_utf8_lossy(buf);
        let Some(end) = text.find("\n\n").or_else(|| text.find("\r\n\r\n")) else { break };
        let event = text[..end].to_string();
        let skip = if text[end..].starts_with("\r\n\r\n") { end + 4 } else { end + 2 };
        let data: Vec<&str> = event.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
        if !data.is_empty() {
            reply.event(&data.join("\n"));
        }
        let consumed = text[..skip].len();
        buf.drain(..consumed.min(buf.len()));
    }
}

fn write_head(stream: &mut TcpStream, status: u16, reason: &str, headers: &[(String, String)]) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())
}

fn write_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    stream.write_all(format!("{:x}\r\n", data.len()).as_bytes())?;
    stream.write_all(data)?;
    stream.write_all(b"\r\n")?;
    stream.flush()
}

struct Shared {
    agent: ureq::Agent,
    upstream: String,
    log: PathBuf,
    shrink: bool,
}

fn handle(stream: TcpStream, sh: &Shared) {
    let end = stream.try_clone().ok();
    answer(stream, sh);
    if let Some(s) = end {
        let _ = s.shutdown(std::net::Shutdown::Write);
    }
}

fn answer(stream: TcpStream, sh: &Shared) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut out = stream;
    let mut req = match read_request(&mut reader) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(e) => {
            let _ = write_head(&mut out, 400, "Bad Request", &[("Content-Type".into(), "text/plain".into())]);
            let _ = write_chunk(&mut out, format!("pithio proxy: {e}").as_bytes());
            let _ = out.write_all(b"0\r\n\r\n");
            return;
        }
    };
    let started = Instant::now();
    let mut savings = shrink::Savings::default();
    let format = shrink::Format::of(&req.target);
    if sh.shrink
        && req.method == "POST"
        && format.is_some()
        && header(&req.headers, "content-encoding").is_none_or(|v| v.eq_ignore_ascii_case("identity"))
        && header(&req.headers, "content-type")
            .is_none_or(|v| v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/json"))
    {
        let home = sh.log.parent().unwrap_or(Path::new("."));
        let more = crate::cli::more_command();
        let format = format.unwrap_or(shrink::Format::Anthropic);
        let shortened = pithio_core::store::Store::new(home)
            .ok()
            .and_then(|store| shrink::request_as(&req.body, format, &store, Some(&more)));
        if let Some((body, saved)) = shortened {
            req.body = body;
            let meter = pithio_core::usage::meter::Meter::new(home);
            for (tokens_in, tokens_out, method) in &saved.items {
                meter.record("proxy", "tool result", *tokens_in, *tokens_out, method, None);
            }
            savings = saved;
        }
    }
    let url = format!("{}{}", sh.upstream.trim_end_matches('/'), req.target);
    let mut call = sh.agent.request(&req.method, &url);
    for (k, v) in &req.headers {
        if !HOP.contains(&k.to_ascii_lowercase().as_str()) {
            call = call.set(k, v);
        }
    }
    let sent = if req.body.is_empty() && matches!(req.method.as_str(), "GET" | "HEAD" | "DELETE" | "OPTIONS") {
        call.call()
    } else {
        call.send_bytes(&req.body)
    };
    let resp = match sent {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => {
            let msg = json!({"type": "error", "error": {"type": "api_error", "message": format!("pithio proxy could not reach {}: {e}", sh.upstream)}});
            let _ = write_head(&mut out, 502, "Bad Gateway", &[("Content-Type".into(), "application/json".into())]);
            let _ = write_chunk(&mut out, msg.to_string().as_bytes());
            let _ = out.write_all(b"0\r\n\r\n");
            return;
        }
    };
    let status = resp.status();
    let mut headers = Vec::new();
    for name in resp.headers_names() {
        let l = name.to_ascii_lowercase();
        if HOP.contains(&l.as_str()) || l == "content-encoding" {
            continue;
        }
        for v in resp.all(&name) {
            headers.push((name.clone(), v.to_string()));
        }
    }
    let streamed = resp.content_type() == "text/event-stream";
    let reason = resp.status_text().to_string();
    if write_head(&mut out, status, &reason, &headers).is_err() {
        return;
    }
    let mut body = resp.into_reader();
    let mut reply = Reply::default();
    let (mut sse, mut whole) = (Vec::new(), Vec::new());
    let mut buf = vec![0u8; 16 * 1024];
    let mut client_gone = false;
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if !client_gone && write_chunk(&mut out, &buf[..n]).is_err() {
            client_gone = true;
        }
        if streamed {
            sse_feed(&mut sse, &buf[..n], &mut reply)
        } else if whole.len() < 8 << 20 {
            whole.extend_from_slice(&buf[..n])
        }
        if client_gone && !streamed {
            break;
        }
    }
    if !client_gone {
        let _ = out.write_all(b"0\r\n\r\n");
        let _ = out.flush();
    }
    let _ = out.shutdown(std::net::Shutdown::Write);
    drop(out);
    if req.method != "POST" || shrink::Format::of(&req.target).is_none() {
        return;
    }
    if !streamed {
        if let Ok(v) = serde_json::from_slice::<Value>(&whole) {
            reply.message(&v)
        }
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else { return };
    let client = header(&req.headers, "user-agent").unwrap_or("").split(['/', ' ']).next().unwrap_or("").to_string();
    let info = bill::CallInfo {
        client: &client,
        status,
        ms: started.elapsed().as_millis() as u64,
        stream: streamed,
        betas: header(&req.headers, "anthropic-beta").unwrap_or(""),
    };
    let mut record = bill::record(&body, &reply.json(), &info);
    if sh.shrink {
        record["shrink"] = json!({"level1_tokens_saved": savings.level1, "level2_tokens_saved": savings.level2,
                                  "level3_tokens_saved": savings.level3,
                                  "replayed_results": savings.replayed.len(),
                                  "replayed_tokens_saved": savings.replayed_tokens()});
    }
    let _ = bill::append(&sh.log, &record);
}

/// Serve until the process ends.
pub fn serve(listener: TcpListener, upstream: &str, log: &Path, shrink: bool) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(900))
        .timeout_write(Duration::from_secs(300))
        .redirects(0)
        .build();
    let sh = Arc::new(Shared { agent, upstream: upstream.to_string(), log: log.to_path_buf(), shrink });
    for stream in listener.incoming().flatten() {
        let sh = Arc::clone(&sh);
        std::thread::spawn(move || handle(stream, &sh));
    }
}

pub fn main(args: &[&str]) -> i32 {
    let mut port = DEFAULT_PORT;
    let mut shrink = false;
    let mut upstream = DEFAULT_UPSTREAM.to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--shrink" => shrink = true,
            "--port" => {
                let Some(p) = args.get(i + 1).and_then(|s| s.parse().ok()) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                port = p;
                i += 1
            }
            "--upstream" => {
                let Some(u) = args.get(i + 1) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                upstream = u.to_string();
                i += 1
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
        i += 1;
    }
    if !(upstream.starts_with("https://") || local(&upstream)) {
        eprintln!("pithio proxy: the upstream must be https (or a local address)");
        return 2;
    }
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("pithio proxy: cannot listen on 127.0.0.1:{port}: {e}");
            return 1;
        }
    };
    let mode = if shrink { "shrinking tool results" } else { "measure only" };
    println!(
        "pithio proxy on http://127.0.0.1:{port}, forwarding to {upstream} ({mode}) and recording each call's bill."
    );
    println!("Point your agent at it, for Claude Code: ANTHROPIC_BASE_URL=http://127.0.0.1:{port}");
    println!("See the bill: pithio diagnose --source api (or the dashboard's Bill tab). Stop with Ctrl+C.");
    serve(listener, &upstream, &bill::log_path(), shrink);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type Seen = Arc<Mutex<Option<(Vec<(String, String)>, Vec<u8>)>>>;

    fn fake_upstream(reply: &'static str) -> (String, Seen) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let got = Arc::new(Mutex::new(None));
        let g = Arc::clone(&got);
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let req = read_request(&mut r).unwrap().unwrap();
                *g.lock().unwrap() = Some((req.headers, req.body));
                let mut s = s;
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nrequest-id: req_1\r\ncontent-length: {}\r\n\r\n{reply}", reply.len()).as_bytes());
            }
        });
        (addr, got)
    }

    #[test]
    fn plain_http_is_only_for_this_computer() {
        for u in [
            "http://localhost",
            "http://localhost:8080/v1",
            "http://127.0.0.1:1/",
            "http://[::1]:9",
            "http://127.0.0.2",
        ] {
            assert!(local(u), "{u}");
        }
        for u in [
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://localhost@example.com",
            "http://localhost:80@example.com",
            "http://127.0.0.1:x",
            "http://example.com",
            "ftp://localhost",
        ] {
            assert!(!local(u), "{u}");
        }
    }

    #[test]
    fn a_request_that_claims_too_much_is_refused_and_the_proxy_goes_on() {
        let (up, _) = fake_upstream("data: x\n\n");
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || serve(l, &up, &log, false));
        let ask = |raw: &str| {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };
        let head = "POST /v1/messages HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        for size in ["7fffffffffff", "ffffffffffffffff", "20000001"] {
            assert!(ask(&format!("{head}{size}\r\nab")).contains("request too large"), "{size}");
        }
        assert!(ask(&format!("{head}10\r\nab")).contains("ended early"));
        assert!(ask(&format!("{head}2\r\n{{}}\r\n0\r\n\r\n")).starts_with("HTTP/1.1 200"));
    }

    fn dechunk(raw: &[u8]) -> (String, Vec<u8>) {
        let text = String::from_utf8_lossy(raw).to_string();
        let (head, mut rest) = text.split_once("\r\n\r\n").map(|(h, r)| (h.to_string(), r.to_string())).unwrap();
        let mut body = Vec::new();
        loop {
            let (size, r) = rest.split_once("\r\n").unwrap();
            let n = usize::from_str_radix(size, 16).unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&r.as_bytes()[..n]);
            rest = r[n + 2..].to_string();
        }
        (head, body)
    }

    #[test]
    fn forwards_exactly_streams_back_and_records_the_bill() {
        let _serial = crate::one_server_test_at_a_time();
        const REPLY: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":3,\"cache_creation_input_tokens\":1200,\"cache_read_input_tokens\":5000,\"cache_creation\":{\"ephemeral_5m_input_tokens\":0,\"ephemeral_1h_input_tokens\":1200},\"output_tokens\":1}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":42}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        let (up, got) = fake_upstream(REPLY);
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let log2 = log.clone();
        std::thread::spawn(move || serve(l, &up, &log2, false));
        let big = "x".repeat(3000);
        let body = json!({"model": "claude-opus-5-5", "stream": true, "system": [{"type": "text", "text": "You are an agent."}],
            "tools": [{"name": "Bash", "input_schema": {}}],
            "messages": [{"role": "user", "content": "fix it"},
                         {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]},
                         {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": big.clone()}]},
                         {"role": "assistant", "content": [{"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "ls"}}]},
                         {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t2", "content": big}]}]}).to_string();
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(format!("POST /v1/messages?beta=true HTTP/1.1\r\nHost: {addr}\r\nx-api-key: k-test\r\nanthropic-version: 2023-06-01\r\nUser-Agent: claude-cli/9.9 (external)\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
        let mut raw = Vec::new();
        c.read_to_end(&mut raw).unwrap();
        let (head, reply) = dechunk(&raw);
        assert!(head.starts_with("HTTP/1.1 200 OK") && head.contains("request-id: req_1"), "{head}");
        assert_eq!(reply, REPLY.as_bytes(), "the stream comes back byte for byte");
        let (h, b) = got.lock().unwrap().clone().unwrap();
        assert_eq!(b, body.as_bytes(), "the body goes up byte for byte");
        assert_eq!(header(&h, "x-api-key"), Some("k-test"));
        assert_eq!(header(&h, "anthropic-version"), Some("2023-06-01"));
        assert!(
            !h.iter().any(|(k, _)| k.to_ascii_lowercase().starts_with("x-pithio")),
            "nothing of pithio's goes upstream"
        );
        let mut rec = None;
        for _ in 0..50 {
            if let Some(l) = std::fs::read_to_string(&log).ok().and_then(|t| t.lines().next().map(str::to_string)) {
                rec = Some(l);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let rec: Value = serde_json::from_str(&rec.expect("a record")).unwrap();
        assert_eq!(rec["model"], "claude-opus-5-5");
        assert_eq!(rec["id"], "msg_1");
        assert_eq!(rec["usage"]["output"], 42.0);
        let mut chat = Reply::default();
        chat.event(r#"{"id":"c1","object":"chat.completion.chunk","model":"gpt-6.2-sol","choices":[{"delta":{"content":"hi"}}],"usage":null}"#);
        chat.event(r#"{"id":"c1","object":"chat.completion.chunk","model":"gpt-6.2-sol","choices":[],"usage":{"prompt_tokens":1200,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":1000}}}"#);
        assert_eq!(
            bill::usage(&chat.json()["usage"]),
            json!({"input": 200.0, "w5": 0.0, "w1": 0.0, "read": 1000.0, "output": 30.0})
        );
        assert_eq!(chat.json()["model"], "gpt-6.2-sol");
        let mut resp = Reply::default();
        resp.event(r#"{"type":"response.created","response":{"id":"r1","model":"gpt-5.5","usage":null}}"#);
        resp.event(r#"{"type":"response.output_text.delta","delta":"hi"}"#);
        resp.event(r#"{"type":"response.completed","response":{"id":"r1","model":"gpt-5.5","usage":{"input_tokens":900,"input_tokens_details":{"cached_tokens":300},"output_tokens":20}}}"#);
        assert_eq!(
            bill::usage(&resp.json()["usage"]),
            json!({"input": 600.0, "w5": 0.0, "w1": 0.0, "read": 300.0, "output": 20.0})
        );
        assert_eq!(rec["usage"]["w1"], 1200.0);
        assert_eq!(rec["usage"]["read"], 5000.0);
        assert_eq!(rec["client"], "claude-cli");
        assert!(rec["dup"].as_u64().unwrap() > 0, "the second identical tool result is a repeat");
        assert!(!rec.to_string().contains("fix it") && !rec.to_string().contains("xxx"), "no text is recorded");
    }

    #[test]
    fn shrink_changes_only_new_result_strings_and_records_their_savings() {
        let _serial = crate::one_server_test_at_a_time();
        const REPLY: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        let (up, got) = fake_upstream(REPLY);
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let path = log.clone();
        std::thread::spawn(move || serve(l, &up, &path, true));

        let records = |n| {
            Value::Array((0..n).map(|i| json!({"id":i,"name":format!("service {i}"),"region":"eu"})).collect())
                .to_string()
        };
        let short = records(101);
        let focused = records(2500);
        let newest = json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"a","content":short},
            {"type":"tool_result","tool_use_id":"b","content":[
                {"type":"text","text":short,"cache_control":{"type":"ephemeral"}},
                {"type":"image","source":{"data":"AA=="}}, {"type":"text","text":focused}]},
            {"type":"text","text":short}]});
        let prefix = r#"{ "temperature":1.000, "system":"\u0061","tools":[{"name":"ls"}],"messages":[
            {"role":"user","content":[{"type":"tool_result","content":"\u0062"}]},
            {"role":"assistant","content":[{"type":"thinking","signature":"abc","thinking":"x"}]}, "#;
        let body = format!("{prefix}{newest}]}}");
        let send = |target: &str, body: &str| {
            let mut client = TcpStream::connect(addr).unwrap();
            write!(
                client,
                "POST {target} HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut raw = Vec::new();
            client.read_to_end(&mut raw).unwrap();
            assert_eq!(dechunk(&raw).1, REPLY.as_bytes());
            got.lock().unwrap().as_ref().unwrap().1.clone()
        };
        let sent = send("/v1/messages?beta=true", &body);
        assert!(sent.starts_with(prefix.as_bytes()));
        assert_eq!(sent, send("/v1/messages", &body));
        let actual: Value = serde_json::from_slice(&sent).unwrap();
        let mut expected: Value = serde_json::from_str(&body).unwrap();
        let replacement = &actual["messages"][2]["content"][0]["content"];
        assert!(replacement.as_str().unwrap().starts_with("[pithio: NOTE level 1, lossless"));
        let saved = pithio_core::formats::tokens::ntok(&short)
            - pithio_core::formats::tokens::ntok(replacement.as_str().unwrap());
        expected["messages"][2]["content"][0]["content"] = replacement.clone();
        expected["messages"][2]["content"][1]["content"][0]["text"] = replacement.clone();
        assert_eq!(actual, expected);
        for _ in 0..100 {
            if std::fs::read_to_string(&log).unwrap_or_default().lines().count() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let records = std::fs::read_to_string(log).unwrap();
        let shrink: Vec<Value> =
            records.lines().map(|r| serde_json::from_str::<Value>(r).unwrap()["shrink"].clone()).collect();
        let row = |new: usize, results: usize, replayed: usize| {
            json!({"level1_tokens_saved": new, "level2_tokens_saved": 0, "level3_tokens_saved": 0,
                   "replayed_results": results, "replayed_tokens_saved": replayed})
        };
        assert_eq!(shrink, [row(2 * saved, 0, 0), row(0, 2, 2 * saved)]);
        let meter = pithio_core::usage::meter::Meter::new(dir.path());
        assert_eq!(meter.records().len(), 2, "a result sent again is not a new saving");
        assert_eq!(send("/prefix/v1/messages", &body), body.as_bytes());
        for raw in ["not JSON", r#"{"messages":{}}"#, r#"{"messages":[{"role":"assistant","content":[]}]}"#] {
            assert_eq!(send("/v1/messages", raw), raw.as_bytes());
        }
    }

    #[test]
    fn an_unreachable_provider_gives_the_agent_a_clear_error() {
        let _serial = crate::one_server_test_at_a_time();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        std::thread::spawn(move || serve(l, "http://127.0.0.1:9", &log, false));
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(b"POST /v1/messages HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        let mut raw = Vec::new();
        c.read_to_end(&mut raw).unwrap();
        let (head, body) = dechunk(&raw);
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
        assert!(String::from_utf8_lossy(&body).contains("could not reach"));
    }
}
