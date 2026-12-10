//! One record per model call, shared by the proxy and the libraries: the provider's usage, normalised to one shape,
//! and what the request was made of (token counts by part, never any text). `pithio diagnose --source api` and the
//! dashboard's Bill tab read these records. Anthropic Messages and OpenAI Chat Completions / Responses usage are
//! understood; the make-up of the request is read for Anthropic Messages and OpenAI Chat Completions.

use crate::formats::tokens::ntok;
use crate::store::Store;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Where the call records go: `~/.pithio/calls.jsonl`.
pub fn log_path() -> PathBuf {
    Store::home().join("calls.jsonl")
}

/// Which bucket a tool's outputs go in (Claude Code's tool names, and common names used elsewhere).
pub fn tool_group(name: &str) -> &'static str {
    match name {
        "Read" | "NotebookRead" | "read_file" | "view" => "file reads",
        "Bash" | "PowerShell" | "BashOutput" | "shell" | "exec" | "run_command" | "terminal" => "shell commands",
        "Grep" | "Glob" | "LS" | "grep" | "glob" | "search" | "list_files" => "search",
        "WebFetch" | "WebSearch" | "web_fetch" | "web_search" | "fetch" => "web",
        "Task" | "Agent" => "subagent results",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit" | "write_file" => "edit confirmations",
        n if n.starts_with("mcp__") => "MCP connectors",
        _ => "other tools",
    }
}

pub const GROUPS: [&str; 8] = [
    "file reads",
    "shell commands",
    "search",
    "web",
    "subagent results",
    "edit confirmations",
    "MCP connectors",
    "other tools",
];

