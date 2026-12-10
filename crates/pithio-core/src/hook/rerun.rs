//! A command run again with the same output: one line instead of the output again.
//!
//! Only when every condition holds: the same command (white space normalised) in the same session, run within the last
//! 2 hours; its earlier output stored and byte for byte the same as this one (the store's handle is a hash of the
//! text); and no compaction in the session's transcript since then, so the earlier output is still in the model's
//! context. Anything unsure (no session, no transcript, a transcript that cannot be read) gives the usual view.

use crate::store::Store;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Outputs shorter than this are not worth a note (and are not recorded).
pub const MIN_CHARS: usize = 2000;
const WINDOW_SECS: u64 = 2 * 3600;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn key(session: &str, command: &str) -> String {
    let cmd = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let d = Sha256::digest(format!("{session}\0{cmd}").as_bytes());
    d.iter().take(10).map(|b| format!("{b:02x}")).collect()
}

fn path(store: &Store, session: &str, command: &str) -> PathBuf {
    store.dir.join("reruns").join(key(session, command))
}

/// Remember this run of the command: its output's handle (the output is stored for recovery) and the time. An output
/// that looks like it holds a secret is not stored, so its rerun gets the usual view.
pub fn record(store: &Store, session: &str, command: &str, text: &str) {
    if !store.keeps()
        || session.is_empty()
        || text.len() < MIN_CHARS
        || crate::pipeline::safety::sensitive(text).is_some()
    {
        return;
    }
    let Ok(handle) = store.put(text) else { return };
    let p = path(store, session, command);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, format!("{handle}\t{}", now()));
}

/// The note for a rerun with the same output, with the earlier output's handle; None when anything is unsure.
pub fn identical(
    store: &Store,
    session: &str,
    transcript: Option<&str>,
    command: &str,
    text: &str,
) -> Option<(String, String)> {
    if !store.keeps() || session.is_empty() || text.len() < MIN_CHARS {
        return None;
    }
    let saved = std::fs::read_to_string(path(store, session, command)).ok()?;
    let (handle, when) = saved.split_once('\t')?;
    let when: u64 = when.trim().parse().ok()?;
    if now().saturating_sub(when) > WINDOW_SECS || handle != Store::handle(text) {
        return None;
    }
    if store.original_text(handle).as_deref() != Some(text) {
        return None;
    }
    if compacted_since(Path::new(transcript?), when)? {
        return None;
    }
    let lines = text.matches('\n').count() + 1;
    let note = format!(
        "[pithio: the same output as this command's run at {} UTC, byte for byte ({lines} lines, {} tokens): that output is in your context from that run; nothing changed. Full text: pithio_more(handle='{handle}')]",
        utc_time(when), crate::formats::tokens::ntok(text));
    Some((note, handle.to_string()))
}

fn compacted_since(transcript: &Path, since: u64) -> Option<bool> {
    let text = std::fs::read_to_string(transcript).ok()?;
    let since_iso = utc_iso(since);
    for line in text.lines() {
        if !(line.contains("compact_boundary") || line.contains("\"isCompactSummary\":true")) {
            continue;
        }
        let Ok(v) = crate::formats::json::loads(line) else { continue };
        let Some(d) = v.as_dict() else { continue };
        let boundary = d.get("subtype").and_then(|x| x.as_str()) == Some("compact_boundary")
            || matches!(d.get("isCompactSummary"), Some(crate::formats::json::Val::Bool(true)));
        if !boundary {
            continue;
        }
        match d.get("timestamp").and_then(|x| x.as_str()) {
            Some(t) if t[..t.len().min(19)] < since_iso[..] => continue,
            _ => return Some(true),
        }
    }
    Some(false)
}

fn utc_iso(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn utc_time(secs: u64) -> String {
    utc_iso(secs)[11..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_dates_are_right() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00");
        assert_eq!(utc_iso(1_764_547_200), "2025-12-01T00:00:00");
        assert_eq!(utc_iso(951_782_400), "2000-02-29T00:00:00");
    }

    #[test]
    fn a_rerun_with_the_same_output_gets_a_note_only_when_nothing_is_unsure() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let out = "line of test output\n".repeat(200);
        let transcript = dir.path().join("t.jsonl");
        std::fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
        let t = transcript.to_str().unwrap();
        assert!(identical(&store, "s1", Some(t), "cargo test", &out).is_none(), "the first run");
        record(&store, "s1", "cargo test", &out);
        let (note, handle) =
            identical(&store, "s1", Some(t), "cargo  test", &out).expect("the same command, the same output");
        assert!(note.contains("byte for byte") && note.contains(&handle));
        assert!(identical(&store, "s2", Some(t), "cargo test", &out).is_none(), "another session");
        assert!(identical(&store, "s1", Some(t), "cargo test", &(out.clone() + "x")).is_none(), "a different output");
        assert!(identical(&store, "s1", None, "cargo test", &out).is_none(), "no transcript: unsure");
        std::fs::write(
            &transcript,
            format!(
                "{{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"{}.000Z\"}}\n",
                utc_iso(now() + 5)
            ),
        )
        .unwrap();
        assert!(identical(&store, "s1", Some(t), "cargo test", &out).is_none(), "after a compaction");
        std::fs::write(
            &transcript,
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"2000-01-01T00:00:00.000Z\"}\n",
        )
        .unwrap();
        assert!(identical(&store, "s1", Some(t), "cargo test", &out).is_some());
    }
}
