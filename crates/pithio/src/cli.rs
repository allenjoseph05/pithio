//! User-facing commands: hook, more, stats, init --agent claude-code.

use pithio_core::formats::json::{self, Val};
use pithio_core::hook;
use pithio_core::pipeline::Settings;
use pithio_core::store::Store;
use pithio_core::usage::meter::Meter;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    Store::home()
}

/// The apps pithio records and can pause one by one: the name each one's outputs carry in the savings log.
/// MCP servers behind the gateway are paused together as `mcp`; `shell` is `pithio run` typed by hand or from a rules file.
pub const APPS: &[&str] = &[
    "claude-code",
    "codex",
    "cursor",
    "copilot",
    "gemini-cli",
    "droid",
    "devin",
    "vibe",
    "pi",
    "omp",
    "opencode",
    "hermes",
    "antigravity",
    "mcp",
    "shell",
];

fn pause_file(app: Option<&str>) -> PathBuf {
    match app {
        None => home().join("paused"),
        Some(a) => home().join(format!("paused-{a}")),
    }
}

/// Paused for every app.
pub fn paused() -> bool {
    pause_file(None).exists()
}

/// Paused for `app` (everything, or that app alone).
pub fn paused_for(app: &str) -> bool {
    paused() || pause_file(Some(app)).exists()
}

/// The apps paused one by one.
pub fn paused_apps() -> Vec<&'static str> {
    APPS.iter().copied().filter(|a| pause_file(Some(a)).exists()).collect()
}

pub fn set_paused(app: Option<&str>, on: bool) -> std::io::Result<()> {
    if app.is_some_and(|a| !APPS.contains(&a)) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unknown app"));
    }
    let file = pause_file(app);
    if on {
        std::fs::create_dir_all(home())?;
        std::fs::write(
            file,
            b"paused with `pithio off`; `pithio on` resumes
",
        )
    } else {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

fn on_path(name: &str) -> bool {
    let exts: Vec<String> = if cfg!(windows) { vec![".exe".into(), ".cmd".into(), "".into()] } else { vec!["".into()] };
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| exts.iter().any(|e| d.join(format!("{name}{e}")).is_file())))
}

/// How the agent should call recovery: `pithio more` when on PATH, else this binary's full path.
pub fn more_command() -> String {
    if on_path("pithio") {
        return "pithio more".into();
    }
    match std::env::current_exe() {
        Ok(p) => format!("{} more", shell_neutral(&p)),
        Err(_) => "pithio more".into(),
    }
}

fn shell_neutral(p: &Path) -> String {
    let path = short_path(p).unwrap_or_else(|| p.to_path_buf());
    let text = path.display().to_string();
    if cfg!(windows) && !text.contains(' ') {
        text.replace('\\', "/")
    } else if !text.contains([' ', '\'', '"', '$', '`', '(', ')', '&', ';']) {
        text
    } else {
        format!("\"{text}\"")
    }
}

#[cfg(windows)]
fn short_path(p: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

#[cfg(not(windows))]
fn short_path(_: &Path) -> Option<PathBuf> {
    None
}

pub fn settings() -> Settings {
    let s = Settings::default();
    let Ok(text) = std::fs::read_to_string(home().join("config.json")) else { return s };
    let Ok(parsed) = json::loads(&text) else { return s };
    let Some(st) = parsed.as_dict().and_then(|c| c.get("settings")).and_then(Val::as_dict) else { return s };
    apply_settings(s, st.iter())
}

/// Overlay `settings` keys from a config file onto `s` (unknown keys and wrong types are ignored).
pub fn apply_settings<'a>(mut s: Settings, st: impl Iterator<Item = (&'a String, &'a Val)>) -> Settings {
    let int = |v: &Val| match v {
        Val::Int(x) => x.parse::<usize>().ok(),
        _ => None,
    };
    for (k, v) in st {
        match k.as_str() {
            "min_tokens" => {
                if let Some(x) = int(v) {
                    s.min_tokens = x
                }
            }
            "max_items" => {
                if let Some(x) = int(v) {
                    s.max_items = x
                }
            }
            "preview_chars" => {
                if let Some(x) = int(v) {
                    s.preview_chars = x
                }
            }
            "max_rows" => {
                if let Some(x) = int(v) {
                    s.max_rows = x
                }
            }
            "full_view_tokens" => {
                if let Some(x) = int(v) {
                    s.full_view_tokens = x
                }
            }
            "prose_min_tokens" => {
                if let Some(x) = int(v) {
                    s.prose_min_tokens = x
                }
            }
            "shape" => {
                if let Val::Bool(b) = v {
                    s.shape = *b
                }
            }
            "prose" => {
                if let Val::Bool(b) = v {
                    s.prose = *b
                }
            }
            "html_links" => {
                if let Val::Bool(b) = v {
                    s.html_links = *b
                }
            }
            "prose_keep" => {
                if let Val::Float(f) = v {
                    s.prose_keep = *f
                }
            }
            _ => {}
        }
    }
    s
}

fn caller_can_recover(raw: &str) -> bool {
    let Ok(event) = serde_json::from_str::<serde_json::Value>(raw) else { return true };
    let Some(kind) = event["agent_type"].as_str().filter(|_| event.get("agent_id").is_some()) else { return true };
    let cwd = event["cwd"].as_str().map(PathBuf::from);
    let user = crate::setup::user_home().join(".claude").join("agents");
    let dirs = cwd.map(|c| c.join(".claude").join("agents")).into_iter().chain(std::iter::once(user));
    for dir in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{kind}.md"))) else { continue };
        let front = text.strip_prefix("---").and_then(|t| t.split("\n---").next()).unwrap_or("");
        return match front.lines().find_map(|l| l.trim().strip_prefix("tools:")) {
            None => true,
            Some(tools) => {
                tools.split([',', ' ', '[', ']', '"', '\'']).any(|t| matches!(t.trim(), "Bash" | "PowerShell" | "*"))
            }
        };
    }
    matches!(kind, "general-purpose" | "Explore" | "Plan" | "fork")
}

fn from_a_session(raw: &str) -> bool {
    let Ok(event) = serde_json::from_str::<serde_json::Value>(raw) else { return true };
    ["session_id", "transcript_path", "tool_use_id"].iter().any(|k| event[*k].as_str().is_some_and(|v| !v.is_empty()))
}

