//! pithio MCP gateway: one stdio MCP server that fronts the user's MCP servers
//! (connectors) and trims their tool results with the same engine as the hook.
//!
//! No async runtime: one reader thread per connector, one worker thread per `tools/call`, and newline-delimited
//! JSON-RPC on stdio (the MCP stdio transport). Connectors start in parallel. Remote (`url`) connectors
//! are spoken to over Streamable HTTP (`remote.rs`), with optional `headers` (for example an auth token).
//!
//! Limits: upstream structured content is not validated against the tool's
//! output schema (only its presence is checked; the client validates what it receives), and when the engine
//! would raise on a text block the block passes through unchanged instead of failing the call.

use pithio_core::formats::json::{self, Val};
use pithio_core::pipeline::{self, Settings};
use pithio_core::usage::meter::Meter;
use pithio_core::{formats::text, store::Store};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROTOCOL_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

const FOCUS_DESC: &str = "Optional. In a few words, what you need from this result (e.g. 'failing test names', \
'who decided the release date'). Used only to keep the most relevant items when the result is large.";

fn local_tool_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn more_tool() -> Value {
    json!({
        "name": "pithio_more",
        "annotations": local_tool_annotations(),
        "description": "Return the original, untrimmed output that pithio shortened. Use the handle from a \
    '[pithio: ... pithio_more(handle=...)]' note. Page by lines, search for the lines containing a text (query, \
    case-insensitive, numbered lines; a table's header comes first), get the parts that best match a few words, \
    each with its place: paragraphs, log lines or records (about, about 1,200 tokens: try it before paging), select a unique JSON record, or take item number N \
    of the list (item, 1 = the first). record.key names its exact string or integer ID field, record.value is its text, \
    and record.field optionally lists nested keys (list positions as numbers) to return one field. path (such as '$.items[2].tags') makes item and record use the list at that path instead of the main list. For exact counts, sums, filters or lookups over a JSON, JSON Lines or table output, give sql instead: a SQL query (SELECT ..., FROM optional) or a shortcut (count <condition>, find <column> = <value>, grep <text>), computed over all its rows; an empty sql lists the tables, columns and example queries.",
        "inputSchema": {"type": "object", "properties": {
            "handle": {"type": "string"},
            "query": {"type": "string"},
            "about": {"type": "string"},
            "sql": {"type": "string"},
            "record": {"type": "object", "required": ["key", "value"], "additionalProperties": false,
                       "properties": {"key": {"type": "string"}, "value": {"type": "string"},
                                      "field": {"type": "array", "items": {"type": "string"}}}},
            "item": {"type": "integer", "minimum": 1},
            "path": {"type": "string"},
            "start_line": {"type": "integer", "default": 1},
            "max_lines": {"type": "integer", "default": 200}}, "required": ["handle"]}
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum ToolDocs {
    Full,
    Compact,
    Lazy,
}

impl ToolDocs {
    fn parse(v: Option<&Value>) -> Result<ToolDocs, String> {
        match v {
            None | Some(Value::Null) => Ok(ToolDocs::Full),
            Some(Value::String(s)) if s == "full" => Ok(ToolDocs::Full),
            Some(Value::String(s)) if s == "compact" => Ok(ToolDocs::Compact),
            Some(Value::String(s)) if s == "lazy" => Ok(ToolDocs::Lazy),
            Some(other) => Err(format!("tool_descriptions must be \"full\", \"compact\" or \"lazy\", not {other}")),
        }
    }
}

const SUMMARY_MAX: usize = 160;

fn describe_tool() -> Value {
    json!({
        "name": "pithio_describe",
        "annotations": local_tool_annotations(),
        "description": "Return a tool's full description and input schema. The other tools are listed by pithio \
    with a one-line summary only; call this before using a tool whose summary or arguments are not enough.",
        "inputSchema": {"type": "object", "properties": {"tool": {"type": "string", "description": "the tool's name as listed"}},
                        "required": ["tool"]}
    })
}

fn summary(desc: &str) -> String {
    let d = desc.trim();
    let mut end = d.len();
    if let Some(i) = d.find('\n') {
        end = end.min(i)
    }
    let b = d.as_bytes();
    for (i, &c) in b.iter().enumerate().take(end) {
        if matches!(c, b'.' | b'!' | b'?') && b.get(i + 1).is_none_or(|n| n.is_ascii_whitespace()) {
            end = i + 1;
            break;
        }
    }
    let first = d[..end].trim_end();
    if first.chars().count() <= SUMMARY_MAX {
        return first.to_string();
    }
    let cut: String = first.chars().take(SUMMARY_MAX).collect();
    let cut = cut.rfind(' ').map_or(cut.as_str(), |i| &cut[..i]).trim_end();
    format!("{cut} …")
}

fn bare_schema(s: &Value) -> Value {
    let Value::Object(o) = s else { return s.clone() };
    let mut out = Map::new();
    for (k, v) in o {
        let v = match k.as_str() {
            "description" | "title" | "examples" | "$comment" => continue,
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => match v {
                Value::Object(m) => Value::Object(m.iter().map(|(n, s)| (n.clone(), bare_schema(s))).collect()),
                _ => v.clone(),
            },
            "items"
            | "additionalProperties"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contains"
            | "propertyNames"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "additionalItems" => match v {
                Value::Array(a) => Value::Array(a.iter().map(bare_schema).collect()),
                _ => bare_schema(v),
            },
            "anyOf" | "oneOf" | "allOf" | "prefixItems" => match v {
                Value::Array(a) => Value::Array(a.iter().map(bare_schema).collect()),
                _ => v.clone(),
            },
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

type Reply = Result<Value, String>;
type Pending = Arc<Mutex<Option<HashMap<u64, Sender<Reply>>>>>;
type Started = Result<(Upstream, Vec<Value>), String>;

struct StdioConn {
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Pending,
    next: AtomicU64,
    child: Mutex<Child>,
}

fn send_line(w: &Mutex<ChildStdin>, msg: &Value) -> Result<(), String> {
    let mut w = w.lock().unwrap();
    writeln!(w, "{msg}").and_then(|_| w.flush()).map_err(|e| format!("Connection closed: {e}"))
}

const INHERITED_ENV: &[&str] = if cfg!(windows) {
    &[
        "APPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "LOCALAPPDATA",
        "PATH",
        "PATHEXT",
        "PROCESSOR_ARCHITECTURE",
        "SYSTEMDRIVE",
        "SYSTEMROOT",
        "TEMP",
        "USERNAME",
        "USERPROFILE",
    ]
} else {
    &["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"]
};

fn resolve_command(command: &str) -> PathBuf {
    let p = PathBuf::from(command);
    if !cfg!(windows) || p.components().count() > 1 || p.extension().is_some() {
        return p;
    }
    let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        for d in &dirs {
            let c = d.join(format!("{command}{ext}"));
            if c.is_file() {
                return c;
            }
        }
    }
    p
}

impl StdioConn {
    fn spawn(spec: &Map<String, Value>) -> Result<StdioConn, String> {
        let command = spec.get("command").and_then(Value::as_str).ok_or("KeyError: 'command'")?;
        let mut cmd = Command::new(resolve_command(command));
        if let Some(args) = spec.get("args").and_then(Value::as_array) {
            cmd.args(args.iter().map(|a| a.as_str().map(String::from).unwrap_or_else(|| a.to_string())));
        }
        cmd.env_clear();
        for k in INHERITED_ENV {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        if let Some(env) = spec.get("env").and_then(Value::as_object) {
            for (k, v) in env {
                cmd.env(k, v.as_str().map(String::from).unwrap_or_else(|| v.to_string()));
            }
        }
        let mut child =
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().map_err(|e| {
                format!(
                    "{}: {e}",
                    if e.kind() == std::io::ErrorKind::NotFound { "FileNotFoundError" } else { "OSError" }
                )
            })?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let stdout = child.stdout.take().unwrap();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (p, w) = (pending.clone(), stdin.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).split(b'\n') {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_slice::<Value>(&line) else { continue };
                if msg.get("method").is_some() {
                    if let Some(id) = msg.get("id") {
                        let reply = if msg["method"] == "ping" {
                            json!({"jsonrpc": "2.0", "id": id, "result": {}})
                        } else {
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
                        };
                        let _ = send_line(&w, &reply);
                    }
                    continue;
                }
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                let tx = p.lock().unwrap().as_mut().and_then(|m| m.remove(&id));
                if let Some(tx) = tx {
                    let r = match msg.get("error") {
                        Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(r);
                }
            }
            *p.lock().unwrap() = None;
        });
        Ok(StdioConn { stdin, pending, next: AtomicU64::new(1), child: Mutex::new(child) })
    }

    fn request(&self, method: &str, params: Value, timeout: Option<Duration>) -> Reply {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        match self.pending.lock().unwrap().as_mut() {
            Some(m) => {
                m.insert(id, tx);
            }
            None => return Err("Connection closed".into()),
        }
        send_line(&self.stdin, &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        match timeout {
            Some(t) => {
                rx.recv_timeout(t).unwrap_or_else(|_| Err(format!("no reply to {method} within {}s", t.as_secs())))
            }
            None => rx.recv().unwrap_or_else(|_| Err("Connection closed".into())),
        }
    }

    fn kill(&self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

enum Upstream {
    Stdio(StdioConn),
    Http(crate::remote::HttpConn),
}

impl Upstream {
    fn spawn(spec: &Map<String, Value>) -> Result<Upstream, String> {
        match spec.get("url") {
            Some(u) => {
                let url = u.as_str().ok_or("TypeError: url is not a string")?;
                Ok(Upstream::Http(crate::remote::HttpConn::new(url, spec.get("headers").and_then(Value::as_object))))
            }
            None => StdioConn::spawn(spec).map(Upstream::Stdio),
        }
    }

    fn request(&self, method: &str, params: Value, timeout: Option<Duration>) -> Reply {
        match self {
            Upstream::Stdio(c) => c.request(method, params, timeout),
            Upstream::Http(c) => c.request(method, params, timeout),
        }
    }

    fn notify(&self, method: &str) -> Result<(), String> {
        match self {
            Upstream::Stdio(c) => send_line(&c.stdin, &json!({"jsonrpc": "2.0", "method": method})),
            Upstream::Http(c) => c.notify(method),
        }
    }

    fn kill(&self) {
        match self {
            Upstream::Stdio(c) => c.kill(),
            Upstream::Http(c) => c.close(),
        }
    }

    fn connect(&self) -> Result<Vec<Value>, String> {
        let init = json!({"protocolVersion": PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1], "capabilities": {},
                          "clientInfo": {"name": "pithio", "version": env!("CARGO_PKG_VERSION")}});
        self.request("initialize", init, Some(CONNECT_TIMEOUT))?;
        self.notify("notifications/initialized")?;
        let (mut tools, mut cursor) = (Vec::new(), Value::Null);
        loop {
            let params = if cursor.is_null() { json!({}) } else { json!({"cursor": cursor}) };
            let page = self.request("tools/list", params, Some(CONNECT_TIMEOUT))?;
            tools.extend(page.get("tools").and_then(Value::as_array).cloned().unwrap_or_default());
            cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
            if cursor.is_null() || cursor == "" {
                return Ok(tools);
            }
        }
    }
}

struct Route {
    server: String,
    tool: Value,
}

pub struct Gateway {
    store: Store,
    meter: Meter,
    base: Settings,
    servers: Map<String, Value>,
    clients: HashMap<String, Upstream>,
    order: Vec<String>,
    routes: HashMap<String, Route>,
    focus_added: HashSet<String>,
    docs: ToolDocs,
}

const NAME_MAX: usize = 64;

fn marked_name(server: &str, tool: &str) -> String {
    let full = format!("{server}__{tool}");
    let mark = &Store::handle(&format!("{server}\n{tool}"))[..8];
    let start: String = full.chars().take(NAME_MAX - mark.len() - 1).collect();
    format!("{start}_{mark}")
}

fn exposed_name(server: &str, tool: &str) -> String {
    let full = format!("{server}__{tool}");
    if full.chars().count() <= NAME_MAX {
        full
    } else {
        marked_name(server, tool)
    }
}

fn with_focus(schema: Option<&Value>) -> Value {
    let mut s = match schema {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => json!({"type": "object", "properties": {}}),
    };
    if s.get("type") == Some(&json!("object")) {
        let props = s.as_object_mut().unwrap().entry("properties").or_insert(json!({}));
        if let Some(p) = props.as_object_mut() {
            p.entry("focus").or_insert(json!({"type": "string", "description": FOCUS_DESC}));
        }
    }
    s
}

fn mirrors_text(schema: &Value, content: &[Value], structured: &Value) -> bool {
    let [only] = content else { return false };
    if only.get("type") != Some(&json!("text")) || *structured != json!({"content": only["text"]}) {
        return false;
    }
    const PLAIN: [&str; 7] =
        ["$schema", "title", "description", "type", "properties", "required", "additionalProperties"];
    schema.get("type") == Some(&json!("object"))
        && schema.as_object().is_some_and(|o| o.keys().all(|k| PLAIN.contains(&k.as_str())))
        && schema.get("properties") == Some(&json!({"content": {"type": "string"}}))
}

fn text_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn to_int(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => text::strip(s).replace('_', "").parse().ok(),
        _ => None,
    }
}

fn to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

impl Gateway {
    fn new(cfg: &Map<String, Value>, raw_cfg: &str) -> Result<Gateway, String> {
        let root = store_root(cfg.get("store_dir"));
        let store = Store::new(&root).map_err(|e| format!("cannot create store {}: {e}", root.display()))?;
        let mut base = Settings::default();
        if let Ok(parsed) = json::loads(raw_cfg) {
            if let Some(st) = parsed.as_dict().and_then(|c| c.get("settings")).and_then(Val::as_dict) {
                base = crate::cli::apply_settings(base, st.iter());
            }
        }
        let servers = cfg.get("servers").and_then(Value::as_object).cloned().unwrap_or_default();
        let docs = ToolDocs::parse(cfg.get("tool_descriptions"))?;
        Ok(Gateway {
            store,
            meter: Meter::new(&root),
            base,
            servers,
            clients: HashMap::new(),
            order: Vec::new(),
            routes: HashMap::new(),
            focus_added: HashSet::new(),
            docs,
        })
    }

    fn connect(&mut self) {
        let started: Vec<(String, Started)> = std::thread::scope(|sc| {
            let jobs: Vec<_> = self
                .servers
                .iter()
                .map(|(name, spec)| {
                    let name = name.clone();
                    sc.spawn(move || {
                        let r = (|| {
                            let spec = spec.as_object().ok_or("TypeError: connector spec is not an object")?;
                            let up = Upstream::spawn(spec)?;
                            match up.connect() {
                                Ok(tools) => Ok((up, tools)),
                                Err(e) => {
                                    up.kill();
                                    Err(e)
                                }
                            }
                        })();
                        (name, r)
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        for (name, r) in started {
            match r {
                Err(e) => eprintln!("pithio: could not start connector '{name}': {e}"),
                Ok((up, tools)) => {
                    for t in tools {
                        let tname = t.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        let mut ename = exposed_name(&name, &tname);
                        if self.routes.get(&ename).is_some_and(|r| r.server != name) {
                            ename = marked_name(&name, &tname);
                        }
                        let has_focus = t
                            .get("inputSchema")
                            .and_then(|s| s.get("properties"))
                            .and_then(Value::as_object)
                            .is_some_and(|p| p.contains_key("focus"));
                        if has_focus {
                            self.focus_added.remove(&ename);
                        } else {
                            self.focus_added.insert(ename.clone());
                        }
                        if self.routes.insert(ename.clone(), Route { server: name.clone(), tool: t }).is_none() {
                            self.order.push(ename);
                        }
                    }
                    self.clients.insert(name, up);
                }
            }
        }
    }

    fn tools(&self) -> Value {
        let mut out: Vec<Value> = self
            .order
            .iter()
            .map(|ename| {
                let r = &self.routes[ename];
                let desc = r.tool.get("description").and_then(Value::as_str).unwrap_or("");
                let mut t = Map::new();
                t.insert("name".into(), json!(ename));
                if let Some(v) = r.tool.get("title").filter(|v| !v.is_null()) {
                    t.insert("title".into(), v.clone());
                }
                let (desc, schema) = match self.docs {
                    ToolDocs::Full => (desc.to_string(), with_focus(r.tool.get("inputSchema"))),
                    ToolDocs::Compact => {
                        (summary(desc), with_focus(r.tool.get("inputSchema").map(bare_schema).as_ref()))
                    }
                    ToolDocs::Lazy => (summary(desc), json!({"type": "object"})),
                };
                t.insert("description".into(), json!(text::strip(&format!("[{}] {desc}", r.server))));
                t.insert("inputSchema".into(), schema);
                for k in ["outputSchema", "annotations"] {
                    if let Some(v) = r.tool.get(k).filter(|v| !v.is_null()) {
                        t.insert(k.into(), v.clone());
                    }
                }
                Value::Object(t)
            })
            .collect();
        out.push(more_tool());
        if self.docs != ToolDocs::Full {
            out.push(describe_tool());
        }
        json!({"tools": out})
    }

    fn definition(&self, ename: &str) -> Option<String> {
        let r = self.routes.get(ename)?;
        let desc = r.tool.get("description").and_then(Value::as_str).unwrap_or("");
        let def = json!({"name": ename, "description": text::strip(&format!("[{}] {desc}", r.server)),
                         "inputSchema": with_focus(r.tool.get("inputSchema"))});
        Some(serde_json::to_string_pretty(&def).unwrap())
    }

    fn describe(&self, args: &Map<String, Value>) -> Value {
        let tool = args.get("tool").and_then(Value::as_str).unwrap_or("");
        match self.definition(tool) {
            Some(d) => text_result(&d, false),
            None => {
                let names: Vec<&str> = self.order.iter().map(String::as_str).collect();
                text_result(&format!("unknown tool '{tool}'; tools: {}", names.join(", ")), true)
            }
        }
    }

    fn with_definition(&self, ename: &str, mut res: Value, why: &str) -> Value {
        if let (Some(d), Some(c)) = (self.definition(ename), res.get_mut("content").and_then(Value::as_array_mut)) {
            c.push(json!({"type": "text", "text": format!("[pithio: {why}; the tool's full definition follows]
{d}")}));
        }
        res
    }

    fn more(&self, args: &Map<String, Value>) -> Value {
        let handle = args.get("handle").map(to_text).unwrap_or_default();
        let path = args.get("path").and_then(Value::as_str);
        if let Some(sql) = args.get("sql") {
            if ["about", "query", "record", "item", "path", "start_line", "max_lines"]
                .iter()
                .any(|k| args.contains_key(*k))
            {
                return text_result("sql cannot be combined with about, query, record, item or line paging", true);
            }
            let Some(sql) = sql.as_str() else { return text_result("sql must be a string", true) };
            return match self.store.query(&handle, sql) {
                Ok(text) => {
                    self.meter.recovery(&handle);
                    text_result(&text, false)
                }
                Err(e) => text_result(&format!("error: {e}"), true),
            };
        }
        if let Some(about) = args.get("about") {
            let found = if ["query", "record", "item", "path"].iter().any(|k| args.contains_key(*k)) {
                Err("about cannot be combined with query, record or item".into())
            } else {
                match about.as_str() {
                    Some(q) => self.store.about(&handle, q),
                    None => Err("about must be a string".into()),
                }
            };
            return match found {
                Ok(text) => {
                    self.meter.recovery(&handle);
                    text_result(&text, false)
                }
                Err(e) => text_result(&e, true),
            };
        }
        if let Some(query) = args.get("query") {
            let found = if ["record", "item", "path", "start_line", "max_lines"].iter().any(|k| args.contains_key(*k)) {
                Err("query cannot be combined with record, item or line paging".into())
            } else {
                match query.as_str() {
                    Some(q) => self.store.search(&handle, q),
                    None => Err("query must be a string".into()),
                }
            };
            return match found {
                Ok(text) => {
                    self.meter.recovery(&handle);
                    text_result(&text, false)
                }
                Err(e) => text_result(&e, true),
            };
        }
        if path.is_some() && !args.contains_key("item") && !args.contains_key("record") {
            return text_result("path needs item or record", true);
        }
        if let Some(item) = args.get("item") {
            let found = if ["record", "query", "start_line", "max_lines"].iter().any(|k| args.contains_key(*k)) {
                Err("item cannot be combined with record, query or line paging".into())
            } else {
                match to_int(item) {
                    Some(k) if k >= 1 => self.store.item_in(&handle, path, k as usize, &[]),
                    _ => Err("item must be a positive integer".into()),
                }
            };
            return match found {
                Ok(text) => {
                    self.meter.recovery(&handle);
                    text_result(&text, false)
                }
                Err(e) => text_result(&e, true),
            };
        }
        if let Some(record) = args.get("record") {
            let parsed = (|| {
                if args.contains_key("start_line") || args.contains_key("max_lines") {
                    return Err("record lookup cannot be combined with line paging".into());
                }
                let bad = "record needs a string key, string value and optional list of field names";
                let r = record.as_object().ok_or(bad)?;
                let key = r.get("key").and_then(Value::as_str).ok_or(bad)?;
                let value = r.get("value").and_then(Value::as_str).ok_or(bad)?;
                let field: Vec<&str> = match r.get("field") {
                    None => Vec::new(),
                    Some(Value::Array(a)) => a.iter().map(Value::as_str).collect::<Option<_>>().ok_or(bad)?,
                    Some(_) => return Err(bad.into()),
                };
                self.store.lookup_in(&handle, path, key, value, &field)
            })();
            return match parsed {
                Ok(text) => {
                    self.meter.recovery(&handle);
                    text_result(&text, false)
                }
                Err(e) => text_result(&e, true),
            };
        }
        let int = |k: &str, d: i64| args.get(k).map_or(Some(d), to_int);
        let (Some(start), Some(lines)) = (int("start_line", 1), int("max_lines", 200)) else {
            return text_result("start_line and max_lines must be integers", true);
        };
        if start == 1 {
            self.meter.recovery(&handle);
        }
        match self.store.get(&handle, start.max(1) as usize, lines.max(0) as usize) {
            Some(text) => text_result(&text, false),
            None => text_result(&self.store.absent(&handle), true),
        }
    }

    fn call(&self, name: &str, args: Option<&Value>) -> Value {
        let mut args = args.and_then(Value::as_object).cloned().unwrap_or_default();
        if name == "pithio_more" {
            return self.more(&args);
        }
        if name == "pithio_describe" && self.docs != ToolDocs::Full {
            return self.describe(&args);
        }
        let Some(route) = self.routes.get(name) else { return text_result(&format!("unknown tool {name}"), true) };
        if self.docs != ToolDocs::Full {
            let required = route.tool.get("inputSchema").and_then(|s| s.get("required")).and_then(Value::as_array);
            let missing: Vec<&str> =
                required.into_iter().flatten().filter_map(Value::as_str).filter(|k| !args.contains_key(*k)).collect();
            if !missing.is_empty() {
                let res = text_result(&format!("missing required argument(s): {}", missing.join(", ")), true);
                return self.with_definition(name, res, "not sent to the connector");
            }
        }
        let focus = if self.focus_added.contains(name) { args.remove("focus") } else { args.get("focus").cloned() };
        let focus = focus.as_ref().and_then(Value::as_str);
        let tool_name = route.tool.get("name").and_then(Value::as_str).unwrap_or("");
        let res = match self.clients[&route.server].request(
            "tools/call",
            json!({"name": tool_name, "arguments": args}),
            None,
        ) {
            Ok(r) => r,
            Err(e) if self.docs != ToolDocs::Full => {
                return self.with_definition(
                    name,
                    text_result(&format!("upstream error: {e}"), true),
                    "the connector returned an error",
                );
            }
            Err(e) => return text_result(&format!("upstream error: {e}"), true),
        };
        let output_schema = route.tool.get("outputSchema").filter(|v| !v.is_null());
        let structured = res.get("structuredContent").cloned().unwrap_or(Value::Null);
        let is_error = res.get("isError").and_then(Value::as_bool).unwrap_or(false);
        if !is_error && output_schema.is_some() && res.get("structuredContent").is_none() {
            return text_result(
                &format!("upstream error: Tool {tool_name} has an output schema but did not return structured content"),
                true,
            );
        }
        let mut settings = self.base.clone();
        if let Some(spec) = self.servers.get(&route.server).and_then(Value::as_object) {
            if let Some(v) = spec.get("min_tokens").and_then(Value::as_u64) {
                settings.min_tokens = v as usize
            }
            if let Some(v) = spec.get("max_items").and_then(Value::as_u64) {
                settings.max_items = v as usize
            }
            if let Some(v) = spec.get("shape").and_then(Value::as_bool) {
                settings.shape = v
            }
        }
        let blocks = res.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut content = Vec::with_capacity(blocks.len());
        let mut changed = false;
        for block in blocks {
            let text = block.get("text").and_then(Value::as_str).filter(|_| block.get("type") == Some(&json!("text")));
            match text {
                Some(text) if !is_error && !crate::cli::paused_for("mcp") => {
                    let out =
                        pipeline::process(text, &self.store, &settings, focus).unwrap_or_else(|_| pipeline::Outcome {
                            text: text.to_string(),
                            tokens_in: 0,
                            tokens_out: 0,
                            method: "error".into(),
                        });
                    let handle = handle_of(&out.text);
                    if let Some(h) = &handle {
                        self.store.put_shown(h, &out.text);
                    }
                    self.meter.record(
                        &route.server,
                        tool_name,
                        out.tokens_in,
                        out.tokens_out,
                        &out.method,
                        handle.as_deref(),
                    );
                    changed |= out.text != text;
                    content.push(json!({"type": "text", "text": out.text}));
                }
                _ => content.push(block),
            }
        }
        let structured = match output_schema {
            None if changed => Value::Null,
            Some(schema)
                if changed
                    && mirrors_text(schema, res["content"].as_array().map_or(&[][..], Vec::as_slice), &structured) =>
            {
                json!({"content": content[0]["text"]})
            }
            _ => structured,
        };
        let mut out = Map::new();
        out.insert("content".into(), Value::Array(content));
        if !structured.is_null() {
            out.insert("structuredContent".into(), structured);
        }
        out.insert("isError".into(), json!(is_error));
        if is_error && self.docs != ToolDocs::Full {
            return self.with_definition(name, Value::Object(out), "the connector returned an error");
        }
        Value::Object(out)
    }

    fn shutdown(&self) {
        for up in self.clients.values() {
            up.kill();
        }
    }
}

fn handle_of(text: &str) -> Option<String> {
    let tail = text.strip_suffix("')]")?;
    let cut = tail.len().checked_sub(16).filter(|&i| tail.is_char_boundary(i))?;
    let (head, h) = tail.split_at(cut);
    (head.ends_with("pithio_more(handle='") && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then(|| h.to_string())
}

fn expand_user(p: &str) -> String {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| "~".into());
            format!("{home}{rest}")
        }
        _ => p.to_string(),
    }
}

pub fn default_config() -> PathBuf {
    crate::cli::home().join("config.json")
}

/// The `store_dir` a config names (for `stats --config`).
pub fn store_dir(config: &str) -> Result<PathBuf, String> {
    let text = std::fs::read_to_string(config).map_err(|e| format!("cannot read {config}: {e}"))?;
    let cfg: Value = serde_json::from_str(&text).map_err(|e| format!("{config} is not valid JSON: {e}"))?;
    Ok(store_root(cfg.get("store_dir")))
}

fn store_root(named: Option<&Value>) -> PathBuf {
    named.and_then(Value::as_str).map_or_else(crate::cli::home, |dir| PathBuf::from(expand_user(dir)))
}

fn respond(out: &Mutex<std::io::Stdout>, msg: &Value) {
    let mut o = out.lock().unwrap();
    let _ = writeln!(o, "{msg}");
    let _ = o.flush();
}

/// `pithio serve [--config FILE]`: run until the client closes stdin.
pub fn serve(config: &str) -> i32 {
    let raw = match std::fs::read_to_string(config) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("pithio: cannot read config {config}: {e}");
            return 1;
        }
    };
    let cfg = match serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
        Ok(Value::Object(m)) => m,
        Ok(_) => {
            eprintln!("pithio: config {config} is not a JSON object");
            return 1;
        }
        Err(e) => {
            eprintln!("pithio: config {config} is not valid JSON: {e}");
            return 1;
        }
    };
    let mut gw = match Gateway::new(&cfg, raw.trim_start_matches('\u{feff}')) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 1;
        }
    };
    gw.store.cleanup();
    gw.connect();
    let gw = Arc::new(gw);
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let stdin = std::io::stdin();
    for line in stdin.lock().split(b'\n') {
        let Ok(line) = line else { break };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let msg: Value = match serde_json::from_slice(&line) {
            Ok(m) => m,
            Err(e) => {
                respond(
                    &out,
                    &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}}),
                );
                continue;
            }
        };
        let Some(method) = msg.get("method").and_then(Value::as_str).map(String::from) else { continue };
        let Some(id) = msg.get("id").cloned() else { continue };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
        match method.as_str() {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = if PROTOCOL_VERSIONS.contains(&asked) {
                    asked
                } else {
                    PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1]
                };
                respond(
                    &out,
                    &ok(json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}},
                                          "serverInfo": {"name": "pithio", "version": env!("CARGO_PKG_VERSION")}})),
                );
            }
            "ping" => respond(&out, &ok(json!({}))),
            "tools/list" => respond(&out, &ok(gw.tools())),
            "tools/call" => {
                let (gw, out) = (gw.clone(), out.clone());
                std::thread::spawn(move || {
                    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        gw.call(name, params.get("arguments"))
                    }))
                    .unwrap_or_else(|_| text_result("pithio: internal error while processing this result", true));
                    respond(&out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
                });
            }
            _ => respond(
                &out,
                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
            ),
        }
    }
    gw.shutdown();
    0
}

