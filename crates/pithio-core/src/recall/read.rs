//! Session files as entries. Three line formats are read, each told by its own fields: Claude Code's, Codex's and
//! Cursor's. A line that cannot be read (the last one may be half written) is passed over.

use super::{Conversation, Entry, Who};
use crate::formats::text::strip;
use regex::bytes;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

const LABEL_CHARS: usize = 120;
const SAID: &[&str] = &["description", "command", "cmd", "prompt"];
const MEANT: &[&str] =
    &["file_path", "filePath", "path", "notebook_path", "pattern", "url", "query", "glob", "include", "subagent_type"];
const ABOUT_CHARS: usize = 1000;
const SHORT_COMMAND: usize = 80;
const ANSWERED_CHARS: usize = 500;

#[derive(Default)]
pub(super) struct Builder {
    pub(super) out: Conversation,
    seen: HashSet<String>,
    calls: HashMap<String, (String, String, bool)>,
    parents: Vec<(String, String, usize)>,
    prompts: HashMap<String, Vec<String>>,
}

pub(super) fn minute(v: &Value) -> String {
    match v {
        Value::String(s) if s.len() >= 16 && s.is_ascii() => s[..16].replace('T', " "),
        Value::Number(n) => n.as_i64().map(date).unwrap_or_default(),
        _ => String::new(),
    }
}

fn date(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let (days, minute) = (minutes.div_euclid(1440), minutes.rem_euclid(1440));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", minute / 60, minute % 60)
}

fn one_line(s: &str) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LABEL_CHARS {
        return line;
    }
    line.chars().take(LABEL_CHARS).chain(['…']).collect()
}

fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

fn without_cd(command: &str) -> &str {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r#"^\s*cd\s+("[^"]*"|'[^']*'|[^\s;&|]+)\s*(?:&&|;|\n)\s*"#).unwrap());
    let rest = &command[r.find(command).map_or(0, |m| m.end())..];
    if rest.trim().is_empty() {
        command
    } else {
        rest
    }
}

struct Input {
    label: String,
    about: String,
    text: String,
}

fn input_of(input: &Value) -> Input {
    let Value::Object(o) = input else {
        let text = if input.is_null() { String::new() } else { shown(input) };
        return Input { label: one_line(&text), about: text.chars().take(ABOUT_CHARS).collect(), text };
    };
    let values = |keys: &[&str]| -> Vec<String> {
        let given = keys.iter().filter_map(|k| o.get(*k)).filter(|v| !v.is_null());
        given.map(|v| without_cd(&shown(v)).trim().to_string()).filter(|v| !v.is_empty()).collect()
    };
    let (said, meant) = (values(SAID), values(MEANT));
    let command = values(&["command", "cmd"]).into_iter().find(|c| c.len() <= SHORT_COMMAND && !c.contains('\n'));
    let told = command.as_ref().or(said.first());
    let label = one_line(&told.into_iter().chain(&meant).cloned().collect::<Vec<_>>().join(" "));
    let about = said.iter().chain(&meant).flat_map(|v| v.chars().take(ABOUT_CHARS).chain([' '])).collect();
    let text = match o.iter().next() {
        Some((_, Value::String(only))) if o.len() == 1 => only.clone(),
        _ => o.iter().map(|(k, v)| format!("{k}: {}", shown(v))).collect::<Vec<_>>().join("\n"),
    };
    Input { label, about, text }
}

pub(super) fn content_text(c: &Value) -> String {
    let block = |b: &Value| match b {
        Value::String(s) => Some(s.clone()),
        _ => match b["type"].as_str() {
            Some("text" | "input_text" | "output_text") => b["text"].as_str().map(String::from),
            Some("image" | "input_image") => Some("[image]".into()),
            _ => None,
        },
    };
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(block).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn own_words(s: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(concat!(
            r"(?s)<system-reminder>.*?</system-reminder>|<timestamp>[^<]*</timestamp>|</?user_query>",
            r"|<environment_context>.*?</environment_context>|<user_instructions>.*?</user_instructions>",
        ))
        .unwrap()
    });
    let s = r.replace_all(s, "");
    if s.trim_start().starts_with("# AGENTS.md instructions") {
        return String::new();
    }
    strip(&s).to_string()
}

fn is_look_up(call: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r#"(?i)(^|[\s;&|("'/\\])pithio(\.exe)?["']?\s+recall\b"#).unwrap());
    r.is_match(call)
}