fn hook_main() -> i32 {
    let result = std::panic::catch_unwind(|| {
        const MAX_EVENT: u64 = 64 * 1024 * 1024;
        let mut raw = Vec::new();
        if std::io::stdin().take(MAX_EVENT + 1).read_to_end(&mut raw).is_err() || raw.len() as u64 > MAX_EVENT {
            return;
        }
        let Ok(raw) = String::from_utf8(raw) else { return };
        if paused_for("claude-code") {
            return;
        }
        if let (Ok(dir), false) =
            (std::env::var("PITHIO_HOOK_RECORD"), pithio_core::pipeline::safety::sensitive_event(&raw))
        {
            let _ = std::fs::create_dir_all(&dir);
            let name = &Store::handle(&raw)[..12];
            let _ = std::fs::write(PathBuf::from(dir).join(format!("{name}.json")), raw.as_bytes());
        }
        let h = home();
        let Ok(store) = Store::new(&h) else { return };
        let mut s = settings();
        s.reader_can_recover = caller_can_recover(&raw);
        let (reply, notes) = hook::run(&raw, &store, &s, &more_command());
        if !notes.is_empty() && from_a_session(&raw) {
            let meter = Meter::new(&h);
            for n in &notes {
                meter.record("claude-code", &n.tool, n.tokens_in, n.tokens_out, &n.method, n.handle.as_deref());
            }
        }
        if let Some(r) = reply {
            let _ = std::io::stdout().write_all(r.as_bytes());
        }
    });
    if result.is_err() {
        record_panic("claude-code");
    }
    0
}

pub(crate) fn record_panic(agent: &str) {
    let _ = std::panic::catch_unwind(|| Meter::new(&home()).record(agent, "?", 0, 0, "panic", None));
}

fn q_main(args: &[&str]) -> i32 {
    const USAGE: &str = "usage: pithio q HANDLE [QUERY]   (or pithio q --file PATH [QUERY] for a local file)
  no QUERY: the tables in the output, their columns and example queries
  QUERY: SELECT ... (SQL, FROM optional), or count <condition>, find <column> = <value>, grep <text>";
    if matches!(args.first(), Some(&"--help" | &"-h")) {
        println!("{USAGE}");
        return 0;
    }
    #[cfg(feature = "dev")]
    if let ["--batch", file] = args {
        return q_batch(file);
    }
    if let ["--file", path, rest @ ..] = args {
        let Ok(text) = std::fs::read_to_string(path) else {
            println!("error: cannot read {path}");
            return 1;
        };
        let frames = match pithio_core::query::frame::frames_for(&text) {
            Ok(f) => f,
            Err(e) => {
                println!("error: {e}");
                return 1;
            }
        };
        let out = if rest.is_empty() {
            pithio_core::query::frame::describe(&frames, &format!("--file {path}"), pithio_core::store::RECOVERY_CHARS)
        } else {
            match pithio_core::query::run(&frames, &rest.join(" ")) {
                Ok(a) => pithio_core::query::render(&frames, &a, pithio_core::store::RECOVERY_CHARS),
                Err(e) => {
                    println!("error: {e}");
                    return 1;
                }
            }
        };
        println!("{out}");
        return 0;
    }
    #[cfg(feature = "dev")]
    if let ["--dump", file] = args {
        let Ok(text) = std::fs::read_to_string(file) else { return 1 };
        let Ok(frames) = pithio_core::query::frame::frames_for(&text) else { return 0 };
        let mut out = String::new();
        for f in &frames {
            let cols: Vec<&str> = f.columns.iter().map(|c| c.name.as_str()).collect();
            for (r, a) in f.rows.iter().zip(&f.addresses) {
                let row: Vec<String> = r.iter().map(pithio_core::query::frame::cell_text).collect();
                out += &serde_json::json!({"frame": f.name, "source": f.source, "columns": cols, "row": row, "at": a,
                                           "partial": f.partial})
                .to_string();
                out.push('\n');
            }
        }
        return if std::io::stdout().write_all(out.as_bytes()).is_ok() { 0 } else { 1 };
    }
    #[cfg(feature = "dev")]
    if let ["--verify", file] = args {
        let Ok(text) = std::fs::read_to_string(file) else { return 1 };
        let Ok(frames) = pithio_core::query::frame::frames_for(&text) else {
            println!("no frames");
            return 0;
        };
        for f in &frames {
            for (a, c, got, want) in pithio_core::query::frame::mismatches(f, &text, 6) {
                println!(
                    "{} | {a} | {c} | frame: {} | original: {}",
                    f.name,
                    got.chars().take(60).collect::<String>(),
                    want.chars().take(60).collect::<String>()
                );
            }
        }
        return 0;
    }
    #[cfg(feature = "dev")]
    if let ["--shapes", file] = args {
        let Ok(text) = std::fs::read_to_string(file) else { return 1 };
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return 1 };
            let t0 = std::time::Instant::now();
            let mut r = match pithio_core::query::frame::frames_for(v["text"].as_str().unwrap_or("")) {
                Ok(f) => {
                    serde_json::json!({"source": f[0].source, "rows": f[0].rows.len(), "columns": f[0].columns.len(),
                                            "partial": f[0].partial.is_some(), "frames": f.len(), "why": f.iter().filter_map(|x| x.partial.clone()).collect::<Vec<_>>(),
                                            "headed": f[0].columns.first().is_some_and(|c| c.name != "f1")})
                }
                Err(_) => serde_json::json!({"source": null}),
            };
            r["ms"] = serde_json::json!(t0.elapsed().as_millis() as u64);
            println!("{r}");
        }
        return 0;
    }
    let (handle, query) = match args {
        [h] => (*h, None),
        [h, rest @ ..] if !rest.is_empty() => (*h, Some(rest.join(" "))),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let h = home();
    let Ok(store) = Store::new(&h) else { return 1 };
    match store.query(handle, query.as_deref().unwrap_or("")) {
        Ok(out) => {
            Meter::new(&h).recovery(handle);
            println!("{out}");
            0
        }
        Err(e) => {
            println!("error: {e}");
            1
        }
    }
}

fn without_grep_flags<'a, 'b>(text: &'a [&'b str]) -> &'a [&'b str] {
    const DONE_ANYWAY: &[&str] = &["-i", "-n", "-in", "-ni", "--ignore-case", "--line-number"];
    let flags = text.iter().take_while(|a| DONE_ANYWAY.contains(a)).count();
    match &text[flags..] {
        [] => text,
        ["--", rest @ ..] if !rest.is_empty() => rest,
        rest => rest,
    }
}

