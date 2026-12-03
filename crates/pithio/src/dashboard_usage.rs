//! Model totals from provider counters. Detailed spend attribution is a separate
//! request because it reads message contents and simulates shortening.

use super::dashboard_jsonl::Cursor;
use crate::diagnose::{jsonl_files, parse_ts, projects_dir, usage_price};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const PAGE_SIZE: usize = 12;

#[derive(Default, Deserialize)]
#[serde(default)]
struct SessionUsage {
    input_tokens: f64,
    output_tokens: f64,
    cache_creation_input_tokens: f64,
    cache_read_input_tokens: f64,
    cache_creation: Option<CacheCreation>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CacheCreation {
    ephemeral_1h_input_tokens: f64,
}

#[derive(Deserialize)]
struct AssistantLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: String,
    #[serde(default)]
    model: String,
    usage: Option<SessionUsage>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ApiUsage {
    input: f64,
    output: f64,
    w5: f64,
    w1: f64,
    read: f64,
}

#[derive(Deserialize)]
struct ApiLine {
    #[serde(default)]
    ts: f64,
    status: u64,
    #[serde(default)]
    model: String,
    #[serde(default)]
    conv: String,
    #[serde(default)]
    usage: ApiUsage,
}

struct Call {
    id: String,
    time: Option<f64>,
    model: String,
    counts: [f64; 5],
}

impl Call {
    fn session(line: &[u8]) -> Option<Self> {
        let row: AssistantLine = serde_json::from_slice(line).ok()?;
        if row.kind.as_deref() != Some("assistant") {
            return None;
        }
        let m = row.message?;
        let usage = m.usage.unwrap_or_default();
        let w1 = usage
            .cache_creation
            .map_or(0.0, |c| c.ephemeral_1h_input_tokens);
        Some(Self {
            id: m.id,
            model: m.model,
            time: row.timestamp.as_deref().and_then(parse_ts),
            counts: [
                usage.input_tokens,
                (usage.cache_creation_input_tokens - w1).max(0.0),
                w1,
                usage.cache_read_input_tokens,
                usage.output_tokens,
            ],
        })
    }

    fn api(line: &[u8]) -> Option<Self> {
        let r: ApiLine = serde_json::from_slice(line).ok()?;
        let u = r.usage;
        (r.status == 200).then_some(Self {
            id: r.conv,
            model: r.model,
            time: Some(r.ts),
            counts: [u.input, u.w5, u.w1, u.read, u.output],
        })
    }
}

#[derive(Default)]
struct FileCalls {
    cursor: Cursor,
    calls: Vec<Call>,
}

impl FileCalls {
    fn update(&mut self, path: &Path, meta: &Metadata, api: bool) -> bool {
        if self.cursor.current(meta) {
            return false;
        }
        let Ok(file) = File::open(path) else {
            return false;
        };
        let Ok(meta) = file.metadata() else {
            return false;
        };
        self.cursor.read(file, &meta, |line| match line {
            None => self.calls.clear(),
            Some(line) => {
                if let Some(call) = if api {
                    Call::api(line)
                } else {
                    Call::session(line)
                } {
                    self.calls.push(call);
                }
            }
        })
    }
}

#[derive(Default)]
pub(super) struct UsageIndex {
    sessions: HashMap<PathBuf, FileCalls>,
    api: FileCalls,
    reports: HashMap<(bool, u64), Summary>,
}

impl UsageIndex {
    pub(super) fn page(&mut self, api: bool, days: u64, now: i64, page: usize) -> Value {
        self.page_from(
            api,
            days,
            now,
            page,
            &projects_dir(),
            &pithio_core::bill::log_path(),
        )
    }

    fn page_from(
        &mut self,
        api: bool,
        days: u64,
        now: i64,
        page: usize,
        projects: &Path,
        api_path: &Path,
    ) -> Value {
        let duration = days as f64 * 86400.0;
        let since = if days == 0 {
            0.0
        } else {
            now as f64 - duration
        };
        let mut files = Vec::new();
        let changed = if api {
            match fs::metadata(api_path) {
                Ok(m) => self.api.update(api_path, &m, true),
                Err(_) => {
                    let had_calls = !self.api.calls.is_empty();
                    self.api = FileCalls::default();
                    had_calls
                }
            }
        } else {
            let mut paths = Vec::new();
            jsonl_files(projects, &mut paths);
            let seen: HashSet<_> = paths.iter().collect();
            let count = self.sessions.len();
            self.sessions.retain(|p, _| seen.contains(p));
            let mut changed = self.sessions.len() != count;
            for path in &paths {
                let Ok(meta) = fs::metadata(path) else {
                    continue;
                };
                let modified = meta.modified().ok();
                if since > 0.0
                    && modified
                        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                        .is_some_and(|m| m.as_secs_f64() < since)
                {
                    continue;
                }
                changed |= self
                    .sessions
                    .entry(path.clone())
                    .or_default()
                    .update(path, &meta, false);
                let subagent = path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|n| n == "subagents");
                files.push((subagent, modified, path.clone()));
            }
            changed
        };
        if changed {
            self.reports.retain(|(source, _), _| *source != api);
        }
        let entry = self.reports.entry((api, days)).or_default();
        if now >= entry.expires {
            let mut summary = Summary {
                expires: i64::MAX,
                ..Summary::default()
            };
            let in_range = |c: &Call| c.time.is_none_or(|t| t >= since);
            let mut ids = HashSet::new();
            if api {
                for c in self.api.calls.iter().filter(|c| in_range(c)) {
                    ids.insert(c.id.as_str());
                    summary.add(c);
                    summary.expire_after(c.time, duration);
                }
                summary.sessions = ids.len();
            } else {
                files.sort_by_key(|(subagent, modified, _)| (*subagent, *modified));
                for (subagent, modified, path) in &files {
                    summary.expire_after(
                        modified
                            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                            .map(|t| t.as_secs_f64()),
                        duration,
                    );
                    let mut counted = false;
                    for c in &self.sessions[path].calls {
                        if ids.insert(c.id.as_str()) && c.model != "<synthetic>" && in_range(c) {
                            let cost = summary.add(c);
                            if *subagent {
                                summary.subagent_cost += cost;
                            }
                            summary.expire_after(c.time, duration);
                            counted = true;
                        }
                    }
                    summary.sessions += usize::from(counted && !subagent);
                }
            }
            summary.finish();
            *entry = summary;
        }
        entry.page(page)
    }
}

