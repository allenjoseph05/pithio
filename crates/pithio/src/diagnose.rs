//! `pithio diagnose`: where an agent's tokens and money go, and the waste in it, from Claude Code's session files.
//!
//! The bill is exact: every model call's usage as the provider reported it (fresh input, cache writes for 5 minutes
//! and 1 hour, cache reads, output), priced at the model's list price. The split by part (fixed prompt, tool outputs
//! by tool, the agent's own messages, what the user typed) is an estimate: each call's context is rebuilt from the
//! session file in order and billed in the provider's order (cache reads first, then cache writes, then fresh input).
//! Findings are estimates of what a fix would save, at the same prices; they overlap, so they do not add up.
//! Nothing from the sessions is printed or stored: only counts and costs.

use pithio_core::api::{self, Mode, Options};
use pithio_core::formats::tokens::ntok;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};

macro_rules! outln {
    ($($arg:tt)*) => {{ let _ = writeln!(std::io::stdout(), $($arg)*); }};
}

const USAGE: &str =
    "usage: pithio diagnose [--days N (default 30; 0 = all)] [--project DIR] [--source sessions|api] [--agent claude-code|codex] [--json] [--html FILE [--hide-projects]]
       pithio diagnose --from FILE [--days N] [--json]   (a gateway or tracing log: LiteLLM, or JSON Lines of {\"request\", \"response\"}; read locally)";
const OLD_AFTER: usize = 10;
const LARGE: f64 = 500.0;

#[derive(Clone, Copy)]
struct Price {
    input: f64,
    output: f64,
    read: f64,
    w5: f64,
    w1: f64,
}

pub(crate) fn fresh_input_price(model: &str) -> Option<f64> {
    let (price, known) = price(model, 0.0);
    known.then_some(price.input)
}

pub(crate) fn usage_price(model: &str, [input, w5, w1, read, output]: [f64; 5]) -> (f64, bool) {
    let (price, known) = price(model, input + w5 + w1 + read);
    let cin = (input * price.input + w5 * price.w5 + w1 * price.w1 + read * price.read) / 1e6;
    (cin + output * price.output / 1e6, known)
}

fn price(model: &str, prompt_tokens: f64) -> (Price, bool) {
    let p = |input: f64, output: f64, read: f64| Price { input, output, read, w5: input * 1.25, w1: input * 2.0 };
    let model = model.rsplit('/').next().unwrap_or(model);
    let model =
        ["global.", "us.", "eu.", "apac.", "jp.", "au."].iter().find_map(|r| model.strip_prefix(r)).unwrap_or(model);
    let model = model.strip_prefix("anthropic.").unwrap_or(model);
    match model {
        m if m.starts_with("claude-opus-5-5") => (p(4.0, 20.0, 0.20), true),
        m if m.starts_with("claude-sonnet-5-5") => (p(2.0, 10.0, 0.10), true),
        m if m.starts_with("claude-fable-5-2") || m.starts_with("claude-mythos-5-2") => {
            (Price { input: 8.0, output: 40.0, read: 0.20, w5: 10.0, w1: 16.0 }, true)
        }
        m if m.starts_with("gpt-") && openai_price(m).is_some() => {
            let (input, output, read) = openai_price(m).unwrap_or_default();
            if prompt_tokens > 272_000.0 {
                (
                    Price {
                        input: input * 2.0,
                        output: output * 1.5,
                        read: read * 2.0,
                        w5: input * 2.0,
                        w1: input * 2.0,
                    },
                    true,
                )
            } else {
                (Price { input, output, read, w5: input, w1: input }, true)
            }
        }
        m if m.starts_with("claude-haiku-5-5") => {
            if prompt_tokens > 100_000.0 {
                (p(0.50, 2.50, 0.05), true)
            } else {
                (p(0.10, 0.50, 0.01), true)
            }
        }
        _ => (Price { input: 0.0, output: 0.0, read: 0.0, w5: 0.0, w1: 0.0 }, false),
    }
}

fn openai_price(model: &str) -> Option<(f64, f64, f64)> {
    const LIST: [(&str, f64, f64, f64); 9] = [
        ("gpt-6.2-astra", 8.0, 40.0, 0.40),
        ("gpt-6.2-sol", 2.0, 10.0, 0.10),
        ("gpt-6-astra", 10.0, 50.0, 1.00),
        ("gpt-6-luna", 0.10, 0.50, 0.01),
        ("gpt-5.6-sol", 5.0, 30.0, 0.50),
        ("gpt-5.6-luna", 0.20, 1.20, 0.02),
        ("gpt-5.5", 5.0, 30.0, 0.50),
        ("gpt-5.4-mini", 0.75, 4.50, 0.075),
        ("gpt-5.4", 2.50, 15.0, 0.25),
    ];
    LIST.iter()
        .find(|(name, ..)| model == *name || model.strip_prefix(name).is_some_and(|rest| rest.starts_with('-')))
        .map(|(_, i, o, r)| (*i, *o, *r))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    User,
    Own,
    Tool(usize),
}

struct Item {
    part: Part,
    tokens: f64,
    arrived: usize,
    key: Option<u64>,
    repeat: bool,
    saving: f64,
    cost: f64,
    cost_old: f64,
    cost_safe: f64,
    safe: bool,
}

impl Item {
    fn new(part: Part, tokens: f64, arrived: usize) -> Item {
        Item {
            part,
            tokens,
            arrived,
            key: None,
            repeat: false,
            saving: 0.0,
            cost: 0.0,
            cost_old: 0.0,
            cost_safe: 0.0,
            safe: false,
        }
    }
}

fn pithio_saving(body: &str) -> f64 {
    if body.contains("[pithio:") {
        return 0.0;
    }
    let r = api::compress(body, &Options { mode: Mode::Auto, store: false, ..Options::default() });
    if r.tokens_in > 0 {
        1.0 - r.tokens_out as f64 / r.tokens_in as f64
    } else {
        0.0
    }
}

struct Call {
    model: String,
    ts: Option<f64>,
    input: f64,
    w5: f64,
    w1: f64,
    read: f64,
    output: f64,
    start: usize,
    end: usize,
    after_compact: bool,
    billed: bool,
    in_window: bool,
    tool_keys: Vec<u64>,
}

#[derive(Default)]
struct Totals {
    calls: usize,
    sessions: usize,
    subagent_cost: f64,
    cost_input: f64,
    cost_output: f64,
    cost_fixed: f64,
    cost_unlogged: f64,
    by_part: HashMap<Part, f64>,
    rebuild: HashMap<&'static str, (usize, f64)>,
    repeats: (usize, f64),
    old: (usize, f64, f64),
    shorten: (usize, f64),
    loops: (usize, f64),
    by_model: HashMap<String, (usize, f64)>,
    unknown_models: HashSet<String>,
    logged_price_models: HashSet<String>,
    by_project: HashMap<String, f64>,
    tokens: (f64, f64, f64, f64, f64),
}

fn hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

pub(crate) fn parse_ts(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |a: usize, l: usize| s.get(a..a + l)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0, 4)?, n(5, 2)?, n(8, 2)?, n(11, 2)?, n(14, 2)?, n(17, 2)?);
    let frac = s
        .get(19..)
        .and_then(|r| r.strip_prefix('.'))
        .map(|r| r.trim_end_matches('Z'))
        .and_then(|r| format!("0.{r}").parse::<f64>().ok())
        .unwrap_or(0.0);
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hh * 3600 + mm * 60 + ss) as f64 + frac)
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            a.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