fn grep_main(args: &[&str]) -> i32 {
    let is_handle = |a: &str| a.len() == 16 && a.chars().all(|c| c.is_ascii_hexdigit());
    let handle = args.iter().find(|a| is_handle(a)).map(|a| a.to_string());
    let text: Vec<&str> = args.iter().copied().filter(|a| !is_handle(a) && *a != "--grep").collect();
    let text = without_grep_flags(&text);
    if text.is_empty() {
        eprintln!("usage: pithio grep [HANDLE] TEXT   (the lines of a stored output that contain TEXT)");
        return 2;
    }
    let handle = match handle {
        Some(h) => h,
        None => {
            let Ok(store) = Store::new(&home()) else { return 1 };
            let Some((h, _, _)) = store.originals().into_iter().next() else {
                println!("error: no stored output; name a handle");
                return 1;
            };
            println!(
                "(no handle given: searching the newest stored output, handle {h}; name a handle to search another)"
            );
            h
        }
    };
    let joined = text.join(" ");
    if joined.split('|').filter(|p| !p.trim().is_empty()).count() > 1 {
        let Ok(store) = Store::new(&home()) else { return 1 };
        return match store.search(&handle, &joined) {
            Ok(found) => {
                println!("{found}");
                0
            }
            Err(message) => {
                println!("{message}");
                1
            }
        };
    }
    let query = format!("grep {joined}");
    q_main(&[handle.as_str(), query.as_str()])
}

#[cfg(feature = "dev")]
fn q_batch(file: &str) -> i32 {
    use pithio_core::query::frame::{Cell, Column, Frame, Ty};
    let Ok(text) = std::fs::read_to_string(file) else { return 1 };
    let mut out = String::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return 1 };
        let frames: Vec<Frame> = v["frames"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let columns: Vec<Column> = f["columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| Column {
                        name: c["name"].as_str().unwrap_or("").to_string(),
                        ty: match c["type"].as_str() {
                            Some("number") => Ty::Number,
                            Some("bool") => Ty::Bool,
                            _ => Ty::Text,
                        },
                        derived: false,
                    })
                    .collect();
                let rows = f["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| {
                        r.as_array()
                            .into_iter()
                            .flatten()
                            .map(|x| match x {
                                serde_json::Value::Null => Cell::Null,
                                serde_json::Value::Bool(b) => Cell::Bool(*b),
                                serde_json::Value::Number(n) => {
                                    n.as_i64().map(Cell::Int).unwrap_or_else(|| Cell::Real(n.as_f64().unwrap_or(0.0)))
                                }
                                serde_json::Value::String(s) => Cell::Text(s.clone()),
                                other => Cell::Text(other.to_string()),
                            })
                            .collect()
                    })
                    .collect();
                let addresses = f["addresses"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| a.as_str().unwrap_or("").to_string())
                    .collect();
                Frame {
                    name: f["name"].as_str().unwrap_or("$").to_string(),
                    columns,
                    rows,
                    addresses,
                    partial: None,
                    source: "test",
                }
            })
            .collect();
        let r = match pithio_core::query::run(&frames, v["query"].as_str().unwrap_or("")) {
            Ok(a) => serde_json::json!({
                "rows": a.rows.iter().map(|r| r.iter().map(|c| match c {
                    Cell::Null => serde_json::Value::Null,
                    Cell::Int(i) => serde_json::json!(i),
                    Cell::Real(x) => serde_json::json!(x),
                    Cell::Bool(b) => serde_json::json!(b),
                    Cell::Text(s) => serde_json::json!(s),
                }).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "addresses": a.addresses, "sql": a.sql,
            }),
            Err(e) => serde_json::json!({"error": e}),
        };
        out += &r.to_string();
        out.push('\n');
    }
    if std::io::stdout().write_all(out.as_bytes()).is_ok() {
        0
    } else {
        1
    }
}

