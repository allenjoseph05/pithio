//! Incremental meter totals and cursor-paged activity for the local dashboard.

use super::jsonl::Cursor;
use pithio_core::store::{Store, SANDBOX};
use pithio_core::usage::meter::Record;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::path::Path;

const DAY: i64 = 86400;

#[derive(PartialEq)]
enum Follow {
    Same,
    Restart,
}
pub(super) const CALLS: &str = "calls.jsonl";
const PAGE_SIZE: usize = 40;
const RECENT_PER_SOURCE: usize = 4;
type Counts = [u64; 8];
type Buckets = BTreeMap<(i64, String), Counts>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Line {
    t: i64,
    server: String,
    tool: String,
    #[serde(rename = "in")]
    input: i64,
    #[serde(rename = "out")]
    output: i64,
    method: String,
    handle: Option<String>,
    event: String,
}

#[derive(Deserialize)]
struct CallLine {
    ts: f64,
    status: u64,
    shrink: Option<Resent>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Resent {
    replayed_results: u64,
    replayed_tokens_saved: u64,
}

#[derive(Default)]
struct Rows {
    activity: Vec<Record>,
    recovered: HashSet<String>,
    recent: HashMap<String, VecDeque<usize>>,
    daily: Buckets,
    hourly: Buckets,
    pending: Vec<(i64, String, Counts)>,
    today: i64,
    generation: u64,
}

impl Rows {
    fn advance(&mut self, now: i64) -> bool {
        let today = now.div_euclid(DAY) * DAY;
        let day_changed = self.today != today;
        if day_changed {
            self.hourly.clear();
            self.today = today;
        }
        let mut pending = std::mem::take(&mut self.pending);
        let waiting = pending.len();
        for (t, key, counts) in pending.drain(..) {
            self.count(t, key, counts, now);
        }
        if self.pending.is_empty() {
            self.pending = pending;
        }
        day_changed || self.pending.len() != waiting
    }

    fn count(&mut self, t: i64, server: String, counts: Counts, now: i64) {
        if t > now {
            self.pending.push((t, server, counts));
        } else {
            if t >= self.today {
                add(self.hourly.entry((t.div_euclid(3600) * 3600, server.clone())).or_default(), &counts);
            }
            add(self.daily.entry((t.div_euclid(DAY) * DAY, server)).or_default(), &counts);
        }
    }

    fn line(&mut self, line: &[u8], now: i64) {
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        if line.event == "recovery" {
            self.recovered.insert(line.handle.unwrap_or_default());
            return;
        }
        let saved = line.input.saturating_sub(line.output).max(0);
        if line.t > 0 && line.input >= 0 && line.output >= 0 {
            self.count(
                line.t,
                line.server.clone(),
                [
                    line.input as u64,
                    line.output as u64,
                    saved as u64,
                    1,
                    u64::from(saved > 0),
                    if saved > 0 { line.input as u64 } else { 0 },
                    0,
                    0,
                ],
                now,
            );
        }
        if line.input >= 0 && line.output >= 0 {
            if saved > 0 {
                let recent = self.recent.entry(line.server.clone()).or_default();
                if recent.len() == RECENT_PER_SOURCE {
                    recent.pop_front();
                }
                recent.push_back(self.activity.len());
            }
            self.activity.push(Record {
                t: line.t,
                server: line.server,
                tool: line.tool,
                tokens_in: line.input as usize,
                tokens_out: line.output as usize,
                method: line.method,
                handle: line.handle.filter(|h| !h.is_empty()),
                recovered: false,
            });
        }
    }

    fn call(&mut self, line: &[u8], now: i64) {
        let Ok(CallLine { ts, status: 200, shrink: Some(resent) }) = serde_json::from_slice(line) else {
            return;
        };
        if ts > 0.0 && resent.replayed_results > 0 {
            let counts = [0, 0, 0, 0, 0, 0, resent.replayed_results, resent.replayed_tokens_saved];
            self.count(ts as i64, "proxy".into(), counts, now);
        }
    }

    fn json(&self, row: &Record, store: &Store) -> Value {
        let stored = row.handle.as_deref().is_some_and(|h| {
            !h.is_empty() && h.chars().all(char::is_alphanumeric) && store.dir.join(format!("{h}.txt")).is_file()
        });
        json!({"t": row.t, "server": row.server, "tool": row.tool, "in": row.tokens_in, "out": row.tokens_out,
            "method": row.method, "handle": row.handle, "stored": stored,
            "expires": if stored { row.handle.as_deref().and_then(|h| store.expires(h)) } else { None },
            "recovered": row.handle.as_ref().is_some_and(|h| self.recovered.contains(h))})
    }
}

#[derive(Default)]
pub(super) struct MeterIndex {
    cursors: [Cursor; 3],
    rows: Rows,
    totals: Option<(Value, Value)>,
}

impl MeterIndex {
    pub(super) fn refresh(&mut self, root: &Path, now: i64) {
        if self.rows.advance(now) {
            self.totals = None;
        }
        let logs = [root.join("savings.jsonl"), root.join(SANDBOX).join("savings.jsonl"), root.join(CALLS)];
        for i in 0..logs.len() {
            if self.follow(i, &logs[i], now) == Follow::Restart {
                self.cursors = Default::default();
                self.reset(now);
                for (j, log) in logs.iter().enumerate() {
                    self.follow(j, log, now);
                }
                return;
            }
        }
    }