/// `pithio init [--config FILE]`: write a starter config and print how to connect a client.
pub fn init(path: &std::path::Path) -> i32 {
    let path = &PathBuf::from(if cfg!(windows) {
        path.display().to_string().replace('/', "\\")
    } else {
        path.display().to_string()
    });
    if path.exists() {
        println!("config already exists: {} (left unchanged)", path.display());
    } else {
        let starter = json!({
            "settings": {"min_tokens": 300, "max_items": 30, "max_rows": 50, "preview_chars": 800},
            "servers": {"fetch": {"command": "uvx", "args": ["mcp-server-fetch"]}},
            "_help": "Add each connector you use under 'servers' exactly as you would in your AI client's MCP config \
        ({command, args, env} for local servers, {url} for remote ones), then remove them from the client: the client only \
        needs pithio. Their tools appear as '<name>__<tool>'."
        });
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(path, serde_json::to_string_pretty(&starter).unwrap()) {
            eprintln!("cannot write {}: {e}", path.display());
            return 1;
        }
        println!("wrote starter config: {}", path.display());
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "pithio".into());
    let cmd = [exe.clone(), "serve".into(), "--config".into(), path.display().to_string()];
    let line: Vec<String> = cmd.iter().map(|c| if c.contains(' ') { format!("\"{c}\"") } else { c.clone() }).collect();
    let mut entry = indexmap::IndexMap::new();
    entry.insert("command".to_string(), Val::Str(exe));
    entry.insert("args".to_string(), Val::List(cmd[1..].iter().map(|a| Val::Str(a.clone())).collect()));
    let mut servers = indexmap::IndexMap::new();
    servers.insert("pithio".to_string(), Val::Dict(entry));
    println!("\n1) Edit the config: list the MCP servers (connectors) you use under \"servers\".");
    println!("\n2) Connect your AI client to pithio (and remove those servers from the client):");
    println!("\n   Claude Code:\n     claude mcp add pithio -- {}", line.join(" "));
    println!("\n   Claude Desktop (claude_desktop_config.json) / Cursor (.cursor/mcp.json) / Windsurf:");
    println!("     \"mcpServers\": {}", json::dumps(&Val::Dict(servers), false));
    println!("\n3) Use your AI as usual. See what was saved:  pithio stats");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_takes_first_sentence() {
        assert_eq!(summary("Shows the working tree status"), "Shows the working tree status");
        assert_eq!(summary("Read a file. Use start and end for ranges."), "Read a file.");
        assert_eq!(summary("Version 1.2 is read.\nMore"), "Version 1.2 is read.");
        assert_eq!(summary("  first line\nsecond line"), "first line");
        let long = "word ".repeat(60);
        let s = summary(&long);
        assert!(s.chars().count() <= SUMMARY_MAX + 2 && s.ends_with(" …"), "{s}");
    }

    #[test]
    fn bare_schema_keeps_structure_and_property_names() {
        let s = json!({"type": "object", "title": "Args", "description": "d",
            "properties": {"description": {"type": "string", "description": "the text"},
                           "mode": {"enum": ["a", "b"], "default": "a", "title": "Mode"},
                           "items": {"type": "array", "items": {"type": "string", "description": "x"}},
                           "u": {"anyOf": [{"type": "string", "description": "s"}, {"type": "null"}]}},
            "required": ["description"], "additionalProperties": false});
        assert_eq!(
            bare_schema(&s),
            json!({"type": "object",
            "properties": {"description": {"type": "string"}, "mode": {"enum": ["a", "b"], "default": "a"},
                           "items": {"type": "array", "items": {"type": "string"}},
                           "u": {"anyOf": [{"type": "string"}, {"type": "null"}]}},
            "required": ["description"], "additionalProperties": false})
        );
    }

    #[test]
    fn long_tool_names_stay_apart_and_short_ones_unchanged() {
        assert_eq!(exposed_name("gh", "list_issues"), "gh__list_issues");
        let exact = "x".repeat(NAME_MAX - 4);
        assert_eq!(exposed_name("gh", &exact), format!("gh__{exact}"));
        let long = "a_very_long_tool_name_".repeat(4);
        let (create, delete) =
            (exposed_name("gh", &format!("{long}create")), exposed_name("gh", &format!("{long}delete")));
        assert_ne!(create, delete);
        assert!(create.len() == NAME_MAX && delete.len() == NAME_MAX, "{create} {delete}");
        assert_eq!(create, exposed_name("gh", &format!("{long}create")));
        assert_eq!(exposed_name("a__b", "c"), exposed_name("a", "b__c"));
        assert_ne!(marked_name("a__b", "c"), marked_name("a", "b__c"));
    }

    #[test]
    fn the_gateway_logs_where_the_dashboard_reads_unless_the_config_names_a_folder() {
        assert_eq!(store_root(None), crate::cli::home());
        assert_eq!(store_root(Some(&json!("/data/pithio"))), PathBuf::from("/data/pithio"));
    }

    #[test]
    fn a_recovery_call_with_two_questions_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = json!({"store_dir": dir.path()});
        let gateway = Gateway::new(cfg.as_object().unwrap(), &cfg.to_string()).unwrap();
        for extra in ["query", "record", "item", "path", "sql"] {
            let args = json!({"handle": "0123456789abcdef", "about": "x", extra: "1"});
            let reply = gateway.more(args.as_object().unwrap());
            assert!(reply.to_string().contains("cannot be combined"), "{extra}: {reply}");
        }
    }

    #[test]
    fn tool_docs_parse() {
        assert_eq!(ToolDocs::parse(None).unwrap(), ToolDocs::Full);
        assert_eq!(ToolDocs::parse(Some(&json!("compact"))).unwrap(), ToolDocs::Compact);
        assert_eq!(ToolDocs::parse(Some(&json!("lazy"))).unwrap(), ToolDocs::Lazy);
        assert!(ToolDocs::parse(Some(&json!("short"))).is_err());
    }
}