fn more_main(args: &[&str]) -> i32 {
    const USAGE: &str = "usage: pithio more HANDLE [--start N --lines M | --record KEY VALUE [--field NAME]... | --item K [--field NAME]... | --grep TEXT | --about TEXT]
       (--record and --item take --path '$.a[0].b' for a list inside the data)";
    if matches!(args.first(), Some(&"--help" | &"-h")) {
        println!("{USAGE}");
        return 0;
    }
    let Some((handle, mut rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let mut start = 1usize;
    let mut lines = 200usize;
    let mut record = None;
    let mut field = Vec::new();
    let mut paged = false;
    let mut grep = None;
    let mut about = None;
    let mut item = None;
    let mut path = None;
    while !rest.is_empty() {
        rest = match rest {
            [flag @ ("--start" | "--lines"), n, tail @ ..] => {
                let Some(value) = n.parse::<usize>().ok().filter(|&n| n > 0 || *flag == "--start") else {
                    eprintln!(
                        "pithio: {flag} needs a line {}, not `{n}`",
                        if *flag == "--start" { "number" } else { "count" }
                    );
                    return 2;
                };
                if *flag == "--start" {
                    start = value;
                } else {
                    lines = value;
                }
                paged = true;
                tail
            }
            ["--record", key, value, tail @ ..] if record.is_none() => {
                record = Some((*key, *value));
                tail
            }
            ["--field", name, tail @ ..] => {
                field.push(*name);
                tail
            }
            ["--grep", q, tail @ ..] if grep.is_none() => {
                grep = Some(*q);
                tail
            }
            ["--about", q, tail @ ..] if about.is_none() => {
                about = Some(*q);
                tail
            }
            ["--path", p, tail @ ..] if path.is_none() => {
                path = Some(*p);
                tail
            }
            ["--item", k, tail @ ..] if item.is_none() => match k.parse::<usize>() {
                Ok(k) => {
                    item = Some(k);
                    tail
                }
                Err(_) => {
                    eprintln!("{USAGE}");
                    return 2;
                }
            },
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        };
    }
    let modes = [record.is_some(), item.is_some(), grep.is_some(), about.is_some(), paged && about.is_none()]
        .iter()
        .filter(|&&m| m)
        .count();
    if modes > 1 || (record.is_none() && item.is_none() && (!field.is_empty() || path.is_some())) {
        eprintln!("{USAGE}");
        return 2;
    }
    let h = home();
    let Ok(store) = Store::new(&h) else { return 1 };
    if let Some(q) = about {
        return match store.about(handle, q) {
            Ok(text) => {
                Meter::new(&h).recovery(handle);
                if std::io::stdout().write_all(text.as_bytes()).is_ok() {
                    0
                } else {
                    1
                }
            }
            Err(message) => {
                println!("{message}");
                1
            }
        };
    }
    if let Some(q) = grep {
        return match store.search(handle, q) {
            Ok(text) => {
                Meter::new(&h).recovery(handle);
                if std::io::stdout().write_all(text.as_bytes()).is_ok() {
                    0
                } else {
                    1
                }
            }
            Err(message) => {
                println!("{message}");
                1
            }
        };
    }
    if let Some(k) = item {
        return match store.item_in(handle, path, k, &field) {
            Ok(text) => {
                Meter::new(&h).recovery(handle);
                if std::io::stdout().write_all(text.as_bytes()).is_ok() {
                    0
                } else {
                    1
                }
            }
            Err(message) => {
                println!("{message}");
                1
            }
        };
    }
    if let Some((key, value)) = record {
        return match store.lookup_in(handle, path, key, value, &field) {
            Ok(text) => {
                Meter::new(&h).recovery(handle);
                if std::io::stdout().write_all(text.as_bytes()).is_ok() {
                    0
                } else {
                    1
                }
            }
            Err(message) => {
                println!("{message}");
                1
            }
        };
    }
    let Some(text) = store.get(handle, start, lines) else {
        println!("{}", store.absent(handle));
        return 1;
    };
    if start == 1 {
        Meter::new(&h).recovery(handle);
    }
    let re = regex::Regex::new(r"pithio_more\(handle='([0-9a-f]+)', start_line=(\d+)\)").unwrap();
    let mc = more_command();
    let text = re.replace_all(&text, |c: &regex::Captures| format!("{mc} {} --start {}", &c[1], &c[2]));
    let _ = std::io::stdout().write_all(text.as_bytes());
    0
}

const HOOK_MATCHER: &str = "^(Bash|PowerShell|Read|Grep|WebFetch|mcp__.*)$";

fn init_claude_code(args: &[&str]) -> i32 {
    let target = claude_settings(args);
    if !args.contains(&"--write") {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "pithio".into());
        let (entry, _) = claude_entries(&exe);
        println!(
            "Add this to {} (merge with any existing \"hooks\" and \"permissions\"), or rerun with --write:\n",
            target.display()
        );
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"hooks": {"PostToolUse": [entry]},
                                                                       "permissions": {"allow": more_rules(&exe)}}))
            .unwrap()
        );
        return 0;
    }
    match claude_install(&target) {
        Ok(backup) => {
            if let Some(b) = backup {
                println!("backup: {}", b.display());
            }
            println!("wrote pithio hook to {}. Restart Claude Code. See savings: pithio stats", target.display());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn claude_entries(exe: &str) -> (serde_json::Value, serde_json::Value) {
    let quoted = |sub: &str| format!("\"{exe}\" {sub}");
    (
        serde_json::json!({"matcher": HOOK_MATCHER, "hooks": [{"type": "command", "command": quoted("hook"), "timeout": 30}]}),
        serde_json::json!({"hooks": [{"type": "command", "command": quoted("session-hook"), "timeout": 10}]}),
    )
}

fn drop_pithio_hooks(groups: &mut Vec<serde_json::Value>) -> usize {
    let mut removed = 0;
    groups.retain_mut(|group| match group.get_mut("hooks").and_then(|v| v.as_array_mut()) {
        Some(hs) if hs.iter().any(is_pithio_hook) => {
            let had = hs.len();
            hs.retain(|h| !is_pithio_hook(h));
            removed += had - hs.len();
            !hs.is_empty()
        }
        _ => true,
    });
    removed
}

/// Adds pithio's hooks and its recovery permissions to a Claude Code settings file and keeps everything else in it.
/// The first change to an existing file leaves a backup beside it; its path is returned.
pub fn claude_install(target: &Path) -> Result<Option<PathBuf>, String> {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "pithio".into());
    let (entry, session) = claude_entries(&exe);
    let mut cfg: serde_json::Value = serde_json::json!({});
    let mut bom = "";
    let mut existing = None;
    if target.exists() {
        let text = std::fs::read_to_string(target).map_err(|_| format!("cannot read {}", target.display()))?;
        let body = match text.strip_prefix('\u{feff}') {
            Some(rest) => {
                bom = "\u{feff}";
                rest
            }
            None => text.as_str(),
        };
        cfg = serde_json::from_str(body)
            .map_err(|_| format!("{} is not valid JSON; left unchanged", target.display()))?;
        existing = Some(text);
    }
    let unchanged = |what: &str| {
        format!(
            "{}: {what}; left unchanged. Add the hook by hand (pithio init --agent claude-code prints it).",
            target.display()
        )
    };
    let top = cfg.as_object_mut().ok_or_else(|| unchanged("top level is not a JSON object"))?;
    let hooks = top
        .entry("hooks")
        .or_insert(serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| unchanged("\"hooks\" is not an object"))?;
    let post = hooks
        .entry("PostToolUse")
        .or_insert(serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| unchanged("\"hooks.PostToolUse\" is not a list"))?;
    drop_pithio_hooks(post);
    post.push(entry);
    let ss = hooks
        .entry("SessionStart")
        .or_insert(serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| unchanged("\"hooks.SessionStart\" is not a list"))?;
    drop_pithio_hooks(ss);
    ss.push(session);
    let perms = top
        .entry("permissions")
        .or_insert(serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| unchanged("\"permissions\" is not an object"))?;
    let list = perms
        .entry("allow")
        .or_insert(serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| unchanged("\"permissions.allow\" is not a list"))?;
    for rule in more_rules(&exe) {
        if !list.iter().any(|r| r.as_str() == Some(rule.as_str())) {
            list.push(serde_json::Value::String(rule));
        }
    }
    let mut backup_written = None;
    if let Some(text) = existing.as_deref().filter(|text| matches!(claude_without(text, target), Ok(None))) {
        let backup = target.with_file_name("settings.json.pithio-backup");
        if !backup.exists() {
            std::fs::write(&backup, text).map_err(|_| "cannot write backup".to_string())?;
            backup_written = Some(backup);
        }
    }
    if let Some(dir) = target.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(target, format!("{bom}{}", serde_json::to_string_pretty(&cfg).unwrap()))
        .map_err(|_| format!("cannot write {}", target.display()))?;
    Ok(backup_written)
}

fn claude_without(text: &str, target: &Path) -> Result<Option<String>, String> {
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let mut cfg = serde_json::from_str::<serde_json::Value>(body)
        .map_err(|_| format!("{} is not valid JSON; left unchanged", target.display()))?;
    let mut removed = 0;
    if let Some(hooks) = cfg.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for event in ["PostToolUse", "SessionStart"] {
            if let Some(arr) = hooks.get_mut(event).and_then(|p| p.as_array_mut()) {
                removed += drop_pithio_hooks(arr);
                if arr.is_empty() {
                    hooks.remove(event);
                }
            }
        }
        if hooks.is_empty() {
            cfg.as_object_mut().map(|o| o.remove("hooks"));
        }
    }
    if let Some(list) = cfg.pointer_mut("/permissions/allow").and_then(|l| l.as_array_mut()) {
        let had = list.len();
        list.retain(|r| {
            !r.as_str().is_some_and(|r| {
                r.contains("pithio") && [" more:*)", " q:*)", " grep:*)", " recall:*)"].iter().any(|s| r.ends_with(s))
            })
        });
        removed += had - list.len();
        if had > 0 && list.is_empty() {
            if let Some(permissions) = cfg.get_mut("permissions").and_then(|p| p.as_object_mut()) {
                permissions.remove("allow");
                if permissions.is_empty() {
                    cfg.as_object_mut().map(|o| o.remove("permissions"));
                }
            }
        }
    }
    Ok((removed > 0).then(|| format!("{bom}{}", serde_json::to_string_pretty(&cfg).unwrap())))
}