    fn follow(&mut self, i: usize, path: &Path, now: i64) -> Follow {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return if self.cursors[i].current_missing() { Follow::Same } else { Follow::Restart };
            }
            Err(_) => return Follow::Same,
        };
        if self.cursors[i].current(&meta) {
            return Follow::Same;
        }
        let Ok(file) = File::open(path) else {
            return Follow::Same;
        };
        let Ok(meta) = file.metadata() else {
            return Follow::Same;
        };
        let rows = &mut self.rows;
        let mut rewritten = false;
        let changed = self.cursors[i].read(file, &meta, |line| match line {
            Some(line) if i == 2 => rows.call(line, now),
            Some(line) => rows.line(line, now),
            None => rewritten = true,
        });
        if rewritten {
            return Follow::Restart;
        }
        if changed {
            self.totals = None;
        }
        Follow::Same
    }

    fn reset(&mut self, now: i64) {
        self.rows = Rows {
            generation: self.rows.generation.wrapping_add(1),
            today: now.div_euclid(DAY) * DAY,
            ..Rows::default()
        };
        self.totals = None;
    }

    pub(super) fn activity(&self, store: &Store, before: Option<&str>, search: &str, unchanged: bool) -> Value {
        let rows = &self.rows;
        let end = before
            .and_then(|s| s.split_once(':'))
            .filter(|(version, _)| version.parse() == Ok(rows.generation))
            .and_then(|(_, n)| n.parse::<usize>().ok())
            .unwrap_or(rows.activity.len())
            .min(rows.activity.len());
        let query = search.trim().to_lowercase();
        let mut found = rows.activity[..end]
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, row)| unchanged || row.tokens_out < row.tokens_in)
            .filter(|(_, row)| {
                query.is_empty()
                    || [&row.server, &row.tool, &row.method].iter().any(|field| {
                        if field.is_ascii() && query.is_ascii() {
                            field
                                .as_bytes()
                                .windows(query.len())
                                .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
                        } else {
                            field.to_lowercase().contains(&query)
                        }
                    })
            });
        let page: Vec<_> = found.by_ref().take(PAGE_SIZE).collect();
        let next =
            if found.next().is_some() { page.last().map(|(i, _)| format!("{}:{i}", rows.generation)) } else { None };
        json!({"rows": page.into_iter().map(|(_, r)| rows.json(r, store)).collect::<Vec<_>>(), "next": next})
    }

    pub(super) fn overview(&mut self, store: &Store, now: i64) -> (Value, Value, Vec<Value>) {
        let rows = &self.rows;
        let (history, gain) = self.totals.get_or_insert_with(|| Self::aggregate(rows));
        let mut history = history.clone();
        history["now"] = json!(now);
        let mut recent: Vec<_> = rows.recent.values().flatten().copied().collect();
        recent.sort_unstable();
        (history, gain.clone(), recent.into_iter().map(|i| rows.json(&rows.activity[i], store)).collect())
    }

    fn aggregate(rows: &Rows) -> (Value, Value) {
        let today = rows.today;
        let week = today - (today.div_euclid(DAY) + 3).rem_euclid(7) * DAY;
        let first = rows.daily.first_key_value().map_or(today, |((t, _), _)| *t);
        let width = ((today - first).div_euclid(DAY) + 30).div_euclid(30) * DAY;
        let mut all = Buckets::new();
        let mut days = Vec::new();
        let mut totals: [u64; 3] = [0; 3];
        for ((t, source), counts) in &rows.daily {
            let start = first + (t - first).div_euclid(width) * width;
            add(all.entry((start, source.clone())).or_default(), counts);
            if *t >= today - 29 * DAY {
                days.push(bucket(*t, source, counts));
            }
            for (total, cutoff) in totals.iter_mut().zip([today, week, 0]) {
                if *t >= cutoff {
                    *total = total.saturating_add(counts[2]);
                }
            }
        }
        let encode = |map: &Buckets| -> Vec<_> { map.iter().map(|((t, s), c)| bucket(*t, s, c)).collect() };
        let history = json!({"days": days, "hours": encode(&rows.hourly),
            "all": encode(&all), "all_start": first, "all_width": width});
        (history, crate::gain::periods(totals))
    }
}

fn add(total: &mut Counts, counts: &Counts) {
    for (a, b) in total.iter_mut().zip(counts) {
        *a = a.saturating_add(*b);
    }
}

