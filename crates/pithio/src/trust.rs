//! `pithio show` (what pithio did to one output, or a list of recent ones) and `pithio audit` (checks on the stored
//! outputs that shortening kept what it promises to keep). Both read only this machine's store and savings log.

use crate::cli;
use pithio_core::audit;
use pithio_core::store::Store;
use pithio_core::usage::meter::{Meter, Record};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::PathBuf;

macro_rules! outln {
    ($($arg:tt)*) => {{ let _ = writeln!(std::io::stdout(), $($arg)*); }};
}

const SHOW_USAGE: &str = "usage: pithio show [HANDLE [--original]] [--config FILE]";
const AUDIT_USAGE: &str = "usage: pithio audit [--last N] [--config FILE]";

fn root(config: Option<&str>) -> Result<PathBuf, i32> {
    match config {
        None => Ok(cli::home()),
        Some(c) => crate::gateway::store_dir(c).map_err(|e| {
            eprintln!("pithio: {e}");
            1
        }),
    }
}

fn config_arg<'a>(args: &[&'a str]) -> Result<(Option<&'a str>, Vec<&'a str>), ()> {
    let mut rest = Vec::new();
    let mut config = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "--config" {
            config = Some(*it.next().ok_or(())?);
        } else {
            rest.push(*a);
        }
    }
    Ok((config, rest))
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn utc(t: i64) -> String {
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", secs / 3600, secs % 3600 / 60)
}

fn saved(r: &Record) -> String {
    format!("{:.0}%", (1.0 - r.tokens_out as f64 / r.tokens_in.max(1) as f64) * 100.0)
}