impl Builder {
    pub(super) fn add(&mut self, time: &str, who: Who, label: &str, text: String) -> Option<usize> {
        if strip(&text).is_empty() {
            return None;
        }
        let number = self.out.entries.len() + 1;
        let text = if text.contains('\r') { text.replace("\r\n", "\n") } else { text };
        let label = label.to_string();
        let about = if who == Who::User { self.answered() } else { String::new() };
        self.out.entries.push(Entry { number, time: time.into(), who, label, about, text, undone: false, copy: false });
        Some(number)
    }

    fn answered(&self) -> String {
        let before = self.out.entries.iter().rev().find(|e| matches!(e.who, Who::Agent | Who::User));
        let Some(e) = before.filter(|e| e.who == Who::Agent) else { return String::new() };
        let last = strip(&e.text).rsplit("\n\n").next().unwrap_or("");
        let skip = last.chars().count().saturating_sub(ANSWERED_CHARS);
        last.chars().skip(skip).collect()
    }

    pub(super) fn call(&mut self, time: &str, id: &str, tool: &str, input: &Value) {
        let Input { label, about, text } = input_of(input);
        let label = if label.is_empty() { tool.to_string() } else { format!("{tool}: {label}") };
        let copy = is_look_up(&text);
        self.calls.insert(id.to_string(), (label.clone(), about, copy));
        if let Some(n) = self.add(time, Who::Call, &label, text) {
            self.out.entries[n - 1].copy = copy;
        }
    }

    pub(super) fn result(&mut self, time: &str, id: &str, text: String) {
        let (label, about, copy) =
            self.calls.get(id).cloned().unwrap_or_else(|| ("a tool".into(), String::new(), false));
        if let Some(n) = self.add(time, Who::Result, &label, text) {
            self.out.entries[n - 1].about = about;
            self.out.entries[n - 1].copy = copy;
        }
    }

    pub(super) fn summary(&mut self) {
        self.out.summarised = self.out.entries.len();
    }

    fn first(&mut self, id: &str) -> bool {
        id.is_empty() || self.seen.insert(id.to_string())
    }