use pithio_core::usage::bill::{tool_group, GROUPS};

fn project_folder(p: &Path) -> String {
    let full = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = full.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

pub(crate) fn projects_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(d).join("projects");
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".claude").join("projects")
}

pub(crate) fn jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            jsonl_files(&p, out)
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p)
        }
    }
}

fn session(
    path: &Path,
    project: &str,
    since: f64,
    billed: &mut HashSet<String>,
    tools: &mut Vec<String>,
    t: &mut Totals,
) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let subagent = path.parent().is_some_and(|p| p.file_name().is_some_and(|n| n == "subagents"));
    let (items, calls) = read_session(&text, since, billed, tools);
    if !calls.is_empty() {
        cost_session(items, calls, project, subagent, t);
    }
}

fn read_session(
    text: &str,
    since: f64,
    billed: &mut HashSet<String>,
    tools: &mut Vec<String>,
) -> (Vec<Item>, Vec<Call>) {
    let mut items: Vec<Item> = Vec::new();
    let mut calls: Vec<Call> = Vec::new();
    let mut seen_ids: HashMap<String, usize> = HashMap::new();
    let mut tool_names: HashMap<String, (String, u64)> = HashMap::new();
    let mut start = 0usize;
    let mut compacted = false;
    let tool_index = |name: &str, tools: &mut Vec<String>| {
        let g = tool_group(name);
        match tools.iter().position(|x| x == g) {
            Some(i) => i,
            None => {
                tools.push(g.to_string());
                tools.len() - 1
            }
        }
    };
    for line in text.lines() {
        let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
        match e.get("type").and_then(Value::as_str) {
            Some("system") if e.get("subtype").and_then(Value::as_str) == Some("compact_boundary") => {
                start = items.len();
                compacted = true;
            }
            Some("user") => {
                let Some(content) = e.pointer("/message/content") else { continue };
                if e.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
                    start = items.len();
                    compacted = true;
                }
                let blocks: Vec<Value> = match content {
                    Value::Array(a) => a.clone(),
                    other => vec![json!({"type": "text", "text": other.as_str().unwrap_or("")})],
                };
                for b in blocks {
                    let n_calls = calls.len();
                    match b.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            let body = text_of(b.get("content").unwrap_or(&Value::Null));
                            let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                            let (name, input_hash) = tool_names.get(id).cloned().unwrap_or_else(|| ("other".into(), 0));
                            let key = hash(&body);
                            let repeat = body.len() > 200 && items[start..].iter().any(|it| it.key == Some(key));
                            if let Some(c) = calls.last_mut() {
                                c.tool_keys.push(input_hash ^ key.rotate_left(1))
                            }
                            let tokens = ntok(&body) as f64;
                            let saving = if tokens >= 300.0 { pithio_saving(&body) } else { 0.0 };
                            items.push(Item {
                                key: Some(key),
                                repeat,
                                saving,
                                ..Item::new(Part::Tool(tool_index(&name, tools)), tokens, n_calls)
                            });
                        }
                        Some("text") => {
                            let s = b.get("text").and_then(Value::as_str).unwrap_or("");
                            items.push(Item::new(Part::User, ntok(s) as f64, n_calls));
                        }
                        _ => {}
                    }
                }
            }
            Some("assistant") => {
                let Some(m) = e.get("message") else { continue };
                let Some(id) = m.get("id").and_then(Value::as_str) else { continue };
                if !seen_ids.contains_key(id) {
                    let u = m.get("usage").cloned().unwrap_or(Value::Null);
                    let f = |p: &str| u.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
                    let (w_all, w1) =
                        (f("/cache_creation_input_tokens"), f("/cache_creation/ephemeral_1h_input_tokens"));
                    let ts = e.get("timestamp").and_then(Value::as_str).and_then(parse_ts);
                    let model = m.get("model").and_then(Value::as_str).unwrap_or("").to_string();
                    let first_time = billed.insert(id.to_string());
                    seen_ids.insert(id.to_string(), calls.len());
                    calls.push(Call {
                        ts,
                        input: f("/input_tokens"),
                        w5: (w_all - w1).max(0.0),
                        w1,
                        read: f("/cache_read_input_tokens"),
                        output: f("/output_tokens"),
                        start,
                        end: items.len(),
                        after_compact: std::mem::take(&mut compacted),
                        billed: first_time && model != "<synthetic>",
                        in_window: ts.is_none_or(|x| x >= since),
                        tool_keys: Vec::new(),
                        model,
                    });
                }
                for b in m.get("content").and_then(Value::as_array).into_iter().flatten() {
                    let n_calls = calls.len();
                    let s = match b.get("type").and_then(Value::as_str) {
                        Some("text") => b.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                        Some("tool_use") => {
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            let input = b.get("input").map(|v| v.to_string()).unwrap_or_default();
                            if let Some(tid) = b.get("id").and_then(Value::as_str) {
                                tool_names.insert(tid.to_string(), (name.clone(), hash(&(name.clone() + &input))));
                            }
                            name + " " + &input
                        }
                        _ => continue,
                    };
                    items.push(Item::new(Part::Own, ntok(&s) as f64, n_calls));
                }
            }
            _ => {}
        }
    }
    (items, calls)
}