/// Removes pithio's hooks and permissions from a Claude Code settings file, keeping a backup of the file as it was.
/// Returns the backup's path, or None when the file holds nothing of pithio's.
pub fn claude_remove(target: &Path) -> Result<Option<PathBuf>, String> {
    let Ok(text) = std::fs::read_to_string(target) else { return Ok(None) };
    let Some(out) = claude_without(&text, target)? else { return Ok(None) };
    let backup = target.with_file_name("settings.json.before-pithio-uninstall");
    if std::fs::write(&backup, &text).is_err() || std::fs::write(target, out).is_err() {
        return Err(format!("cannot write {}", target.display()));
    }
    Ok(Some(backup))
}

fn uninstall_claude_code(args: &[&str]) -> i32 {
    let target = claude_settings(args);
    if !args.contains(&"--write") {
        let Ok(text) = std::fs::read_to_string(&target) else {
            println!("no pithio hook in {}", target.display());
            return 0;
        };
        return match claude_without(&text, &target) {
            Ok(Some(out)) => {
                println!("Would remove pithio's hook and its `pithio more` permission rules from {} (rerun with --write). The file would then read:\n\n{out}",
                         target.display());
                0
            }
            Ok(None) => {
                println!("no pithio hook in {}", target.display());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    match claude_remove(&target) {
        Ok(Some(backup)) => {
            println!(
                "removed pithio from {} (backup: {}). Restart Claude Code to apply.",
                target.display(),
                backup.display()
            );
            0
        }
        Ok(None) => {
            println!("no pithio hook in {}", target.display());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub fn is_pithio_hook(h: &serde_json::Value) -> bool {
    let c = h["command"].as_str().unwrap_or("");
    c.contains("pithio") && c.trim_end().ends_with("hook")
}

/// Claude Code's settings file: the user's (all projects), or a project's with `--project DIR`.
pub fn claude_settings(args: &[&str]) -> PathBuf {
    match args.iter().position(|a| *a == "--project").and_then(|i| args.get(i + 1)) {
        Some(p) => PathBuf::from(p).join(".claude").join("settings.json"),
        None => pithio_core::store::user_home().join(".claude").join("settings.json"),
    }
}

fn pause_main(off: bool, rest: &[&str]) -> i32 {
    let app = match rest {
        [] => None,
        ["--agent", a] if APPS.contains(a) => Some(*a),
        _ => {
            eprintln!("usage: pithio {} [--agent {}]", if off { "off" } else { "on" }, APPS.join("|"));
            return 2;
        }
    };
    if let Err(e) = set_paused(app, off) {
        eprintln!("pithio: {e}");
        return 1;
    }
    match (off, app) {
        (true, None) => {
            println!("pithio is paused: every agent now gets its tools' full output. Resume with `pithio on`.")
        }
        (true, Some(a)) => {
            println!("pithio is paused for {a}: it gets its tools' full output. Resume with `pithio on --agent {a}`.")
        }
        (false, None) if !paused_apps().is_empty() => {
            println!("pithio is on (still paused for: {}).", paused_apps().join(", "))
        }
        (false, None) => println!("pithio is on: long tool output is shortened again."),
        (false, Some(a)) if paused() => {
            println!("{a} resumed, but pithio is paused for every app; `pithio on` resumes all.")
        }
        (false, Some(a)) => println!("pithio is on for {a} again."),
    }
    0
}

fn status_main() -> i32 {
    let h = home();
    let day_ago =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
            - 86400;
    let recent: Vec<_> =
        Meter::new(&h).records().into_iter().filter(|r| r.t >= day_ago && r.tokens_out < r.tokens_in).collect();
    let (tin, tout) = recent.iter().fold((0, 0), |(a, b), r| (a + r.tokens_in, b + r.tokens_out));
    if paused() {
        println!("pithio is PAUSED: agents get full output. Resume with `pithio on`.");
    } else if !paused_apps().is_empty() {
        println!("pithio is on, paused for: {}.", paused_apps().join(", "));
    } else {
        println!("pithio is on.");
    }
    println!("last 24 hours: {} outputs shortened, {tin} -> {tout} tokens", recent.len());
    println!("more: `pithio show`, `pithio dashboard`; setup check: `pithio doctor`");
    0
}

fn filter_main(args: &[&str]) -> i32 {
    let mut agent = "shell";
    let (mut tool, mut command, mut focus) = ("tool".to_string(), None::<String>, None::<String>);
    let mut rest = args;
    while !rest.is_empty() {
        rest = match rest {
            ["--agent", a, tail @ ..] if APPS.contains(a) => {
                agent = a;
                tail
            }
            ["--tool", t, tail @ ..] => {
                tool = t.to_string();
                tail
            }
            ["--command", c, tail @ ..] => {
                command = Some(c.to_string());
                tail
            }
            ["--focus", f, tail @ ..] => {
                focus = Some(f.chars().take(1000).collect());
                tail
            }
            _ => {
                eprintln!(
                    "usage: pithio filter --agent {} [--tool NAME] [--command TEXT] [--focus TEXT] < output",
                    APPS.join("|")
                );
                return 2;
            }
        };
    }
    const MAX: u64 = 64 * 1024 * 1024;
    let mut raw = Vec::new();
    if std::io::stdin().take(MAX + 1).read_to_end(&mut raw).is_err() {
        return 1;
    }
    let out = std::io::stdout();
    let mut out = out.lock();
    let passthrough = |out: &mut std::io::StdoutLock<'_>, raw: &[u8]| {
        let _ = out.write_all(raw);
        0
    };
    if raw.len() as u64 > MAX || paused_for(agent) {
        return passthrough(&mut out, &raw);
    }
    let Ok(text) = std::str::from_utf8(&raw) else { return passthrough(&mut out, &raw) };
    let result = std::panic::catch_unwind(|| {
        let h = home();
        let store = Store::new(&h).ok()?;
        let mut s = settings();
        if let Some(f) = focus.as_deref().filter(|f| !f.trim().is_empty()) {
            s.question = Some(
                [command.as_deref().unwrap_or(""), f]
                    .join(
                        "
",
                    )
                    .trim()
                    .to_string(),
            );
        }
        let mut ctx = hook::Ctx { store: &store, settings: &s, notes: Vec::new() };
        let shortened = hook::trim_from(text, &tool, command.as_deref(), &mut ctx).ok().flatten();
        let meter = Meter::new(&h);
        for n in &ctx.notes {
            meter.record(agent, &n.tool, n.tokens_in, n.tokens_out, &n.method, n.handle.as_deref());
        }
        shortened
            .map(|s| s.replace("kept locally as handle ", &format!("kept locally; fetch with: {} ", more_command())))
    });
    match result {
        Ok(Some(s)) => {
            let _ = out.write_all(s.as_bytes());
            0
        }
        Ok(None) => passthrough(&mut out, &raw),
        Err(_) => {
            record_panic(agent);
            passthrough(&mut out, &raw)
        }
    }
}

/// The note added when the terse-replies setting is on: shorter prose, never shorter code or warnings.
pub const TERSE: &str = "Keep prose replies brief: give results and decisions without restating the question, the \
context or what you are about to do. Never shorten code, file paths, commands, error messages, or warnings about \
destructive or irreversible actions; write those in full.";

/// The `terse` setting in the config file (off unless set).
pub fn terse_on() -> bool {
    std::fs::read_to_string(home().join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.pointer("/settings/terse").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

fn session_hook_main(agent: &str) -> i32 {
    let mut event = Vec::new();
    let _ = std::io::stdin().take(1 << 20).read_to_end(&mut event);
    if paused_for(agent) {
        return 0;
    }
    let event: serde_json::Value = serde_json::from_slice(&event).unwrap_or_default();
    let terse = (agent == "claude-code" && terse_on()).then(|| TERSE.to_string());
    let parts: Vec<String> = terse.into_iter().chain(crate::recall::note_for(&event)).collect();
    if !parts.is_empty() {
        let reply = serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "SessionStart", "additionalContext": parts.join("\n\n")}});
        let _ = std::io::stdout().write_all(reply.to_string().as_bytes());
    }
    0
}

/// Instructions for agents pithio cannot hook into (Windsurf, Cline, Aider, Antigravity, any agent that reads an
/// `AGENTS.md`): `pithio rules` prints them for the agent's rules file.
pub const RULES: &str = "## pithio (shortens long tool output; the full output stays on this machine)

- Run commands whose output can be long (test runs, builds, logs, `git log`, JSON from `curl`) as
  `pithio run -- <command>`. The command runs as usual; only its output is shortened.
- Lines that start with `[pithio:` are pithio's notes, not part of the data. They say what was shortened and give a
  handle for the full output.
- When the answer you need is not shown, fetch it instead of guessing:
  `pithio more <handle> --item N` (item N of a list, 1 = the first), `--record FIELD VALUE` (one record),
  `--field NAME` (one field of it), `--grep TEXT` (matching lines), `--start N` (page through the full output).
";

fn more_rules(exe: &str) -> Vec<String> {
    let mut rules = Vec::new();
    let mut add = |r: String| {
        if !rules.contains(&r) {
            rules.push(r)
        }
    };
    for sub in ["more", "q", "grep", "recall"] {
        add(format!("Bash(pithio {sub}:*)"));
        for form in [exe.to_string(), format!("\"{exe}\""), exe.replace('\\', "/")] {
            add(format!("Bash({form} {sub}:*)"));
        }
        add(format!("PowerShell(pithio {sub}:*)"));
        add(format!("PowerShell(& \"{exe}\" {sub}:*)"));
        add(format!("PowerShell(\"{exe}\" {sub}:*)"));
    }
    rules
}

fn forget_main(config: Option<&str>) -> i32 {
    let h = home();
    let mut dirs = vec![h.clone()];
    let cfg = config.map(PathBuf::from).unwrap_or_else(crate::gateway::default_config);
    if cfg.exists() {
        match crate::gateway::store_dir(&cfg.display().to_string()) {
            Ok(d) if std::fs::canonicalize(&d).ok() != std::fs::canonicalize(&h).ok() => dirs.push(d),
            Ok(_) => {}
            Err(e) => {
                eprintln!("pithio: {e}");
                return 1;
            }
        }
    }
    for d in dirs {
        match Store::new(&d) {
            Ok(s) => println!("removed {} stored originals from {}", s.forget(), s.dir.display()),
            Err(e) => {
                eprintln!("pithio: {e}");
                return 1;
            }
        }
    }
    0
}

fn agent_arg<'a>(args: &[&'a str]) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == "--agent").map(|w| w[1])
}