fn hash<T: Hash + ?Sized>(x: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

fn tokens(text: &str) -> u64 {
    static CACHE: OnceLock<Mutex<HashMap<u64, u64>>> = OnceLock::new();
    let key = hash(text);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(n) = cache.lock().unwrap().get(&key) {
        return *n;
    }
    let n = ntok(text) as u64;
    let mut c = cache.lock().unwrap();
    if c.len() > 200_000 {
        c.clear();
    }
    c.insert(key, n);
    n
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            a.iter().filter_map(|x| x.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// What a request is made of, in prompt order.
#[derive(Debug, Default, PartialEq)]
pub struct Composition {
    /// (part, tokens), neighbouring equal parts merged. Parts: `fixed` (tools, system), `user`, `own` (the
    /// model's earlier turns), `tool:<group>`.
    pub parts: Vec<(String, u64)>,
    /// Tokens of tool results identical to an earlier one in the same request.
    pub dup: u64,
    /// Tokens of tool results of 500+ tokens followed by 10+ model turns.
    pub old: u64,
    /// The conversation: a hash of its first message.
    pub conv: String,
}

struct Builder {
    c: Composition,
    seen: HashSet<u64>,
}

impl Builder {
    fn push(&mut self, name: &str, n: u64) {
        if n == 0 {
            return;
        }
        match self.c.parts.last_mut() {
            Some((last, m)) if last == name => *m += n,
            _ => self.c.parts.push((name.to_string(), n)),
        }
    }
    fn tool_result(&mut self, tool: &str, text: &str, turns_after: usize) {
        let n = tokens(text);
        if text.len() > 200 && !self.seen.insert(hash(text)) {
            self.c.dup += n
        }
        if n >= 500 && turns_after >= 10 {
            self.c.old += n
        }
        self.push(&format!("tool:{}", tool_group(tool)), n);
    }
}

fn responses(body: &Value, b: &mut Builder) {
    if let Some(t) = body.get("tools").filter(|t| !t.is_null()) {
        b.push("fixed", tokens(&t.to_string()))
    }
    if let Some(i) = body.get("instructions").and_then(Value::as_str) {
        b.push("fixed", tokens(i))
    }
    let items = match body.get("input") {
        Some(Value::String(s)) => {
            b.push("user", tokens(s));
            b.c.conv = format!("{:016x}", hash(s));
            return;
        }
        Some(Value::Array(a)) => a.clone(),
        _ => return,
    };
    let is_turn = |x: &Value| {
        x.get("type").and_then(Value::as_str) == Some("function_call")
            || x.get("role").and_then(Value::as_str) == Some("assistant")
    };
    let mut after = vec![0usize; items.len()];
    let mut n = 0;
    for (i, x) in items.iter().enumerate().rev() {
        after[i] = n;
        if is_turn(x) {
            n += 1
        }
    }
    let mut names: HashMap<String, String> = HashMap::new();
    for (i, x) in items.iter().enumerate() {
        match x.get("type").and_then(Value::as_str) {
            Some("function_call") => {
                let name = x.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(id) = x.get("call_id").and_then(Value::as_str) {
                    names.insert(id.to_string(), name.to_string());
                }
                b.push("own", tokens(&format!("{name} {}", x.get("arguments").and_then(Value::as_str).unwrap_or(""))));
            }
            Some("function_call_output") => {
                let name =
                    x.get("call_id").and_then(Value::as_str).and_then(|id| names.get(id)).cloned().unwrap_or_default();
                b.tool_result(&name, &text_of(x.get("output")), after[i]);
            }
            _ => {
                let part = match x.get("role").and_then(Value::as_str) {
                    Some("assistant") => "own",
                    Some("system") | Some("developer") => "fixed",
                    _ => "user",
                };
                b.push(part, tokens(&text_of(x.get("content"))));
            }
        }
    }
    b.c.conv = items.first().map(|m| format!("{:016x}", hash(&m.to_string()))).unwrap_or_default();
}

/// Read a request body: Anthropic Messages, OpenAI Chat Completions or OpenAI Responses.
pub fn composition(body: &Value) -> Composition {
    let mut b = Builder { c: Composition::default(), seen: HashSet::new() };
    if body.get("messages").is_none() && body.get("input").is_some() {
        responses(body, &mut b);
        return b.c;
    }
    if let Some(t) = body.get("tools").filter(|t| !t.is_null()) {
        b.push("fixed", tokens(&t.to_string()))
    }
    match body.get("system") {
        Some(Value::String(s)) => b.push("fixed", tokens(s)),
        Some(Value::Array(a)) => {
            for x in a {
                b.push("fixed", tokens(&text_of(Some(&json!([x])))))
            }
        }
        _ => {}
    }
    let messages = body.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut after = vec![0usize; messages.len()];
    let mut n = 0;
    for (i, m) in messages.iter().enumerate().rev() {
        after[i] = n;
        if m.get("role").and_then(Value::as_str) == Some("assistant") {
            n += 1
        }
    }
    let mut names: HashMap<String, String> = HashMap::new();
    for (i, m) in messages.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        for c in m.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
            let f = c.get("function").cloned().unwrap_or(Value::Null);
            if let (Some(id), Some(name)) = (c.get("id").and_then(Value::as_str), f.get("name").and_then(Value::as_str))
            {
                names.insert(id.to_string(), name.to_string());
            }
            b.push(
                "own",
                tokens(&format!(
                    "{} {}",
                    f.get("name").and_then(Value::as_str).unwrap_or(""),
                    f.get("arguments").and_then(Value::as_str).unwrap_or("")
                )),
            );
        }
        match role {
            "system" | "developer" => {
                b.push("fixed", tokens(&text_of(m.get("content"))));
                continue;
            }
            "tool" => {
                let name = m
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .and_then(|id| names.get(id))
                    .cloned()
                    .unwrap_or_default();
                b.tool_result(&name, &text_of(m.get("content")), after[i]);
                continue;
            }
            _ => {}
        }
        let blocks: Vec<Value> = match m.get("content") {
            Some(Value::String(s)) => vec![json!({"type": "text", "text": s})],
            Some(Value::Array(a)) => a.clone(),
            _ => vec![],
        };
        for x in &blocks {
            match x.get("type").and_then(Value::as_str).unwrap_or("") {
                "tool_use" => {
                    let name = x.get("name").and_then(Value::as_str).unwrap_or("");
                    if let Some(id) = x.get("id").and_then(Value::as_str) {
                        names.insert(id.to_string(), name.to_string());
                    }
                    b.push(
                        "own",
                        tokens(&format!("{name} {}", x.get("input").map(|v| v.to_string()).unwrap_or_default())),
                    );
                }
                "tool_result" => {
                    let name = x
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .and_then(|id| names.get(id))
                        .cloned()
                        .unwrap_or_default();
                    b.tool_result(&name, &text_of(x.get("content")), after[i]);
                }
                kind => {
                    let t = match kind {
                        "thinking" => x.get("thinking"),
                        _ => x.get("text"),
                    };
                    let n = tokens(t.and_then(Value::as_str).unwrap_or(""));
                    b.push(if role == "assistant" { "own" } else { "user" }, n);
                }
            }
        }
    }
    b.c.conv = messages.first().map(|m| format!("{:016x}", hash(&m.to_string()))).unwrap_or_default();
    b.c
}

/// The provider's usage in one shape: fresh input, cache writes (5 minutes, 1 hour), cache reads, output.
pub fn usage(u: &Value) -> Value {
    let f = |p: &str| u.pointer(p).and_then(Value::as_f64);
    if let Some(prompt) = f("/prompt_tokens") {
        let cached = f("/prompt_tokens_details/cached_tokens").unwrap_or(0.0);
        return json!({"input": prompt - cached, "w5": 0.0, "w1": 0.0, "read": cached, "output": f("/completion_tokens").unwrap_or(0.0)});
    }
    if let Some(cached) = f("/input_tokens_details/cached_tokens") {
        let input = f("/input_tokens").unwrap_or(0.0);
        return json!({"input": input - cached, "w5": 0.0, "w1": 0.0, "read": cached, "output": f("/output_tokens").unwrap_or(0.0)});
    }
    let all = f("/cache_creation_input_tokens").unwrap_or(0.0);
    let w1 = f("/cache_creation/ephemeral_1h_input_tokens").unwrap_or(0.0);
    let w5 = f("/cache_creation/ephemeral_5m_input_tokens").unwrap_or((all - w1).max(0.0));
    json!({"input": f("/input_tokens").unwrap_or(0.0), "w5": w5, "w1": w1, "read": f("/cache_read_input_tokens").unwrap_or(0.0),
           "output": f("/output_tokens").unwrap_or(0.0)})
}

/// Details of one call besides the request and the provider's reply.
pub struct CallInfo<'a> {
    pub client: &'a str,
    pub status: u16,
    pub ms: u64,
    pub stream: bool,
    pub betas: &'a str,
}

