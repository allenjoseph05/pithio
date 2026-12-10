//! Savings meter: one JSON line per trimmed tool result in `<home>/savings.jsonl`,
//! recovery events when the agent fetches an original back, and the `stats` summary table.

use crate::formats::json::{self, Val};
use indexmap::IndexMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct Meter {
    pub path: PathBuf,
}

/// One line of the savings log: a tool output pithio saw.
#[derive(Debug, Clone)]
pub struct Record {
    /// Unix time, seconds.
    pub t: i64,
    /// Where it came from: the agent (`claude-code`, `copilot`, `gemini`), `shell` (`pithio run`), or an MCP server.
    pub server: String,
    pub tool: String,
    pub tokens_in: usize,
    pub tokens_out: usize,
    pub method: String,
    /// The stored original, when the output was shortened.
    pub handle: Option<String>,
    pub recovered: bool,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64().round() as i64)
        .unwrap_or(0)
}

impl Meter {
    pub fn new(root: &Path) -> Meter {
        let _ = std::fs::create_dir_all(root);
        Meter { path: root.join("savings.jsonl") }
    }

    fn write(&self, rec: IndexMap<String, Val>) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = f.write_all(format!("{}\n", json::dumps(&Val::Dict(rec), false)).as_bytes());
        }
    }

    pub fn record(
        &self,
        server: &str,
        tool: &str,
        tokens_in: usize,
        tokens_out: usize,
        method: &str,
        handle: Option<&str>,
    ) {
        let mut r = IndexMap::new();
        r.insert("t".into(), Val::Int(now().to_string()));
        r.insert("server".into(), Val::Str(server.into()));
        r.insert("tool".into(), Val::Str(tool.into()));
        r.insert("in".into(), Val::Int(tokens_in.to_string()));
        r.insert("out".into(), Val::Int(tokens_out.to_string()));
        r.insert("method".into(), Val::Str(method.into()));
        r.insert("handle".into(), handle.map(|h| Val::Str(h.into())).unwrap_or(Val::Null));
        self.write(r);
    }

    pub fn recovery(&self, handle: &str) {
        let mut r = IndexMap::new();
        r.insert("t".into(), Val::Int(now().to_string()));
        r.insert("event".into(), Val::Str("recovery".into()));
        r.insert("handle".into(), Val::Str(handle.into()));
        self.write(r);
    }

    /// Every recorded trim, oldest first, with whether the agent later fetched its original back.
    pub fn records(&self) -> Vec<Record> {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Vec::new() };
        let mut out = Vec::new();
        let mut recovered = std::collections::HashSet::new();
        for line in text.lines() {
            let Ok(parsed) = json::loads(line) else { continue };
            let Some(r) = parsed.as_dict() else { continue };
            let int = |k: &str| match r.get(k) {
                Some(Val::Int(x)) => x.parse::<i64>().unwrap_or(0),
                _ => 0,
            };
            let s = |k: &str| r.get(k).and_then(Val::as_str).unwrap_or("").to_string();
            if s("event") == "recovery" {
                recovered.insert(s("handle"));
                continue;
            }
            let handle = Some(s("handle")).filter(|h| !h.is_empty());
            out.push(Record {
                t: int("t"),
                server: s("server"),
                tool: s("tool"),
                tokens_in: int("in") as usize,
                tokens_out: int("out") as usize,
                method: s("method"),
                handle,
                recovered: false,
            });
        }
        for r in &mut out {
            r.recovered = r.handle.as_ref().is_some_and(|h| recovered.contains(h));
        }
        out
    }

    /// The `stats` table.
    pub fn summary(&self) -> String {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return "no tool calls recorded yet".into() };
        let mut by: IndexMap<String, [i64; 5]> = IndexMap::new();
        let mut owner: IndexMap<String, String> = IndexMap::new();
        let mut recovered: Vec<String> = Vec::new();
        for line in text.lines() {
            let Ok(parsed) = json::loads(line) else { continue };
            let Some(r) = parsed.as_dict() else { continue };
            if r.get("event").and_then(Val::as_str) == Some("recovery") {
                if let Some(h) = r.get("handle").and_then(Val::as_str) {
                    if !recovered.iter().any(|x| x == h) {
                        recovered.push(h.into());
                    }
                }
                continue;
            }
            let server = r.get("server").and_then(Val::as_str).unwrap_or("?").to_string();
            let int = |k: &str| match r.get(k) {
                Some(Val::Int(x)) => x.parse::<i64>().unwrap_or(0),
                _ => 0,
            };
            let b = by.entry(server.clone()).or_insert([0; 5]);
            b[0] += 1;
            b[1] += int("in");
            b[2] += int("out");
            if let Some(h) = r.get("handle").and_then(Val::as_str).filter(|h| !h.is_empty()) {
                b[3] += 1;
                owner.insert(h.into(), server);
            }
        }
        for h in &recovered {
            if let Some(s) = owner.get(h) {
                by.get_mut(s).unwrap()[4] += 1;
            }
        }
        let pct = |a: i64, b: i64| format!("{:.0}%", (1.0 - b as f64 / a.max(1) as f64) * 100.0);
        let mut rows = vec![format!(
            "{:16} {:>6} {:>10} {:>10} {:>7} {:>10}",
            "server", "calls", "tokens in", "tokens out", "saved", "recovered"
        )];
        let mut items: Vec<(&String, &[i64; 5])> = by.iter().collect();
        items.sort_by_key(|(_, v)| -v[1]);
        let mut tot = [0i64; 5];
        for (s, v) in &items {
            for i in 0..5 {
                tot[i] += v[i];
            }
            rows.push(format!(
                "{:16} {:6} {:10} {:10} {:>7} {:4}/{:<5}",
                s,
                v[0],
                v[1],
                v[2],
                pct(v[1], v[2]),
                v[4],
                v[3]
            ));
        }
        rows.push(format!(
            "{:16} {:6} {:10} {:10} {:>7} {:4}/{:<5}",
            "TOTAL",
            tot[0],
            tot[1],
            tot[2],
            pct(tot[1], tot[2]),
            tot[4],
            tot[3]
        ));
        rows.push(
            "recovered = trimmed results the AI fetched back (pithio_more tool or `pithio more`; lower is better)"
                .into(),
        );
        rows.join("\n")
    }
}
