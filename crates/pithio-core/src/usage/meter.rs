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

    fn text(&self) -> String {
        [self.path.clone(), self.sandbox_path()]
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The log a process that cannot write the main one (an agent's sandbox) appends to instead.
    pub fn sandbox_path(&self) -> PathBuf {
        let root = self.path.parent().unwrap_or(Path::new("."));
        root.join(crate::store::SANDBOX).join("savings.jsonl")
    }

    fn write(&self, rec: IndexMap<String, Val>) {
        let line = format!("{}\n", json::dumps(&Val::Dict(rec), false));
        let append = |path: &Path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| f.write_all(line.as_bytes()))
        };
        if append(&self.path).is_err() {
            let side = self.sandbox_path();
            if side.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) {
                let _ = append(&side);
            }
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
        let text = self.text();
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
        out.sort_by_key(|r| r.t);
        out
    }

    /// The `stats` table.
    pub fn summary(&self) -> String {
        let text = self.text();
        if text.is_empty() {
            return "no tool calls recorded yet".into();
        }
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

#[cfg(test)]
mod sandbox_tests {
    use super::*;

    #[test]
    fn a_log_that_cannot_be_written_falls_back_to_the_sandbox_log_and_both_are_read_in_time_order() {
        let root = tempfile::tempdir().unwrap();
        let meter = Meter::new(root.path());
        meter.record("claude-code", "Bash", 100, 40, "m", None);
        let main = root.path().join("savings.jsonl");
        let kept = std::fs::read_to_string(&main).unwrap();
        std::fs::remove_file(&main).unwrap();
        std::fs::create_dir(&main).unwrap();
        meter.record("codex", "git", 500, 50, "m", Some("abc"));
        assert!(meter.sandbox_path().is_file());
        std::fs::remove_dir(&main).unwrap();
        std::fs::write(&main, kept).unwrap();
        let servers: Vec<String> = Meter::new(root.path()).records().into_iter().map(|r| r.server).collect();
        assert_eq!(servers, ["claude-code", "codex"]);
        meter.recovery("abc");
        let summary = Meter::new(root.path()).summary();
        let codex = summary.lines().find(|l| l.starts_with("codex")).unwrap_or_default().to_string();
        assert!(codex.contains("1/1"), "{summary}");
    }
}