/// The record for one call. `reply` holds at least the provider's `usage`, and its `id` and `model` when known.
pub fn record(request: &Value, reply: &Value, info: &CallInfo) -> Value {
    let c = composition(request);
    let model = reply
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .or_else(|| request.get("model").and_then(Value::as_str))
        .unwrap_or("");
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    json!({
        "ts": now, "ms": info.ms, "status": info.status, "stream": info.stream, "model": model,
        "id": reply.get("id").and_then(Value::as_str).unwrap_or(""), "conv": c.conv, "client": info.client,
        "usage": usage(reply.get("usage").unwrap_or(&Value::Null)),
        "parts": c.parts, "dup": c.dup, "old": c.old,
        "context_management": request.get("context_management").is_some(), "betas": info.betas,
    })
}

/// Append one record to `path` (one line; safe from several threads of one process).
pub fn append(path: &Path, rec: &Value) -> std::io::Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{rec}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_formats_are_read_without_keeping_text() {
        let big = "row of output ".repeat(100);
        let anthropic = json!({"system": "be careful", "tools": [{"name": "Bash"}], "messages": [
            {"role": "user", "content": "please fix"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "a", "name": "Bash", "input": {"command": "ls"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "content": big.clone()}]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "b", "name": "Bash", "input": {"command": "ls"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "b", "content": [{"type": "text", "text": big.clone()}]}]}]});
        let openai = json!({"tools": [{"type": "function", "function": {"name": "search"}}], "messages": [
            {"role": "system", "content": "be careful"}, {"role": "user", "content": "please fix"},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "a", "type": "function", "function": {"name": "search", "arguments": "{\"q\":\"x\"}"}}]},
            {"role": "tool", "tool_call_id": "a", "content": big.clone()},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "b", "type": "function", "function": {"name": "search", "arguments": "{\"q\":\"x\"}"}}]},
            {"role": "tool", "tool_call_id": "b", "content": big}]});
        let a = composition(&anthropic);
        let names: Vec<&str> = a.parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["fixed", "user", "own", "tool:shell commands", "own", "tool:shell commands"]);
        assert!(a.dup > 0);
        let o = composition(&openai);
        let names: Vec<&str> = o.parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["fixed", "user", "own", "tool:search", "own", "tool:search"]);
        assert_eq!(o.dup, a.dup);
        let rec = record(
            &openai,
            &json!({"id": "c1", "model": "gpt-x", "usage": {"prompt_tokens": 1000, "completion_tokens": 50,
                         "prompt_tokens_details": {"cached_tokens": 800}}}),
            &CallInfo { client: "t", status: 200, ms: 1, stream: false, betas: "" },
        );
        assert_eq!(rec["usage"], json!({"input": 200.0, "w5": 0.0, "w1": 0.0, "read": 800.0, "output": 50.0}));
        assert!(!rec.to_string().contains("please fix") && !rec.to_string().contains("row of output"));
        let resp = json!({"instructions": "be careful", "tools": [{"type": "function", "name": "search"}], "input": [
            {"role": "user", "content": "please fix"},
            {"type": "function_call", "call_id": "a", "name": "search", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "a", "output": "row of output ".repeat(100)},
            {"type": "function_call", "call_id": "b", "name": "search", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "b", "output": "row of output ".repeat(100)}]});
        let r3 = composition(&resp);
        let names: Vec<&str> = r3.parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["fixed", "user", "own", "tool:search", "own", "tool:search"]);
        assert_eq!(r3.dup, a.dup);
        let r =
            usage(&json!({"input_tokens": 900, "output_tokens": 20, "input_tokens_details": {"cached_tokens": 300}}));
        assert_eq!(r["input"], 600.0);
        assert_eq!(r["read"], 300.0);
    }
}