fn bucket(t: i64, source: &str, values: &Counts) -> Value {
    json!({"t": t, "source": source, "input": values[0], "read": values[1],
        "saved": values[2], "outputs": values[3], "shortened": values[4], "shortened_input": values[5],
        "resent": values[6], "resent_saved": values[7]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use pithio_core::usage::meter::Meter;
    use std::io::Write;

    #[test]
    fn activity_pages_stay_stable_on_append_and_search_older_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let meter = Meter::new(dir.path());
        let now = crate::gain::now();
        for i in 0..85 {
            meter.record("shell", &format!("task-{i:02}"), 100, 25, "logs", None);
        }
        let mut index = MeterIndex::default();
        index.refresh(dir.path(), now + 1);
        let first = index.activity(&store, None, "", false);
        assert_eq!(first["rows"].as_array().unwrap().len(), PAGE_SIZE);
        assert_eq!(first["rows"][0]["tool"], "task-84");
        let before = first["next"].as_str();
        meter.record("shell", "latest", 200, 1, "logs", None);
        index.refresh(dir.path(), now + 1);
        let second = index.activity(&store, before, "", false);
        assert_eq!(second["rows"][0]["tool"], "task-44");
        let old = index.activity(&store, None, "TASK-03", false);
        assert_eq!(old["rows"][0]["tool"], "task-03");
        assert_eq!(index.overview(&store, now + 1).1["periods"][2]["tokens"], 85 * 75 + 199);
    }

    #[test]
    fn activity_hides_unchanged_outputs_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let meter = Meter::new(dir.path());
        let now = crate::gain::now();
        meter.record("shell", "short", 40, 40, "passthrough(short)", None);
        meter.record("shell", "logs", 1000, 100, "logs", None);
        let mut index = MeterIndex::default();
        index.refresh(dir.path(), now + 1);
        let tools = |unchanged| {
            index.activity(&store, None, "", unchanged)["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["tool"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(tools(false), ["logs"]);
        assert_eq!(tools(true), ["logs", "short"]);
        let (history, _, recent) = index.overview(&store, now + 1);
        assert_eq!(recent.len(), 1);
        assert_eq!(history["days"][0]["shortened_input"], 1000);
        assert_eq!(history["days"][0]["input"], 1040);
    }

    #[test]
    fn results_the_proxy_sends_again_are_counted_apart_from_new_savings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let now = 100 * DAY + 7200;
        let saving = json!({"t": now - 60, "server": "proxy", "tool": "tool result", "in": 1000, "out": 100});
        fs::write(dir.path().join("savings.jsonl"), format!("{saving}\n")).unwrap();
        let mut index = MeterIndex::default();
        index.refresh(dir.path(), now);
        assert_eq!(index.overview(&store, now).0["days"][0]["resent_saved"], 0);
        let call = |ago: i64, status: u64, results: u64| {
            json!({"ts": (now - ago) as f64 + 0.5, "status": status, "model": "m",
                "shrink": {"level3_tokens_saved": 0, "replayed_results": results, "replayed_tokens_saved": results * 900}})
        };
        let calls =
            [call(50, 200, 1), call(40, 200, 2), call(30, 529, 2), call(20, 200, 0), json!({"ts": 1.0, "status": 200})];
        let lines: String = calls.iter().map(|c| format!("{c}\n")).collect();
        fs::write(dir.path().join(CALLS), lines).unwrap();
        index.refresh(dir.path(), now);
        let (history, gain, recent) = index.overview(&store, now);
        for part in ["days", "hours", "all"] {
            let row = &history[part][0];
            assert_eq!(
                (&row["source"], &row["resent"], &row["resent_saved"]),
                (&json!("proxy"), &json!(3), &json!(2700))
            );
            assert_eq!((&row["saved"], &row["outputs"]), (&json!(900), &json!(1)), "{part}");
        }
        assert_eq!(gain["periods"][2]["tokens"], 900);
        assert_eq!(recent.len(), 1);
    }

    #[test]
    fn meter_uses_complete_records_and_resets_after_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("savings.jsonl");
        let store = Store::new(dir.path()).unwrap();
        let mut index = MeterIndex::default();
        let sample =
            |t, input| json!({"t":t,"server":"shell","in":input,"out":2,"handle":"output","tool":"test"}).to_string();
        let now = 100 * DAY + 3600;
        fs::write(&path, format!("{}\n{}", sample(now - 70 * DAY, 10), sample(now, 20))).unwrap();
        index.refresh(dir.path(), now);
        assert_eq!(index.overview(&store, now).1["periods"][2]["tokens"], 8);
        let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(&mut writer).unwrap();
        writeln!(&mut writer, r#"{{"event":"recovery","handle":"output"}}"#).unwrap();
        drop(writer);
        index.refresh(dir.path(), now);
        let (history, gain, _) = index.overview(&store, now);
        assert_eq!(gain["periods"][2]["tokens"], 26);
        assert_eq!(history["days"].as_array().unwrap().len(), 1);
        assert_eq!(history["all"].as_array().unwrap().len(), 2);
        assert_eq!(index.activity(&store, None, "", false)["rows"][0]["recovered"], true);
        fs::write(&path, format!("{}\n", sample(now, 3))).unwrap();
        index.refresh(dir.path(), now);
        assert_eq!(index.overview(&store, now).1["periods"][2]["tokens"], 1);
        assert_eq!(index.activity(&store, None, "", false)["rows"][0]["recovered"], false);
    }
}