fn cost_session(mut items: Vec<Item>, calls: Vec<Call>, project: &str, subagent: bool, t: &mut Totals) {
    let prefix: Vec<f64> = std::iter::once(0.0)
        .chain(items.iter().scan(0.0, |a, it| {
            *a += it.tokens;
            Some(*a)
        }))
        .collect();
    let counted = |c: &Call| prefix[c.end] - prefix[c.start];
    let ctx = |c: &Call| c.input + c.w5 + c.w1 + c.read;
    let first = &calls[0];
    let fixed = (ctx(first) - counted(first)).max(0.0);
    let mut ratios: Vec<f64> = calls
        .iter()
        .filter(|c| counted(c) > 2000.0)
        .map(|c| (ctx(c) - fixed) / counted(c))
        .filter(|r| r.is_finite())
        .collect();
    ratios.sort_by(|a, b| a.total_cmp(b));
    let scale = ratios.get(ratios.len() / 2).copied().unwrap_or(1.15).clamp(0.7, 2.0);

    let mut cost_fixed = 0.0;
    let mut recent: Vec<(u64, usize)> = Vec::new();
    let mut prev: Option<(f64, String)> = None;
    for (k, c) in calls.iter().enumerate() {
        let total_ctx = ctx(c);
        let (pr, known) = price(&c.model, total_ctx);
        let cold = k > 0 && (c.w5 + c.w1) > 0.5 * total_ctx;
        let rebuild_cause = if !cold {
            None
        } else if c.after_compact {
            Some("after compaction")
        } else {
            match &prev {
                Some((_, m)) if *m != c.model => Some("model switch"),
                Some((t0, _)) if c.ts.is_some_and(|t1| t1 - t0 > if c.w1 > 0.0 { 3600.0 } else { 300.0 }) => {
                    Some("pause (cache expired)")
                }
                _ => Some("prompt changed near the top"),
            }
        };
        prev = c.ts.map(|x| (x, c.model.clone())).or(prev);
        let count = c.billed && c.in_window;
        for key in &c.tool_keys {
            recent.retain(|(_, i)| k - i <= 10);
            let n = recent.iter().filter(|(x, _)| x == key).count();
            recent.push((*key, k));
            if n >= 2 && count {
                t.loops.0 += 1;
            }
        }
        if !count {
            continue;
        }
        let cin = (c.input * pr.input + c.w5 * pr.w5 + c.w1 * pr.w1 + c.read * pr.read) / 1e6;
        let cout = c.output * pr.output / 1e6;
        t.calls += 1;
        t.cost_input += cin;
        t.cost_output += cout;
        t.tokens.0 += c.input;
        t.tokens.1 += c.w5;
        t.tokens.2 += c.w1;
        t.tokens.3 += c.read;
        t.tokens.4 += c.output;
        let m = t.by_model.entry(c.model.clone()).or_default();
        m.0 += 1;
        m.1 += cin + cout;
        if !known {
            t.unknown_models.insert(c.model.clone());
        }
        *t.by_project.entry(project.to_string()).or_default() += cin + cout;
        if subagent {
            t.subagent_cost += cin + cout
        }
        if let Some(cause) = rebuild_cause {
            let w = c.w5 + c.w1;
            let blended = (c.w5 * pr.w5 + c.w1 * pr.w1) / w.max(1.0);
            let r = t.rebuild.entry(cause).or_default();
            r.0 += 1;
            r.1 += w * (blended - pr.read) / 1e6;
        }
        if c.tool_keys.iter().any(|key| recent.iter().filter(|(x, _)| x == key).count() >= 3) {
            t.loops.1 += cin + cout;
        }
        let (s, e) = (c.start, c.end);
        let raw = fixed + scale * (prefix[e] - prefix[s]);
        let fit = if raw > total_ctx && raw > 0.0 { total_ctx / raw } else { 1.0 };
        let extra = (total_ctx - raw).max(0.0);
        let rates = [
            (c.read, pr.read),
            (c.w5 + c.w1, (c.w5 * pr.w5 + c.w1 * pr.w1) / (c.w5 + c.w1).max(1.0)),
            (c.input, pr.input),
        ];
        let mut bucket = 0usize;
        let mut left = rates[0].0;
        let mut take = |mut n: f64| -> f64 {
            let mut cost = 0.0;
            while n > 0.0 && bucket < 3 {
                let used = n.min(left);
                cost += used * rates[bucket].1 / 1e6;
                n -= used;
                left -= used;
                if left <= 0.0 {
                    bucket += 1;
                    if bucket < 3 {
                        left = rates[bucket].0
                    }
                }
            }
            cost
        };
        cost_fixed += take((fixed + extra) * fit);
        for it in items[s..e].iter_mut() {
            let cost = take(it.tokens * scale * fit);
            it.cost += cost;
            if k - it.arrived.min(k) >= OLD_AFTER {
                it.cost_old += cost;
                if cold {
                    it.safe = true
                }
                if it.safe {
                    it.cost_safe += cost
                }
            }
        }
    }
    t.cost_fixed += cost_fixed;
    if calls.iter().any(|c| c.billed && c.in_window) && !subagent {
        t.sessions += 1
    }
    for it in &items {
        *t.by_part.entry(it.part).or_default() += it.cost;
        if let Part::Tool(_) = it.part {
            if it.repeat && it.cost > 0.0 {
                t.repeats.0 += 1;
                t.repeats.1 += it.cost
            }
            if it.tokens * scale >= LARGE && it.cost_old > 0.0 {
                t.old.0 += 1;
                t.old.1 += it.cost_old;
                t.old.2 += it.cost_safe
            }
            if it.saving > 0.0 && it.cost > 0.0 {
                t.shorten.0 += 1;
                t.shorten.1 += it.cost * it.saving
            }
        }
    }
}