/// Some(exit code) if the arguments are a user command.
pub fn dispatch(a: &[&str]) -> Option<i32> {
    match a {
        ["gain"] => Some(crate::gain::main()),
        ["setup", rest @ ..] => Some(crate::setup::main(rest, true)),
        ["remove", rest @ ..] => Some(crate::setup::main(rest, false)),
        ["codex-hook"] => Some(crate::shell_hook::hook(crate::shell_hook::Agent::Codex)),
        ["cursor-hook"] => Some(crate::shell_hook::hook(crate::shell_hook::Agent::Cursor)),
        ["copilot-hook"] => Some(crate::shell_hook::hook(crate::shell_hook::Agent::Copilot)),
        ["copilot-post-hook"] => Some(crate::post_hook::copilot_main()),
        ["antigravity-hook"] => Some(crate::post_hook::antigravity_main()),
        ["copilot-prompt-hook"] => Some(crate::post_hook::copilot_prompt_main()),
        ["gemini-post-hook"] => Some(crate::post_hook::gemini_main()),
        ["gemini-hook"] => Some(crate::shell_hook::hook(crate::shell_hook::Agent::Gemini)),
        ["init", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "codex"]) => {
            Some(crate::shell_hook::init(crate::shell_hook::Agent::Codex, rest))
        }
        ["init", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "cursor"]) => {
            Some(crate::shell_hook::init(crate::shell_hook::Agent::Cursor, rest))
        }
        ["init", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "copilot"]) => {
            Some(crate::shell_hook::init(crate::shell_hook::Agent::Copilot, rest))
        }
        ["init", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "gemini"]) => {
            Some(crate::shell_hook::init(crate::shell_hook::Agent::Gemini, rest))
        }
        ["hook", ..] => Some(hook_main()),
        ["more", rest @ ..] => Some(more_main(rest)),
        ["recall", rest @ ..] => Some(crate::recall::main(rest)),
        ["recall-note", id] => Some(crate::recall::summary_line(id)),
        ["q", rest @ ..] => Some(q_main(rest)),
        ["grep", rest @ ..] => Some(grep_main(rest)),
        ["doctor", rest @ ..] => Some(crate::doctor::main(rest)),
        ["show", rest @ ..] => Some(crate::trust::show_main(rest)),
        ["audit", rest @ ..] => Some(crate::trust::audit_main(rest)),
        ["diagnose", rest @ ..] => Some(crate::diagnose::main(rest)),
        ["proxy", rest @ ..] => Some(crate::proxy::main(rest)),
        ["dashboard", rest @ ..] => Some(crate::dashboard::main(rest)),
        ["off", rest @ ..] => Some(pause_main(true, rest)),
        ["on", rest @ ..] => Some(pause_main(false, rest)),
        ["status"] => Some(status_main()),
        ["uninstall", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "claude-code"]) => {
            Some(uninstall_claude_code(rest))
        }
        ["uninstall", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "codex"]) => {
            Some(crate::shell_hook::uninstall(crate::shell_hook::Agent::Codex, rest))
        }
        ["uninstall", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "cursor"]) => {
            Some(crate::shell_hook::uninstall(crate::shell_hook::Agent::Cursor, rest))
        }
        ["uninstall", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "copilot"]) => {
            Some(crate::shell_hook::uninstall(crate::shell_hook::Agent::Copilot, rest))
        }
        ["uninstall", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "gemini"]) => {
            Some(crate::shell_hook::uninstall(crate::shell_hook::Agent::Gemini, rest))
        }
        ["rules"] => {
            print!("{RULES}");
            Some(0)
        }
        ["filter", rest @ ..] => Some(filter_main(rest)),
        ["session-hook", ..] => Some(session_hook_main("claude-code")),
        ["codex-session-hook"] => Some(session_hook_main("codex")),
        ["droid-hook"] => Some(crate::hook_agents::hook("droid")),
        ["devin-hook"] => Some(crate::hook_agents::hook("devin")),
        ["vibe-hook"] => Some(crate::hook_agents::hook("vibe")),
        ["init", rest @ ..] if agent_arg(rest).is_some_and(|a| crate::hook_agents::AGENTS.contains(&a)) => {
            Some(crate::hook_agents::init(rest))
        }
        ["uninstall", rest @ ..] if agent_arg(rest).is_some_and(|a| crate::hook_agents::AGENTS.contains(&a)) => {
            Some(crate::hook_agents::uninstall(rest))
        }
        ["init", rest @ ..] if agent_arg(rest).is_some_and(crate::plugins::known) => Some(crate::plugins::init(rest)),
        ["uninstall", rest @ ..] if agent_arg(rest).is_some_and(crate::plugins::known) => {
            Some(crate::plugins::uninstall(rest))
        }
        ["forget"] => Some(forget_main(None)),
        ["forget", "--config", config] => Some(forget_main(Some(config))),
        ["stats"] => {
            println!("{}", Meter::new(&home()).summary());
            Some(0)
        }
        ["stats", "--config", config] => match crate::gateway::store_dir(config) {
            Ok(root) => {
                println!("{}", Meter::new(&root).summary());
                Some(0)
            }
            Err(e) => {
                eprintln!("pithio: {e}");
                Some(1)
            }
        },
        ["init"] => Some(crate::gateway::init(&crate::gateway::default_config())),
        ["init", "--config", config] => Some(crate::gateway::init(std::path::Path::new(config))),
        ["serve"] => Some(crate::gateway::serve(&crate::gateway::default_config().display().to_string())),
        ["serve", "--config", config] => Some(crate::gateway::serve(config)),
        ["init", rest @ ..] if rest.windows(2).any(|w| w == ["--agent", "claude-code"]) => Some(init_claude_code(rest)),
        ["--version"] | ["-V"] => {
            println!("pithio {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grep_flags_that_are_always_on_are_not_searched_for() {
        assert_eq!(without_grep_flags(&["-i", "-n", "timeout"]), ["timeout"]);
        assert_eq!(without_grep_flags(&["-in", "--", "-i"]), ["-i"]);
        assert_eq!(without_grep_flags(&["-i"]), ["-i"]);
        assert_eq!(without_grep_flags(&["error", "-i"]), ["error", "-i"]);
    }

    #[test]
    fn an_event_counts_as_a_session_s_when_any_of_its_ids_is_there() {
        assert!(from_a_session(r#"{"session_id": "s1", "tool_name": "Bash"}"#));
        assert!(from_a_session(r#"{"transcript_path": "/t.jsonl", "tool_name": "Bash"}"#));
        assert!(from_a_session(r#"{"tool_use_id": "toolu_1", "tool_name": "Bash"}"#));
        assert!(!from_a_session(r#"{"tool_name": "Bash", "tool_input": {"command": "x"}}"#));
        assert!(!from_a_session(r#"{"session_id": "", "tool_name": "Bash"}"#));
    }

    #[test]
    fn subagents_without_a_shell_are_not_given_cuts_they_cannot_undo() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join(".claude").join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("reader.md"), "---\nname: reader\ntools: WebFetch, Read\n---\nReads.\n").unwrap();
        std::fs::write(agents.join("builder.md"), "---\nname: builder\ntools: Read, Bash\n---\nBuilds.\n").unwrap();
        std::fs::write(agents.join("anything.md"), "---\nname: anything\n---\nAll tools.\n").unwrap();
        let ev = |kind: Option<&str>| {
            let mut e = serde_json::json!({"cwd": dir.path().to_str().unwrap(), "tool_name": "Bash"});
            if let Some(k) = kind {
                e["agent_id"] = serde_json::json!("a1");
                e["agent_type"] = serde_json::json!(k);
            }
            e.to_string()
        };
        assert!(caller_can_recover(&ev(None)), "the main agent");
        assert!(!caller_can_recover(&ev(Some("reader"))));
        assert!(caller_can_recover(&ev(Some("builder"))));
        assert!(caller_can_recover(&ev(Some("anything"))), "no tools line: every tool");
        assert!(caller_can_recover(&ev(Some("Explore"))));
        assert!(!caller_can_recover(&ev(Some("web-fetch"))));
        assert!(!caller_can_recover(&ev(Some("unknown-plugin-agent"))));
    }

    #[test]
    fn the_recovery_command_runs_in_every_shell_without_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("my tools");
        std::fs::create_dir_all(&spaced).unwrap();
        let exe = spaced.join("pithio.exe");
        std::fs::write(&exe, b"x").unwrap();
        let line = shell_neutral(&exe);
        if cfg!(windows) {
            assert!(!line.contains(' ') && !line.contains('"') && !line.contains('\\'), "{line}");
        } else {
            assert_eq!(line, format!("\"{}\"", exe.display()));
        }
    }

    fn init_with(existing: Option<&str>) -> (i32, String, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".claude").join("settings.json");
        if let Some(text) = existing {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
        }
        let project = dir.path().display().to_string();
        let mut code = 0;
        for _ in 0..2 {
            code = init_claude_code(&["--project", &project, "--write"]);
        }
        (code, std::fs::read_to_string(&file).unwrap(), dir)
    }

    #[test]
    fn init_keeps_user_settings_order_and_hooks() {
        let (code, text, _d) = init_with(Some(
            r#"{"permissions":{"allow":["Bash(ls)"]},"env":{"A":"1"},"hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"lint.sh"},{"type":"command","command":"old/pithio hook"}]}]}}"#,
        ));
        assert_eq!(code, 0);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["permissions", "env", "hooks"]);
        let cmds: Vec<&str> = v["hooks"]["PostToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["hooks"].as_array().unwrap())
            .map(|h| h["command"].as_str().unwrap())
            .collect();
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0], "lint.sh");
        assert!(cmds[1].ends_with(" hook") && cmds[1] != "old/pithio hook");
        let allow: Vec<&str> =
            v["permissions"]["allow"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
        assert_eq!(allow[0], "Bash(ls)");
        assert!(allow.contains(&"Bash(pithio more:*)") && allow.iter().any(|r| r.starts_with("PowerShell(& \"")));
        assert!(
            allow[1..].iter().all(|r| [" more:*)", " q:*)", " grep:*)", " recall:*)"].iter().any(|s| r.contains(s))),
            "{allow:?}"
        );
        assert!(["q", "grep", "recall"].iter().all(|c| allow.contains(&format!("Bash(pithio {c}:*)").as_str())));
        let (_, again, _d2) = init_with(Some(&text));
        let v2: serde_json::Value = serde_json::from_str(&again).unwrap();
        assert_eq!(v2["permissions"]["allow"].as_array().unwrap().len(), allow.len());
    }

    #[test]
    fn init_adds_one_session_start_entry_and_uninstall_removes_it() {
        let (code, text, dir) =
            init_with(Some(r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"greet.sh"}]}]}}"#));
        assert_eq!(code, 0);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let cmds: Vec<&str> = v["hooks"]["SessionStart"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["hooks"].as_array().unwrap())
            .map(|h| h["command"].as_str().unwrap())
            .collect();
        assert_eq!(cmds.len(), 2, "{cmds:?}");
        assert_eq!(cmds[0], "greet.sh");
        assert!(cmds[1].ends_with(" session-hook"));
        let project = dir.path().display().to_string();
        assert_eq!(uninstall_claude_code(&["--project", &project, "--write"]), 0);
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(".claude").join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(after["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
        assert!(after.pointer("/hooks/PostToolUse").is_none());
    }

    #[test]
    fn uninstall_restores_the_users_claude_code_settings() {
        let original = r#"{"permissions":{"allow":["Bash(ls)"]},"env":{"A":"1"},"hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"lint.sh"}]}]}}"#;
        let (_, installed, dir) = init_with(Some(original));
        assert!(installed.contains("pithio"));
        let project = dir.path().display().to_string();
        assert_eq!(uninstall_claude_code(&["--project", &project]), 0);
        assert!(std::fs::read_to_string(dir.path().join(".claude").join("settings.json")).unwrap().contains("pithio"));
        assert_eq!(uninstall_claude_code(&["--project", &project, "--write"]), 0);
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(".claude").join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(after, serde_json::from_str::<serde_json::Value>(original).unwrap());
    }

    #[test]
    fn setup_twice_backs_up_nothing_of_pithios_and_removal_leaves_no_empty_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let backup = dir.path().join("settings.json.pithio-backup");
        assert_eq!(claude_install(&file), Ok(None));
        assert_eq!(claude_install(&file), Ok(None));
        assert!(!backup.exists());
        claude_remove(&file).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        std::fs::write(&file, r#"{"model":"opus"}"#).unwrap();
        assert_eq!(claude_install(&file), Ok(Some(backup.clone())));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), r#"{"model":"opus"}"#);
    }

    #[test]
    fn init_refuses_unexpected_shapes_and_keeps_bom() {
        for bad in ["[]", r#"{"hooks":null}"#, r#"{"hooks":{"PostToolUse":{}}}"#, r#"{"hooks": "#] {
            let (code, text, d) = init_with(Some(bad));
            assert_eq!((code, text.as_str()), (1, bad));
            assert!(!d.path().join(".claude").join("settings.json.pithio-backup").exists());
        }
        let (code, text, _d) = init_with(Some("\u{feff}{\"model\":\"opus\"}"));
        assert_eq!(code, 0);
        assert!(text.starts_with('\u{feff}') && text.contains("\"model\": \"opus\"") && text.contains("PostToolUse"));
    }
}