fn mtime_secs(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn notes(shown: &str) -> Vec<&str> {
    shown.lines().filter(|l| l.starts_with("[pithio:")).collect()
}

pub fn show_main(args: &[&str]) -> i32 {
    let Ok((config, rest)) = config_arg(args) else {
        eprintln!("{SHOW_USAGE}");
        return 2;
    };
    let root = match root(config) {
        Ok(r) => r,
        Err(c) => return c,
    };
    let Ok(store) = Store::new(&root) else {
        eprintln!("pithio: cannot open the store in {}", root.display());
        return 1;
    };
    let records = Meter::new(&root).records();
    match rest.as_slice() {
        [] => list(&store, &records),
        [handle] => one(&store, &records, handle, false),
        [handle, "--original"] | ["--original", handle] => one(&store, &records, handle, true),
        _ => {
            eprintln!("{SHOW_USAGE}");
            2
        }
    }
}

fn list(store: &Store, records: &[Record]) -> i32 {
    let kept: HashSet<String> = store.originals().into_iter().map(|(h, _, _)| h).collect();
    let mut seen = HashSet::new();
    let recent: Vec<&Record> = records
        .iter()
        .rev()
        .filter(|r| r.tokens_out < r.tokens_in)
        .filter(|r| r.handle.as_ref().is_none_or(|h| seen.insert(h.clone())))
        .take(20)
        .collect();
    if recent.is_empty() {
        outln!("nothing shortened yet");
        return 0;
    }
    outln!("{:20} {:14} {:16} {:>17} {:>6}  {:16} stored", "when", "from", "tool", "tokens", "saved", "handle");
    for r in recent {
        let tool: String = r.tool.chars().take(16).collect();
        let from: String = r.server.chars().take(14).collect();
        let tokens = format!("{} -> {}", thousands(r.tokens_in), thousands(r.tokens_out));
        let handle = r.handle.as_deref().unwrap_or("-");
        let stored = match &r.handle {
            Some(h) if kept.contains(h) => {
                if r.recovered {
                    "yes (fetched back)"
                } else {
                    "yes"
                }
            }
            Some(_) => "expired or forgotten",
            None => "no (looked like a secret)",
        };
        outln!("{:20} {:14} {:16} {:>17} {:>6}  {:16} {stored}", utc(r.t), from, tool, tokens, saved(r), handle);
    }
    outln!("\npithio show HANDLE: what was removed and the shortened output; add --original for the full output");
    0
}

fn one(store: &Store, records: &[Record], handle: &str, original: bool) -> i32 {
    let rec = records.iter().rev().find(|r| r.handle.as_deref() == Some(handle));
    let Some(text) = store.original_text(handle) else {
        let days = (store.retention_secs / 86400.0).round() as u64;
        let kept = if days == 1 { "a day".to_string() } else { format!("{days} days") };
        outln!("{handle}: not stored (expired after {kept}, forgotten, or not a pithio handle)");
        if let Some(r) = rec {
            outln!(
                "it was {} from {} at {}: {} -> {} tokens",
                r.tool,
                r.server,
                utc(r.t),
                thousands(r.tokens_in),
                thousands(r.tokens_out)
            );
        }
        return 1;
    };
    if original {
        let _ = std::io::stdout().write_all(text.as_bytes());
        return 0;
    }
    let kept_until = store.expires(handle).map(|t| utc(t as i64)).unwrap_or_default();
    outln!("handle     {handle} (stored on this machine until {kept_until})");
    if let Some(r) = rec {
        outln!("from       {} / {}", r.server, r.tool);
        outln!("when       {}", utc(r.t));
        outln!("size       {} -> {} tokens ({} saved)", thousands(r.tokens_in), thousands(r.tokens_out), saved(r));
        outln!("how        {}", r.method);
        outln!("fetched    {}", if r.recovered { "yes: the agent asked for more of the original" } else { "no" });
    }
    match store.shown(handle) {
        Some(shown) => {
            let ns = notes(&shown);
            if !ns.is_empty() {
                outln!("notes      (what was removed; the agent reads these too)");
                for n in ns {
                    outln!("  {n}");
                }
            }
            outln!("\n--- what the agent was given ---\n{shown}");
            outln!("--- end; full output: pithio show {handle} --original ---");
        }
        None => outln!("\nThe shortened text was not kept (shortened by an earlier pithio version). Full output: pithio show {handle} --original"),
    }
    0
}

pub fn audit_main(args: &[&str]) -> i32 {
    let Ok((config, rest)) = config_arg(args) else {
        eprintln!("{AUDIT_USAGE}");
        return 2;
    };
    let last = match rest.as_slice() {
        [] => usize::MAX,
        ["--last", n] => match n.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                eprintln!("{AUDIT_USAGE}");
                return 2;
            }
        },
        _ => {
            eprintln!("{AUDIT_USAGE}");
            return 2;
        }
    };
    let root = match root(config) {
        Ok(r) => r,
        Err(c) => return c,
    };
    let Ok(store) = Store::new(&root) else {
        eprintln!("pithio: cannot open the store in {}", root.display());
        return 1;
    };
    let mut records = Meter::new(&root).records();
    let logged: HashSet<_> =
        records.iter().filter(|r| r.tokens_in > r.tokens_out).filter_map(|r| r.handle.clone()).collect();
    for (h, _, when) in store.originals() {
        if logged.contains(&h) {
            continue;
        }
        let Some(shown) = store.shown(&h) else { continue };
        let Some(original) = store.original_text(&h) else { continue };
        records.push(Record {
            t: mtime_secs(when),
            server: "store".into(),
            tool: String::new(),
            tokens_in: pithio_core::formats::tokens::ntok(&original),
            tokens_out: pithio_core::formats::tokens::ntok(&shown),
            method: String::new(),
            handle: Some(h),
            recovered: false,
        });
    }
    records.sort_by_key(|r| r.t);
    let settings = cli::settings();
    let mut seen = HashSet::new();
    let mut reports = Vec::new();
    for r in records.iter().rev() {
        if reports.len() >= last {
            break;
        }
        let Some(h) = &r.handle else { continue };
        if r.tokens_out >= r.tokens_in || !seen.insert(h.clone()) {
            continue;
        }
        if let Some(rep) = audit::audit(&store, h, &r.method, &settings) {
            reports.push((r, rep));
        }
    }
    let secret = records.iter().filter(|r| r.method.contains("safe(") || r.method.contains("+unstored(")).count();
    if reports.is_empty() {
        outln!("nothing to audit: no shortened output is stored (originals are kept for the retention setting, 7 days by default)");
        if secret > 0 {
            outln!("{secret} outputs looked like they held a secret: they were passed whole or shortened without keeping a copy");
        }
        return 0;
    }
    let n = reports.len();
    let with_lines: Vec<&audit::Lines> = reports.iter().filter_map(|(_, r)| r.lines.as_ref()).collect();
    let lines_total: usize = with_lines.iter().map(|l| l.checked).sum();
    let lines_missing: usize = with_lines.iter().map(|l| l.missing.len()).sum();
    let tables: Vec<bool> = reports.iter().filter_map(|(_, r)| r.tables).collect();
    let same = reports.iter().filter(|(_, r)| r.same_output).count();
    let intact = reports.iter().filter(|(_, r)| r.intact).count();
    let mark = |ok: bool| if ok { "ok  " } else { "FAIL" };
    outln!(
        "pithio audit: {n} stored outputs checked (originals are kept for the retention setting, 7 days by default)\n"
    );
    for level in 1..=3 {
        let group: Vec<_> = reports.iter().filter(|(_, r)| r.contract.level == level).collect();
        if group.is_empty() {
            continue;
        }
        let unchecked = group.iter().filter(|(_, r)| r.contract.unchecked.is_some()).count();
        let wrong = group.iter().filter(|(_, r)| r.contract.failure.is_some()).count();
        let rest = if unchecked > 0 { format!(", {unchecked} not checked") } else { String::new() };
        outln!(
            "{} contract level {level}         {} of {} verified{rest}",
            mark(wrong == 0),
            group.len() - wrong - unchecked,
            group.len()
        );
    }
    outln!(
        "     declared formatting    {} verified outputs",
        reports.iter().filter(|(_, r)| r.contract.declared_formatting).count()
    );
    outln!("{} answer lines kept        {} of {} error, failure and location lines are in what the agent was given, or of a kind its note says is left out ({} outputs)",
             mark(lines_missing == 0), thousands(lines_total - lines_missing), thousands(lines_total), with_lines.len());
    if tables.is_empty() {
        outln!("     JSON codec self-check   no applicable JSON source");
    } else {
        outln!(
            "{} JSON codec self-check    {} of {} source objects round-trip through the full codec",
            mark(tables.iter().all(|t| *t)),
            tables.iter().filter(|t| **t).count(),
            tables.len()
        );
    }
    outln!("{} same input, same output  {same} of {n} give identical bytes when shortened again", mark(same == n));
    outln!(
        "{} originals intact         {intact} of {n} stored originals still match their handle (SHA-256)",
        mark(intact == n)
    );
    if secret > 0 {
        outln!("     {secret} outputs looked like they held a secret: passed whole or shortened without keeping a copy (not checked)");
    }
    let mut unchecked: BTreeMap<&str, usize> = BTreeMap::new();
    for why in reports.iter().filter_map(|(_, r)| r.contract.unchecked) {
        *unchecked.entry(why).or_insert(0) += 1;
    }
    for (why, count) in &unchecked {
        outln!("     not checked            {count} of {n}: {why}");
    }
    let failed: Vec<&(&Record, audit::Report)> = reports.iter().filter(|(_, r)| r.failed()).collect();
    if failed.is_empty() {
        let open: usize = unchecked.values().sum();
        let rest = if open > 0 { format!(" ({open} of {n} outputs could not be checked)") } else { String::new() };
        outln!("\nresult: PASS{rest}");
        return 0;
    }
    outln!("\nresult: FAIL ({} of {n} outputs)", failed.len());
    for (rec, rep) in failed.iter().take(20) {
        let mut what = Vec::new();
        if let Some(reason) = rep.contract.failure {
            what.push(reason.to_string());
        }
        if !rep.intact {
            what.push("original changed".to_string());
        }
        if !rep.same_output {
            what.push("different output when shortened again".to_string());
        }
        if rep.tables == Some(false) {
            what.push("tables do not decode exactly".to_string());
        }
        if let Some(l) = rep.lines.as_ref().filter(|l| !l.missing.is_empty()) {
            what.push(format!("{} answer lines missing", l.missing.len()));
        }
        outln!("  {} {} / {} at {}: {}", rep.handle, rec.server, rec.tool, utc(rec.t), what.join("; "));
        for l in rep.lines.iter().flat_map(|l| l.missing.iter().take(3)) {
            let short: String = l.trim().chars().take(140).collect();
            outln!("      missing: {short}");
        }
    }
    outln!("\nSee one: pithio show HANDLE. Please report a failure (without private data) as an issue.");
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_795_000_000), "2026-11-18 11:06 UTC");
        assert_eq!(utc(951_825_600), "2000-02-29 12:00 UTC");
    }
}