    fn claude(&mut self, r: &Value) {
        let uuid = r["uuid"].as_str().unwrap_or("");
        if !self.first(uuid) {
            return;
        }
        let time = minute(&r["timestamp"]);
        let kind = r["type"].as_str().unwrap_or("");
        let before = self.out.entries.len();
        let content = &r["message"]["content"];
        let mut prompt = false;
        match kind {
            "system" if r["subtype"] == "compact_boundary" => self.summary(),
            "user" if r["isCompactSummary"] == true => {
                if self.add(&time, Who::Summary, "", content_text(content)).is_some() {
                    self.out.summarised = self.out.summarised.max(before);
                }
            }
            "attachment" if r["attachment"]["type"] == "queued_command" => {
                let a = &r["attachment"];
                let human = a["isMeta"] != true
                    && a["commandMode"] != "task-notification"
                    && a["origin"]["kind"].as_str().is_none_or(|k| k == "human");
                let who = if human { Who::User } else { Who::Notice };
                self.add(&time, who, "", own_words(&content_text(&a["prompt"])));
            }
            "user" => {
                if let Value::Array(blocks) = content {
                    for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                        self.result(&time, b["tool_use_id"].as_str().unwrap_or(""), content_text(&b["content"]));
                    }
                }
                let said = own_words(&content_text(content));
                if r["isMeta"] != true && !said.is_empty() {
                    let notice = said.starts_with("<task-notification>") || said.starts_with("<agent-message");
                    prompt = !notice;
                    self.add(&time, if notice { Who::Notice } else { Who::User }, "", said);
                }
            }
            "assistant" => self.assistant(&time, content),
            _ => {}
        }
        let parent = r["parentUuid"].as_str().or(r["logicalParentUuid"].as_str()).unwrap_or("");
        if prompt && !parent.is_empty() {
            self.prompts.entry(parent.to_string()).or_default().push(uuid.to_string());
        }
        self.parents.push((uuid.to_string(), parent.to_string(), before));
    }

    fn assistant(&mut self, time: &str, content: &Value) {
        let Value::Array(blocks) = content else {
            self.add(time, Who::Agent, "", content_text(content));
            return;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => {
                    self.add(time, Who::Agent, "", b["text"].as_str().unwrap_or("").to_string());
                }
                Some("tool_use") => {
                    self.call(time, b["id"].as_str().unwrap_or(""), b["name"].as_str().unwrap_or("tool"), &b["input"])
                }
                _ => {}
            }
        }
    }

    fn codex(&mut self, r: &Value) {
        let p = &r["payload"];
        let time = minute(&r["timestamp"]);
        let text = |k: &str| p[k].as_str().unwrap_or("");
        if r["type"] == "compacted" {
            return self.summary();
        }
        if r["type"] == "session_meta" {
            if self.out.id.is_empty() {
                self.out.id = text("id").to_string();
                let from = text("forked_from_id");
                self.out.continues = (!from.is_empty()).then(|| from.to_string());
            }
            return;
        }
        if r["type"] != "response_item" || !self.first(text("id")) {
            return;
        }
        match text("type") {
            "message" if text("role") == "user" => {
                self.add(&time, Who::User, "", own_words(&content_text(&p["content"])));
            }
            "message" if text("role") == "assistant" => {
                self.add(&time, Who::Agent, "", content_text(&p["content"]));
            }
            "agent_message" => {
                self.add(&time, Who::Notice, "", content_text(&p["content"]));
            }
            "function_call" => {
                let input = serde_json::from_str(text("arguments")).unwrap_or_else(|_| p["arguments"].clone());
                self.call(&time, text("call_id"), text("name"), &input);
            }
            "custom_tool_call" => self.call(&time, text("call_id"), text("name"), &p["input"]),
            "local_shell_call" => {
                let words = p["action"]["command"].as_array();
                let line = words.map(|a| a.iter().map(shown).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                self.call(&time, text("call_id"), "shell", &Value::String(line));
            }
            "web_search_call" => self.call(&time, "", "web search", &p["action"]),
            "function_call_output" | "custom_tool_call_output" => {
                let mut said = content_text(&p["output"]);
                if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(&said) {
                    if let Some(inner) = o.get("output").and_then(Value::as_str).filter(|_| o.contains_key("metadata"))
                    {
                        said = inner.to_string();
                    }
                }
                self.result(&time, text("call_id"), said);
            }
            _ => {}
        }
    }

    fn line(&mut self, r: &Value) {
        if r["payload"].is_object() {
            return self.codex(r);
        }
        match (r["type"].as_str(), r["role"].as_str()) {
            (Some("derived-from"), _) => {
                let own = r["sessionId"].as_str();
                let from = r["sessions"].as_array().into_iter().flatten().filter_map(|s| s["id"].as_str());
                self.out.continues = from.filter(|id| Some(*id) != own).last().map(String::from);
            }
            (Some(_), None) => self.claude(r),
            (None, Some("user")) => {
                self.add("", Who::User, "", own_words(&content_text(&r["message"]["content"])));
            }
            (None, Some("assistant")) => self.assistant("", &r["message"]["content"]),
            _ => {}
        }
    }

    pub(super) fn done(mut self) -> Conversation {
        let roots: HashSet<&String> =
            self.prompts.values().flat_map(|p| p.iter().take(p.len().saturating_sub(1))).collect();
        if !roots.is_empty() {
            let mut left: HashSet<&String> = HashSet::new();
            let ends = self.parents.iter().skip(1).map(|p| p.2).chain([self.out.entries.len()]);
            for ((uuid, parent, from), to) in self.parents.iter().zip(ends) {
                if roots.contains(uuid) || left.contains(parent) {
                    left.insert(uuid);
                    self.out.entries[*from..to].iter_mut().for_each(|e| e.undone = true);
                }
            }
        }
        self.out
    }
}

/// Reads the saved conversation at `path`; a database (OpenCode's) needs the session's `id`.
pub fn conversation(path: &Path, agent: &str, id: &str) -> Result<Conversation, String> {
    let mut b = Builder::default();
    b.out.agent = agent.to_string();
    if agent == "opencode" {
        b.out.id = id.to_string();
        super::opencode::read(path, id, &mut b)?;
        return Ok(b.done());
    }
    static KINDS: OnceLock<bytes::Regex> = OnceLock::new();
    let kinds = KINDS.get_or_init(|| {
        bytes::Regex::new(
            r#""(?:user|assistant|compact_boundary|queued_command|derived-from|response_item|compacted|session_meta)""#,
        )
        .unwrap()
    });
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut file = BufReader::with_capacity(1 << 20, file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match file.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) if !kinds.is_match(&buf) => continue,
            Ok(_) => {}
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
        if let Ok(r) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&buf)) {
            b.line(&r);
        }
    }
    b.out.id = id.to_string();
    Ok(b.done())
}