#[derive(Default)]
struct Summary {
    expires: i64,
    calls: usize,
    sessions: usize,
    total: f64,
    subagent_cost: f64,
    by_model: BTreeMap<String, (usize, f64, bool)>,
    models: Vec<(String, (usize, f64, bool))>,
}

impl Summary {
    fn add(&mut self, call: &Call) -> f64 {
        let (cost, known) = usage_price(&call.model, call.counts);
        self.calls += 1;
        self.total += cost;
        if let Some(m) = self.by_model.get_mut(&call.model) {
            m.0 += 1;
            m.1 += cost;
        } else {
            self.by_model.insert(call.model.clone(), (1, cost, known));
        }
        cost
    }

    fn expire_after(&mut self, stamp: Option<f64>, duration: f64) {
        if duration == 0.0 {
            return;
        }
        if let Some(t) = stamp {
            self.expires = self
                .expires
                .min(((t + duration).floor() as i64).saturating_add(1));
        }
    }

    fn finish(&mut self) {
        self.models = std::mem::take(&mut self.by_model).into_iter().collect();
        self.models
            .sort_by(|a, b| b.1 .1.total_cmp(&a.1 .1).then_with(|| a.0.cmp(&b.0)));
    }

    fn page(&self, page: usize) -> Value {
        let pages = self.models.len().div_ceil(PAGE_SIZE).max(1);
        let page = page.min(pages - 1);
        let models: Vec<_> = self.models.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE)
            .map(|(model, (calls, cost, known))| json!({"model": model, "calls": calls, "cost": cost,
                "pct": if self.total > 0.0 { cost / self.total * 100.0 } else { 0.0 }, "priced": known}))
            .collect();
        json!({"calls": self.calls, "sessions": self.sessions, "total": self.total,
            "subagent_cost": self.subagent_cost, "models": models, "page": page, "pages": pages})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn model_usage_pages_deduplicate_sessions_and_pick_up_new_calls() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        fs::create_dir_all(project.join("subagents")).unwrap();
        let make_call = |id: &str, model: &str| {
            json!({"type": "assistant", "message": {
            "id": id, "model": model, "usage": {"input_tokens": 1_000_000, "output_tokens": 1_000_000},
            "content": [{"type":"text", "text":"synthetic fixture"}]
        }}).to_string()
        };
        let primary = project.join("main.jsonl");
        let child = project.join("subagents").join("agent.jsonl");
        let duplicate = make_call("same", "claude-sonnet-5-5");
        fs::write(&primary, format!("{duplicate}\n{duplicate}\n")).unwrap();
        let mut calls = vec![
            duplicate,
            make_call("fable", "claude-fable-5-2"),
            make_call("synthetic", "<synthetic>"),
        ];
        calls.extend((0..13).map(|i| make_call(&format!("unknown{i}"), &format!("model-{i:02}"))));
        fs::write(&child, calls.join("\n") + "\n").unwrap();
        let mut index = UsageIndex::default();
        let api = root.path().join("calls.jsonl");
        let now = crate::gain::now();
        let page = index.page_from(false, 0, now, 0, root.path(), &api);
        assert_eq!(page["calls"], 15);
        assert_eq!(page["sessions"], 1);
        assert_eq!(page["total"], 60.0);
        assert_eq!(page["subagent_cost"], 48.0);
        assert_eq!(page["models"][0]["model"], "claude-fable-5-2");
        assert_eq!(page["models"].as_array().unwrap().len(), PAGE_SIZE);
        let next = index.page_from(false, 0, now, 1, root.path(), &api);
        assert_eq!(next["models"].as_array().unwrap().len(), 3);
        assert_eq!(next["models"][0]["priced"], false);
        let mut open = fs::OpenOptions::new().append(true).open(primary).unwrap();
        writeln!(open, "{}", make_call("new", "claude-sonnet-5-5")).unwrap();
        let new = index.page_from(false, 0, now, 0, root.path(), &api);
        assert_eq!(new["total"], 72.0);
        assert_eq!(new["calls"], 16);
    }
}