fn money(x: f64) -> String {
    let x = x.max(0.0) + 0.0;
    if x >= 100.0 {
        format!("${:.0}", x)
    } else if x >= 1.0 {
        format!("${:.2}", x)
    } else {
        format!("${:.3}", x)
    }
}

/// The diagnosis as JSON (also what the dashboard shows).
pub fn run(days: u64, project: Option<&Path>) -> Value {
    let dir = projects_dir();
    let mut files = Vec::new();
    match project {
        Some(p) => jsonl_files(&dir.join(project_folder(p)), &mut files),
        None => jsonl_files(&dir, &mut files),
    }
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let since = if days == 0 { 0.0 } else { now - days as f64 * 86_400.0 };
    files.sort_by_key(|p| {
        (
            p.parent().is_some_and(|d| d.file_name().is_some_and(|n| n == "subagents")),
            std::fs::metadata(p).and_then(|m| m.modified()).ok(),
        )
    });
    let mut billed = HashSet::new();
    let mut tools: Vec<String> = Vec::new();
    let mut t = Totals::default();
    for f in &files {
        if since > 0.0
            && std::fs::metadata(f)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|m| m.as_secs_f64() < since)
        {
            continue;
        }
        let proj = f
            .strip_prefix(&dir)
            .ok()
            .and_then(|r| r.components().next())
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        session(f, &proj, since, &mut billed, &mut tools, &mut t);
    }
    report(t, &tools, days, "sessions")
}

struct Biller {
    rates: [(f64, f64); 3],
    bucket: usize,
    left: f64,
}

impl Biller {
    fn new(read: (f64, f64), write: (f64, f64), fresh: (f64, f64)) -> Biller {
        Biller { rates: [read, write, fresh], bucket: 0, left: read.0 }
    }
    fn take(&mut self, mut n: f64) -> f64 {
        let mut cost = 0.0;
        while n > 0.0 && self.bucket < 3 {
            let used = n.min(self.left);
            cost += used * self.rates[self.bucket].1 / 1e6;
            n -= used;
            self.left -= used;
            if self.left <= 0.0 {
                self.bucket += 1;
                if self.bucket < 3 {
                    self.left = self.rates[self.bucket].0
                }
            }
        }
        cost
    }
}

/// The diagnosis from the call records of the proxy and the libraries: the provider's usage per call and the request's exact make-up.
pub fn run_api(days: u64) -> Value {
    let text = std::fs::read_to_string(pithio_core::usage::bill::log_path()).unwrap_or_default();
    let recs: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect();
    analyse(recs, days, "api")
}

/// The report over a log kept by a gateway or tracing tool (`--from FILE`); see `usage::logs`.
pub fn run_log(path: &Path, days: u64) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let read = pithio_core::usage::logs::read(&text);
    let (recs, formats, unlogged) = records(&read.calls);
    let latest = recs.iter().filter_map(|r| r["ts"].as_f64()).fold(0.0, f64::max);
    let mut r = analyse_since(recs, days, latest, "log");
    r["log"] = json!({"file": path.display().to_string(), "formats": formats, "calls": read.calls.len(),
                      "without_content": unlogged, "failed_calls": read.failed, "other_records": read.skipped});
    Ok(r)
}

/// Where Codex keeps its sessions: `$CODEX_HOME/sessions`, by default `~/.codex/sessions`.
pub fn codex_sessions_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::setup::user_home().join(".codex"))
        .join("sessions")
}

/// The report over Codex's own session files, for the last `days` days (0: all).
pub fn run_codex(days: u64) -> Value {
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let since = if days == 0 { 0.0 } else { now - days as f64 * 86_400.0 };
    let mut files = Vec::new();
    let mut stack = vec![codex_sessions_dir()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "jsonl")
                && e.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|t| t.as_secs_f64() >= since)
            {
                files.push(path);
            }
        }
    }
    let calls: Vec<_> = files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|t| pithio_core::usage::logs::codex_session(&t))
        .collect();
    let (recs, _, _) = records(&calls);
    let mut r = analyse(recs, days, "codex");
    r["agent"] = json!("Codex");
    r
}

fn records(calls: &[pithio_core::usage::logs::Call]) -> (Vec<Value>, Vec<&'static str>, usize) {
    let mut formats: Vec<&str> = Vec::new();
    let mut unlogged = 0usize;
    let recs = calls
        .iter()
        .map(|c| {
            if !formats.contains(&c.format) {
                formats.push(c.format)
            }
            unlogged += usize::from(!c.content);
            let info =
                pithio_core::usage::bill::CallInfo { client: c.format, status: 200, ms: 0, stream: false, betas: "" };
            let mut rec = match &c.composed {
                Some(composed) => {
                    pithio_core::usage::bill::record_composed(composed.clone(), &c.request, &c.reply, &info)
                }
                None => pithio_core::usage::bill::record(&c.request, &c.reply, &info),
            };
            rec["ts"] = json!(c.ts);
            rec["content"] = json!(c.content);
            if let Some(cost) = c.cost {
                rec["logged_cost"] = json!(cost);
            }
            if let Some(conv) = &c.conv {
                rec["conv"] = json!(conv);
            }
            rec
        })
        .collect();
    (recs, formats, unlogged)
}

fn analyse(recs: Vec<Value>, days: u64, source: &str) -> Value {
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    analyse_since(recs, days, now, source)
}

fn analyse_since(recs: Vec<Value>, days: u64, now: f64, source: &str) -> Value {
    let since = if days == 0 { 0.0 } else { now - days as f64 * 86_400.0 };
    let mut recs: Vec<Value> = recs
        .into_iter()
        .filter(|r| r["ts"].as_f64().unwrap_or(0.0) >= since && r["status"].as_u64() == Some(200))
        .collect();
    recs.sort_by(|a, b| a["ts"].as_f64().unwrap_or(0.0).total_cmp(&b["ts"].as_f64().unwrap_or(0.0)));
    let mut t = Totals::default();
    let mut tools: Vec<String> = Vec::new();
    let mut prev: HashMap<String, (f64, String, f64)> = HashMap::new();
    let mut shorten_items: HashMap<String, usize> = HashMap::new();
    for r in &recs {
        let g = |k: &str| r["usage"][k].as_f64().unwrap_or(0.0);
        let (input, w5, w1, read, output) = (g("input"), g("w5"), g("w1"), g("read"), g("output"));
        let model = r["model"].as_str().unwrap_or("").to_string();
        let ts = r["ts"].as_f64().unwrap_or(0.0);
        let ctx = input + w5 + w1 + read;
        let (mut pr, mut known) = price(&model, ctx);
        let logged = r["logged_cost"].as_f64().filter(|c| *c > 0.0);
        if let (false, Some(cost)) = (known, logged) {
            let weight = input + 1.25 * w5 + 2.0 * w1 + 0.1 * read + 5.0 * output;
            if weight > 0.0 {
                let unit = cost / weight * 1e6;
                pr = Price { input: unit, w5: 1.25 * unit, w1: 2.0 * unit, read: 0.1 * unit, output: 5.0 * unit };
                known = true;
                t.logged_price_models.insert(model.clone());
            }
        }
        let cin = (input * pr.input + w5 * pr.w5 + w1 * pr.w1 + read * pr.read) / 1e6;
        let cout = output * pr.output / 1e6;
        t.calls += 1;
        t.cost_input += cin;
        t.cost_output += cout;
        t.tokens.0 += input;
        t.tokens.1 += w5;
        t.tokens.2 += w1;
        t.tokens.3 += read;
        t.tokens.4 += output;
        let m = t.by_model.entry(model.clone()).or_default();
        m.0 += 1;
        m.1 += cin + cout;
        if !known {
            t.unknown_models.insert(model.clone());
        }
        *t.by_project.entry(r["client"].as_str().unwrap_or("").to_string()).or_default() += cin + cout;
        let conv = r["conv"].as_str().unwrap_or("").to_string();
        let conv_key = conv.clone();
        let blended = (w5 * pr.w5 + w1 * pr.w1) / (w5 + w1).max(1.0);
        let reads_only = w5 + w1 == 0.0;
        let missed = prev.get(&conv).map_or(0.0, |p| (p.2.min(ctx) - read).max(0.0));
        let cold = prev.contains_key(&conv)
            && if reads_only { prev[&conv].2 >= 1024.0 && read < 0.5 * ctx } else { (w5 + w1) > 0.5 * ctx };
        if cold {
            let (t0, m0, _) = &prev[&conv];
            let cause = if *m0 != model {
                "model switch"
            } else if ts - t0 > if w1 > 0.0 { 3600.0 } else { 300.0 } {
                "pause (cache expired)"
            } else {
                "prompt changed near the top"
            };
            let e = t.rebuild.entry(cause).or_default();
            e.0 += 1;
            e.1 += if reads_only { missed * (pr.input - pr.read) } else { (w5 + w1) * (blended - pr.read) } / 1e6;
        }
        if !prev.contains_key(&conv) {
            t.sessions += 1
        }
        prev.insert(conv, (ts, model, ctx));
        let parts: Vec<(String, f64)> = r["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1)?.as_f64()?)))
            .collect();
        let counted: f64 = parts.iter().map(|p| p.1).sum();
        let scale = if counted > 0.0 { ctx / counted } else { 0.0 };
        let mut bill = Biller::new((read, pr.read), (w5 + w1, blended), (input, pr.input));
        if r["content"] == json!(false) {
            t.cost_unlogged += bill.take(ctx)
        } else if counted == 0.0 {
            t.cost_fixed += bill.take(ctx)
        }
        for (name, n) in &parts {
            let cost = bill.take(n * scale);
            if name == "fixed" {
                t.cost_fixed += cost;
                continue;
            }
            let part = match name.as_str() {
                "user" => Part::User,
                "own" => Part::Own,
                other => {
                    let g = other.strip_prefix("tool:").unwrap_or("other tools");
                    let g = GROUPS.iter().find(|x| **x == g).copied().unwrap_or("other tools");
                    Part::Tool(match tools.iter().position(|x| x == g) {
                        Some(i) => i,
                        None => {
                            tools.push(g.to_string());
                            tools.len() - 1
                        }
                    })
                }
            };
            *t.by_part.entry(part).or_default() += cost;
        }
        let avg = if ctx > 0.0 { cin / ctx } else { 0.0 };
        let (dup, old) = (r["dup"].as_f64().unwrap_or(0.0) * scale, r["old"].as_f64().unwrap_or(0.0) * scale);
        if dup > 0.0 {
            t.repeats.0 += 1;
            t.repeats.1 += dup * avg
        }
        if old > 0.0 {
            t.old.0 += 1;
            t.old.1 += old * avg;
            if cold {
                t.old.2 += old * avg
            }
        }
        let shorten = r["shorten"].as_f64().unwrap_or(0.0) * scale;
        if shorten > 0.0 {
            t.shorten.1 += shorten * avg;
        }
        if let Some(n) = r["shorten_items"].as_u64() {
            let seen = shorten_items.entry(conv_key.clone()).or_insert(0);
            *seen = (*seen).max(n as usize);
        }
        if r["looping"] == json!(true) {
            t.loops.0 += 1;
            t.loops.1 += cin + cout;
        }
    }
    t.shorten.0 += shorten_items.values().sum::<usize>();
    report(t, &tools, days, source)
}

fn report(t: Totals, tools: &[String], days: u64, source: &str) -> Value {
    let total = t.cost_input + t.cost_output;
    let pct = |x: f64| if total > 0.0 { 100.0 * x / total } else { 0.0 };
    let mut parts = vec![
        json!({"part": "the model's writing and thinking (output)", "cost": t.cost_output, "pct": pct(t.cost_output)}),
        json!({"part": "fixed prompt (system prompt, tool definitions, rules files)", "cost": t.cost_fixed, "pct": pct(t.cost_fixed)}),
        json!({"part": "the agent's own earlier messages and tool calls", "cost": t.by_part.get(&Part::Own).copied().unwrap_or(0.0),
               "pct": pct(t.by_part.get(&Part::Own).copied().unwrap_or(0.0))}),
        json!({"part": "your messages", "cost": t.by_part.get(&Part::User).copied().unwrap_or(0.0),
               "pct": pct(t.by_part.get(&Part::User).copied().unwrap_or(0.0))}),
    ];
    if t.cost_unlogged > 0.0 {
        parts.push(json!({"part": "input of calls logged without their content (not split by part)",
                          "cost": t.cost_unlogged, "pct": pct(t.cost_unlogged)}));
    }
    for g in GROUPS {
        if let Some(i) = tools.iter().position(|x| x == g) {
            let c = t.by_part.get(&Part::Tool(i)).copied().unwrap_or(0.0);
            if c > 0.0 {
                parts.push(json!({"part": format!("tool outputs: {g}"), "cost": c, "pct": pct(c)}))
            }
        }
    }
    parts.sort_by(|a, b| b["cost"].as_f64().unwrap_or(0.0).total_cmp(&a["cost"].as_f64().unwrap_or(0.0)));
    let rebuild_total: f64 = t.rebuild.values().map(|r| r.1).sum();
    let mut causes: Vec<Value> =
        t.rebuild.iter().map(|(k, (n, c))| json!({"cause": k, "calls": n, "cost": c, "pct": pct(*c)})).collect();
    causes.sort_by(|a, b| b["cost"].as_f64().unwrap_or(0.0).total_cmp(&a["cost"].as_f64().unwrap_or(0.0)));
    let findings: Vec<Value> = vec![
        json!({"id": "cache", "title": "Prompt cache rebuilt", "count": t.rebuild.values().map(|r| r.0).sum::<usize>(),
               "cost": rebuild_total, "pct": pct(rebuild_total), "causes": causes,
               "what": "extra cost of writing the context to the cache again instead of reading it",
               "fix": "pauses: nothing to fix cheaply; prompt changes near the top and model switches: keep the start of the prompt stable"}),
        json!({"id": "shorten", "title": "Long tool outputs pithio would shorten", "count": t.shorten.0, "cost": t.shorten.1, "pct": pct(t.shorten.1),
               "what": "cost of the parts pithio's engine would remove from tool outputs not already shortened (with recovery)",
               "fix": "connect this agent with pithio setup, then check with pithio doctor"}),
        json!({"id": "old", "title": "Large tool outputs carried long after use", "count": t.old.0, "cost": t.old.1, "pct": pct(t.old.1),
               "safe_cost": t.old.2, "safe_pct": pct(t.old.2),
               "what": format!("cost of tool outputs of {LARGE:.0}+ tokens while more than {OLD_AFTER} calls old; removable without a cache penalty: the part after a cache rebuild"),
               "fix": "your provider's own context editing or compaction can clear these (a provider feature, not pithio)"}),
        json!({"id": "repeats", "title": "Repeated tool outputs", "count": t.repeats.0, "cost": t.repeats.1, "pct": pct(t.repeats.1),
               "what": "cost of carrying tool outputs identical to one already in the conversation",
               "fix": "re-read dedup (in development)"}),
        json!({"id": "loops", "title": "Possible loops", "count": t.loops.0, "cost": t.loops.1, "pct": pct(t.loops.1),
               "what": "model calls that repeated the same tool call with the same result 3+ times within 10 calls",
               "fix": "check these sessions; an agent stuck repeating itself"}),
    ];
    let findings: Vec<Value> = findings
        .into_iter()
        .filter(|f| matches!(source, "sessions" | "codex") || (f["id"] != "shorten" && f["id"] != "loops"))
        .collect();
    let mut models: Vec<Value> =
        t.by_model.iter().map(|(m, (n, c))| json!({"model": m, "calls": n, "cost": c, "pct": pct(*c)})).collect();
    models.sort_by(|a, b| b["cost"].as_f64().unwrap_or(0.0).total_cmp(&a["cost"].as_f64().unwrap_or(0.0)));
    let mut projects: Vec<Value> =
        t.by_project.iter().map(|(p, c)| json!({"project": p, "cost": c, "pct": pct(*c)})).collect();
    projects.sort_by(|a, b| b["cost"].as_f64().unwrap_or(0.0).total_cmp(&a["cost"].as_f64().unwrap_or(0.0)));
    projects.truncate(10);
    json!({
        "source": source, "days": days, "sessions": t.sessions, "calls": t.calls, "total": total,
        "subagents": {"cost": t.subagent_cost, "pct": pct(t.subagent_cost)},
        "tokens": {"input": t.tokens.0, "cache_write_5m": t.tokens.1, "cache_write_1h": t.tokens.2, "cache_read": t.tokens.3, "output": t.tokens.4},
        "bill": {"input": t.cost_input, "output": t.cost_output},
        "parts": parts, "findings": findings, "models": models, "projects": projects,
        "unknown_models": t.unknown_models.iter().collect::<Vec<_>>(),
        "logged_price_models": t.logged_price_models.iter().collect::<Vec<_>>(),
        "notes": ["The bill is exact (the provider's usage per call) at list prices; with a subscription it is the API-equivalent value.",
                  "The split by part and the findings are estimates; findings overlap and do not add up."],
    })
}

pub fn main(args: &[&str]) -> i32 {
    let mut days: Option<u64> = None;
    let mut from: Option<PathBuf> = None;
    let mut project: Option<PathBuf> = None;
    let mut as_json = false;
    let mut html: Option<PathBuf> = None;
    let mut hide_projects = false;
    let mut source = "sessions".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--days" => {
                let Some(n) = args.get(i + 1).and_then(|s| s.parse().ok()) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                days = Some(n);
                i += 1
            }
            "--project" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                project = Some(PathBuf::from(p));
                i += 1
            }
            "--json" => as_json = true,
            "--hide-projects" => hide_projects = true,
            "--html" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                html = Some(PathBuf::from(p));
                i += 1
            }
            "--from" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                from = Some(PathBuf::from(p));
                i += 1
            }
            "--source" | "--agent" => {
                let Some(s) =
                    args.get(i + 1).filter(|s| matches!(**s, "sessions" | "api" | "proxy" | "codex" | "claude-code"))
                else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                source = s.to_string();
                i += 1
            }
            "-h" | "--help" => {
                outln!("{USAGE}");
                return 0;
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
        i += 1;
    }
    let r = match &from {
        Some(path) => match run_log(path, days.unwrap_or(0)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("pithio diagnose: {e}");
                return 1;
            }
        },
        None if source == "codex" => run_codex(days.unwrap_or(30)),
        None if source == "sessions" || source == "claude-code" => run(days.unwrap_or(30), project.as_deref()),
        None => run_api(days.unwrap_or(30)),
    };
    let days = days.unwrap_or(if from.is_some() { 0 } else { 30 });
    if let Some(path) = &html {
        let codex = (from.is_none() && source == "sessions" && project.is_none() && codex_sessions_dir().is_dir())
            .then(|| run_codex(days))
            .filter(|c| c["calls"].as_u64().unwrap_or(0) > 0);
        let first = if source == "codex" { "Codex" } else { "Claude Code" };
        let mut reports = vec![(if from.is_some() { "Logs" } else { first }, &r)];
        if let Some(c) = &codex {
            reports.push(("Codex", c));
        }
        let page = crate::diagnose_html::render(&reports, days, hide_projects);
        if let Err(e) = std::fs::write(path, page) {
            eprintln!("pithio diagnose: cannot write {}: {e}", path.display());
            return 1;
        }
        outln!("Wrote {} (one self-contained page; open it in a browser or print it to PDF).", path.display());
        return 0;
    }
    if as_json {
        outln!("{}", r);
        return 0;
    }
    let total_status = print_report(&r, days, from.is_some());
    if from.is_none() && source == "sessions" && project.is_none() && codex_sessions_dir().is_dir() {
        let rc = run_codex(days);
        if rc["calls"].as_u64().unwrap_or(0) > 0 {
            outln!(
                "
{}
Codex
",
                "-".repeat(60)
            );
            print_report(&rc, days, false);
        }
    }
    total_status
}

fn print_report(r: &Value, days: u64, from: bool) -> i32 {
    let total = r["total"].as_f64().unwrap_or(0.0);
    if let Some(log) = r.get("log") {
        outln!(
            "Read {}: {} model calls ({}){}{}{}",
            log["file"].as_str().unwrap_or(""),
            log["calls"],
            log["formats"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
            match log["without_content"].as_u64().unwrap_or(0) {
                0 => String::new(),
                n => format!("; {n} logged without their messages, so their input is not split by part"),
            },
            match log["failed_calls"].as_u64().unwrap_or(0) {
                0 => String::new(),
                n => format!("; {n} failed calls left out"),
            },
            match log["other_records"].as_u64().unwrap_or(0) {
                0 => String::new(),
                n => format!("; {n} records that are not model calls skipped"),
            },
        );
        outln!("");
    }
    if r["calls"].as_u64().unwrap_or(0) == 0 {
        outln!(
            "No {} model calls found{}.",
            if from { "logged" } else { r["agent"].as_str().unwrap_or("Claude Code") },
            if days > 0 { format!(" in the last {days} days") } else { String::new() }
        );
        return 0;
    }
    let span = if days == 0 { "all time".to_string() } else { format!("last {days} days") };
    outln!(
        "Where your tokens go ({span}): {} sessions, {} model calls, {} at API list prices",
        r["sessions"],
        r["calls"],
        money(total)
    );
    outln!("");
    for p in r["parts"].as_array().into_iter().flatten() {
        outln!(
            "  {:>5.1} %  {:>9}  {}",
            p["pct"].as_f64().unwrap_or(0.0).max(0.0) + 0.0,
            money(p["cost"].as_f64().unwrap_or(0.0)),
            p["part"].as_str().unwrap_or("")
        );
    }
    outln!("");
    outln!("Waste found (estimates; they overlap):");
    for f in r["findings"].as_array().into_iter().flatten() {
        let (c, pc) = (f["cost"].as_f64().unwrap_or(0.0), f["pct"].as_f64().unwrap_or(0.0).max(0.0) + 0.0);
        outln!(
            "  {:>5.1} %  {:>9}  {} ({}): {}",
            pc,
            money(c),
            f["title"].as_str().unwrap_or(""),
            f["count"],
            f["fix"].as_str().unwrap_or("")
        );
        if f["id"] == "old" {
            outln!(
                "            {:>9}  of it removable without a cache penalty ({:.1} %)",
                money(f["safe_cost"].as_f64().unwrap_or(0.0)),
                f["safe_pct"].as_f64().unwrap_or(0.0)
            );
        }
        for c in f["causes"].as_array().into_iter().flatten() {
            outln!(
                "            {:>9}  {} ({} calls)",
                money(c["cost"].as_f64().unwrap_or(0.0)),
                c["cause"].as_str().unwrap_or(""),
                c["calls"]
            );
        }
    }
    outln!("");
    let models: Vec<String> = r["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| format!("{} {:.0} %", m["model"].as_str().unwrap_or(""), m["pct"].as_f64().unwrap_or(0.0)))
        .collect();
    outln!(
        "Models: {}. Subagents: {:.1} % of the bill.",
        models.join(", "),
        r["subagents"]["pct"].as_f64().unwrap_or(0.0)
    );
    if let Some(u) = r["unknown_models"].as_array().filter(|u| !u.is_empty()) {
        outln!(
            "Not priced (no list price known to pithio; tokens counted): {}",
            u.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
        );
        let k = |key: &str| r["tokens"][key].as_f64().unwrap_or(0.0);
        outln!(
            "Tokens over all calls: {:.0} input, {:.0} written to the cache, {:.0} read from the cache, {:.0} output",
            k("input"),
            k("cache_write_5m") + k("cache_write_1h"),
            k("cache_read"),
            k("output")
        );
    }
    if let Some(u) = r["logged_price_models"].as_array().filter(|u| !u.is_empty()) {
        outln!(
            "Priced from the cost the log records for each call (split between input and output with typical price ratios): {}",
            u.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
        );
    }
    for n in r["notes"].as_array().into_iter().flatten() {
        outln!("{}", n.as_str().unwrap_or(""))
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_parse_to_unix_seconds() {
        assert_eq!(parse_ts("1970-01-01T00:00:00.000Z"), Some(0.0));
        assert_eq!(parse_ts("2026-11-30T00:00:01.500Z"), Some(1_795_996_801.5));
        assert_eq!(parse_ts("bad"), None);
    }

    #[test]
    fn a_session_is_billed_exactly_and_waste_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let big =
            (0..400).map(|i| format!("line {i} of a long listing with some words")).collect::<Vec<_>>().join("\n");
        let mut lines = vec![json!({"type": "user", "message": {"content": "fix the bug"}}).to_string()];
        for k in 0..14 {
            let id = format!("msg{k}");
            let cold = k == 12;
            let usage = json!({"input_tokens": 10, "cache_creation_input_tokens": if cold { 30000 } else { 500 },
                               "cache_read_input_tokens": if cold { 0 } else { 20000 + k * 500 }, "output_tokens": 100,
                               "cache_creation": {"ephemeral_1h_input_tokens": if cold { 30000 } else { 500 }, "ephemeral_5m_input_tokens": 0}});
            lines.push(json!({"type": "assistant", "timestamp": format!("2026-11-30T10:{:02}:00.000Z", if cold { 59 } else { k }),
                              "message": {"id": id, "model": "claude-opus-5-5", "usage": usage,
                                          "content": [{"type": "tool_use", "id": format!("t{k}"), "name": "Bash", "input": {"command": "ls"}}]}}).to_string());
            lines.push(json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": format!("t{k}"), "content": big.clone()}]}}).to_string());
        }
        let proj = dir.path().join("projects").join("p");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("s.jsonl"), lines.join("\n")).unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", dir.path());
        let r = run(0, None);
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        assert_eq!(r["calls"], 14);
        let warm: f64 = (0..14)
            .filter(|k| *k != 12)
            .map(|k| (10.0 * 4.0 + 500.0 * 8.0 + (20000.0 + k as f64 * 500.0) * 0.2 + 100.0 * 20.0) / 1e6)
            .sum();
        let cold = (10.0 * 4.0 + 30000.0 * 8.0 + 100.0 * 20.0) / 1e6;
        assert!((r["total"].as_f64().unwrap() - (warm + cold)).abs() < 1e-9, "{}", r["total"]);
        let f = |id: &str| r["findings"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap().clone();
        assert_eq!(f("cache")["count"], 1);
        assert!(f("repeats")["count"].as_u64().unwrap() >= 12);
        assert!(f("loops")["count"].as_u64().unwrap() >= 10);
        let parts_sum: f64 = r["parts"].as_array().unwrap().iter().map(|p| p["cost"].as_f64().unwrap()).sum();
        assert!((parts_sum - r["total"].as_f64().unwrap()).abs() < 1e-6, "parts {parts_sum} total {}", r["total"]);
    }
}
