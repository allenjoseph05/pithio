//! Verify the actual stored view. An unsupported or ambiguous representation cannot pass.
use crate::formats::json::{self, Val};
use crate::formats::{csv, patterns, repeats, tabula};
use crate::pipeline::shape::{self, Removed};
use crate::pipeline::{facets, view_rows};
use crate::{select::prose, store::Store};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Contract {
    pub level: usize,
    pub declared_formatting: bool,
    pub failure: Option<&'static str>,
}

re!(level_note, r"^\[pithio: (?:NOTE )?level ([123]), ");
re!(same_line, r"^(.*)  \[repeated ([0-9]+) times\]$");
re!(drawing, r"^([ \t│|`]*)(?:├──|└──|├─┬|└─┬|├─|└─|\+--|`--|\+-\+|`-\+) (.*)$");
re!(ci_time, r"^(?:([^\t]+)\t([^\t]+)\t)?(?:\u{feff}?(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(\.\d+)?Z ?)?(.*)$");
re!(more_lines, r"^\[\.\.\. ([0-9]+) more lines of the kinds shown above \(other numbers\)");
re!(hunk, r"^@@ -([0-9]+)(?:,[0-9]+)? \+([0-9]+)(?:,[0-9]+)? @@");
re!(columns, r" columns ([0-9, ]+) are written once .* row line gives columns ([0-9, ]+)(?:; [^\]]*)?\]");

fn log_counts(original: &str, body: &str, level: usize) -> bool {
    let plain = if level == 2 { patterns::terminal_codes().replace_all(original, "") } else { original.into() };
    let lines: Vec<_> = plain.split('\n').collect();
    let mut pos = 0;
    let mut kinds = HashSet::new();
    for line in body.split('\n') {
        let folded = more_lines().captures(line);
        let repeated = same_line().captures(line);
        let (count, exemplar) = if let Some(c) = &folded {
            if level != 2 || !line.ends_with(" ...]") {
                return false;
            }
            (c[1].parse().ok(), None)
        } else if let Some(c) = &repeated {
            (c[2].parse().ok(), Some(c.get(1).unwrap().as_str()))
        } else {
            (Some(1usize), Some(line))
        };
        let Some(n) = count.filter(|n| *n > 0 && *n <= lines.len() - pos) else {
            return false;
        };
        for &src in &lines[pos..pos + n] {
            let kind = repeats::key(src, false);
            if let Some(shown) = exemplar {
                if shown != src {
                    return false;
                }
                kinds.extend(kind);
            } else if kind.is_none_or(|k| !kinds.contains(&k)) {
                return false;
            }
        }
        pos += n;
    }
    pos == lines.len()
}

fn redrawn(original: &str, shown: &str, inner_method: &str, handle: &str) -> bool {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let (Some(screen), Some((_, inner))) = (crate::pipeline::render_cr(&plain), shown.split_once('\n')) else {
        return false;
    };
    if inner_method.starts_with("passthrough") {
        return inner == screen;
    }
    check(&screen, inner, inner_method, handle).failure.is_none()
}

#[derive(Default, PartialEq)]
struct DiffFacts<'a> {
    kept: Vec<(usize, &'a str)>,
    context: Vec<(usize, &'a str)>,
}

fn diff_facts(text: &str) -> Option<DiffFacts<'_>> {
    let mut facts = DiffFacts::default();
    let (mut old, mut new, mut in_hunk, mut in_file) = (0, 0, false, false);
    for line in text.split('\n') {
        if let Some(c) = hunk().captures(line) {
            (old, new) = (c[1].parse().ok()?, c[2].parse().ok()?);
            in_hunk = true;
            continue;
        }
        let mark = line.chars().next().filter(|_| in_hunk);
        match mark {
            Some('+') => facts.kept.push((new, line)),
            Some('-') => facts.kept.push((old, line)),
            Some(' ' | '\\') => facts.context.push((new, line)),
            _ => {
                in_hunk = false;
                in_file |= line.starts_with("diff --git ");
                if !(in_file && ["index ", "--- ", "+++ "].iter().any(|h| line.starts_with(h))) {
                    facts.kept.push((0, line));
                }
            }
        }
        old += usize::from(matches!(mark, Some(' ' | '-')));
        new += usize::from(matches!(mark, Some(' ' | '+')));
    }
    Some(facts)
}

fn diff_kept(original: &str, body: &str, note: &str) -> bool {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let (Some(source), Some(view)) = (diff_facts(&plain), diff_facts(body)) else { return false };
    let dropped = source.context.len().checked_sub(view.context.len());
    let mut rest = source.context.iter();
    source.kept == view.kept
        && view.context.iter().all(|shown| rest.any(|line| line == shown))
        && dropped.is_some_and(|n| note.contains(&format!("; {n} unchanged context lines dropped ")))
}

fn paragraphs(original: &str, body: &str, note: &str) -> bool {
    let mut prior = HashMap::new();
    let mut repeats = 0;
    let source = prose::blocks(original);
    let view = prose::blocks(body);
    if source.len() != view.len() {
        return false;
    }
    for (src, shown) in source.iter().zip(view) {
        if src.lines == shown.lines {
            prior.insert(src.first, &src.lines);
        } else {
            let [line] = shown.lines.as_slice() else {
                return false;
            };
            let target = line
                .strip_prefix("[same paragraph as line ")
                .and_then(|s| s.strip_suffix(" above]"))
                .and_then(|s| s.parse::<usize>().ok());
            if target.and_then(|n| prior.get(&n).copied()) != Some(&src.lines) {
                return false;
            }
            repeats += 1;
        }
    }
    note.contains(&format!(": {repeats} repeated paragraph"))
}

fn ungroup_search(body: &str) -> Option<String> {
    let mut path = None;
    let mut rows = Vec::new();
    for line in body.split('\n') {
        if line == "  --" {
            rows.push("--".to_string());
        } else if let Some(rest) = line.strip_prefix("  ") {
            let at = rest.find([':', '-'])?;
            let sep = rest.as_bytes()[at] as char;
            let num = &rest[..at];
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            rows.push(format!("{}{sep}{num}{sep}{}", path?, rest[at + 1..].strip_prefix(' ')?));
        } else {
            path = Some(line);
        }
    }
    Some(rows.join("\n"))
}

pub(crate) fn ungroup_paths(body: &str) -> Option<String> {
    let mut lines = body.split('\n').peekable();
    let root = lines.peek()?.strip_suffix("  (every path below starts here)");
    if root.is_some() {
        lines.next();
    }
    let mut folder = None;
    let mut paths = Vec::new();
    for line in lines {
        if let Some(name) = line.strip_prefix("  ") {
            paths.push(format!("{}{}{}", root.unwrap_or(""), folder?, if name == "." { "" } else { name }));
        } else if line.ends_with(['/', '\\']) {
            folder = Some(if line == "./" { "" } else { line });
        } else {
            folder = None;
            paths.push(line.to_string());
        }
    }
    Some(paths.join("\n"))
}

fn ungroup_table(head: &str, body: &str, delim: char) -> Option<String> {
    let caps = columns().captures(head)?;
    let indices = |s: &str| s.split(", ").map(|n| n.parse::<usize>().ok()?.checked_sub(1)).collect::<Option<Vec<_>>>();
    let keys = indices(&caps[1])?;
    let others = indices(&caps[2])?;
    let width = keys.len() + others.len();
    if keys.iter().chain(&others).copied().collect::<HashSet<_>>() != (0..width).collect() {
        return None;
    }
    let mut group = None;
    let mut output = Vec::new();
    for line in body.split('\n') {
        if let Some(raw) = line.strip_prefix("> ") {
            let cells = csv::raw_fields(raw, delim)?;
            if cells.len() != keys.len() {
                return None;
            }
            group = Some(cells);
        } else if let Some(values) = &group {
            let cells = csv::raw_fields(line, delim)?;
            if cells.len() != others.len() {
                return None;
            }
            let mut row = vec![""; width];
            for (&i, &v) in keys.iter().zip(values).chain(others.iter().zip(&cells)) {
                row[i] = v;
            }
            output.push(row.join(&delim.to_string()));
        } else {
            output.push(line.to_string());
        }
    }
    Some(output.join("\n"))
}

fn verify_aligned(original: &str, shown: &str, method: &str) -> bool {
    let Some((decl, rest)) = shown.split_once('\n') else {
        return false;
    };
    if !decl.contains("space-aligned table, its columns written with | between them") {
        return false;
    }
    let original =
        if decl.contains("trailing line ending omitted") { original.trim_end_matches('\n') } else { original };
    let Some((src, h, header, rows)) = crate::pipeline::aligned_rows(original) else {
        return false;
    };
    if original.split('\n').count() != src.len() || rows.iter().enumerate().any(|(i, (at, _))| *at != h + 1 + i) {
        return false;
    }
    let pre = if h == 0 { String::new() } else { format!("{}\n", src[..h].join("\n")) };
    let Some(rest) = rest.strip_prefix(&pre) else {
        return false;
    };
    let Some((body, _)) = rest.rsplit_once("\n[pithio:") else {
        return false;
    };
    let decoded = match method {
        "aligned-table(lossless)" => body.to_string(),
        "aligned+table-grouped(lossless)" => {
            let Some((group_note, table)) = body.split_once('\n') else {
                return false;
            };
            let Some(decoded) = ungroup_table(group_note, table, '|') else {
                return false;
            };
            decoded
        }
        _ => return false,
    };
    let mut actual = decoded.split('\n');
    std::iter::once(&header)
        .chain(rows.iter().map(|(_, r)| r))
        .all(|row| actual.next().is_some_and(|s| s.split('|').eq(row.iter().map(String::as_str))))
        && actual.next().is_none()
}

fn verify_psql(original: &str, body: &str) -> bool {
    let src: Vec<_> = original.split('\n').collect();
    let mut actual = body.split('\n');
    let mut i = 0;
    while i < src.len() {
        if let Some(rule) = src
            .get(i + 1)
            .filter(|r| r.contains('-') && r.trim().split('+').all(|s| !s.is_empty() && s.bytes().all(|c| c == b'-')))
        {
            let width = rule.matches('+').count() + 1;
            let cells = |s: &str| s.split(" | ").map(str::trim).collect::<Vec<_>>().join(" | ");
            if src[i].split(" | ").count() != width
                || actual.next() != Some(cells(src[i]).as_str())
                || actual.next() != Some("---")
            {
                return false;
            }
            i += 2;
            while i < src.len() && !src[i].trim().is_empty() && !src[i].trim().starts_with('(') {
                if src[i].split(" | ").count() != width || actual.next() != Some(cells(src[i]).as_str()) {
                    return false;
                }
                i += 1;
            }
        } else {
            if actual.next() != Some(src[i]) {
                return false;
            }
            i += 1;
        }
    }
    actual.next().is_none()
}

fn ci_values(original: &str) -> Option<String> {
    let mut rows = Vec::new();
    let mut group = None;
    let mut stamps = Vec::new();
    let mut at = 0;
    let finish = |rows: &mut Vec<String>, at: usize, stamps: &[(String, String)]| -> Option<()> {
        let Some((date, first)) = stamps.first() else {
            return Some(());
        };
        let (_, last) = stamps.last()?;
        if stamps.iter().any(|(d, _)| d != date) || stamps.len() > 2 && stamps.iter().any(|(_, t)| t != first) {
            return None;
        }
        rows[at].push_str(&if date.is_empty() {
            "(no timestamp) ==".into()
        } else {
            format!("{date} {first}-{last} UTC ==")
        });
        Some(())
    };
    for l in original.split('\n') {
        let c = ci_time().captures(l)?;
        if c.get(1).is_none() && c.get(3).is_none() {
            rows.push(l.into());
            continue;
        }
        if c.get(5).is_some() {
            return None;
        }
        let val = |i| c.get(i).map_or("", |m| m.as_str());
        let key = (val(1), val(2));
        if group != Some(key) {
            finish(&mut rows, at, &stamps)?;
            stamps.clear();
            group = Some(key);
            at = rows.len();
            rows.push(if key.0.is_empty() { "== ".into() } else { format!("== {} | {} | ", key.0, key.1) });
        }
        stamps.push((val(3).into(), val(4).into()));
        rows.push(val(6).into());
    }
    finish(&mut rows, at, &stamps)?;
    Some(rows.join("\n"))
}

pub fn check(original: &str, shown: &str, method: &str, handle: &str) -> Contract {
    let notes: Vec<_> = shown.lines().filter(|l| l.starts_with("[pithio:")).collect();
    let levels: Vec<_> = notes
        .iter()
        .filter_map(|line| {
            let c = level_note().captures(line)?;
            Some((c[1].parse::<usize>().ok()?, *line))
        })
        .collect();
    let level = levels.iter().map(|(level, _)| *level).max().unwrap_or(0);
    let fail = |reason| Contract { level, declared_formatting: false, failure: Some(reason) };
    if original.lines().any(|l| l.starts_with("[pithio:")) {
        return fail("ambiguous source note");
    }
    let Some(&(_, note)) = levels.iter().find(|(n, _)| *n == level) else {
        return fail("missing contract level");
    };
    if level == 3 {
        if !declares_omission(note) {
            return fail("missing description of omitted content");
        }
        if Store::handle(original) != handle || !names_recovery(&notes, handle) {
            return fail("missing or incorrect recovery reference");
        }
        return Contract { level, declared_formatting: false, failure: None };
    }
    let footer_body = shown.rsplit_once("\n[pithio:").map(|(body, _)| body);
    let body = footer_body.and_then(|s| s.split_once('\n')).map(|(_, b)| b);
    let normalized;
    let crlf_declared = level == 1 && note.contains("CRLF rendered as LF");
    let (original, method, crlf) = match method.strip_prefix("crlf+") {
        Some(inner) if level == 2 || crlf_declared => {
            normalized = original.replace("\r\n", "\n");
            (normalized.as_str(), inner, crlf_declared)
        }
        _ => (original, method, false),
    };
    let mut formatted = crlf;
    let bare = original.trim_end_matches('\n');
    let end_declared = note.contains("trailing line ending");
    let exact = |decoded: Option<&str>, formatted: &mut bool| match decoded {
        Some(d) if d == original => true,
        Some(d) if d == bare && end_declared => {
            *formatted = true;
            true
        }
        _ => false,
    };
    let ok = match (level, method) {
        (1 | 2, m) if m.starts_with("logs-collapsed(") => footer_body.is_some_and(|b| log_counts(original, b, level)),
        (2, m) if m.starts_with("cr+") => redrawn(original, shown, &m[3..], handle),
        (2, "command(diff)") if !note.contains("commit header: ") => body.is_some_and(|b| diff_kept(original, b, note)),
        (2, crate::hook::seen::METHOD) => {
            Store::handle(original) == handle
                && names_recovery(&notes, handle)
                && footer_body.is_some_and(|b| crate::hook::seen::left_out(original, b).is_some())
        }
        (2, "prose-repeats") => footer_body.is_some_and(|b| paragraphs(original, b, note)),
        (1, "search-grouped(lossless)" | "crlf+search-grouped(lossless)") => {
            let decoded = body.and_then(ungroup_search);
            if decoded.as_deref() == Some(original) {
                true
            } else if note.contains("CRLF rendered as LF and trailing line endings omitted") {
                formatted = true;
                decoded.as_deref() == Some(original.replace("\r\n", "\n").trim_end_matches('\n'))
            } else {
                false
            }
        }
        (1, "command(paths)") => exact(body.and_then(ungroup_paths).as_deref(), &mut formatted),
        (1, "command(tree)") if note.contains("tree drawing replaced by indentation") => {
            formatted = true;
            body == Some(tree_as_indented(original).as_str())
        }
        (1, "table-grouped(lossless)") => body.is_some_and(|b| {
            [',', ';', '|', '\t'].iter().any(|&d| exact(ungroup_table(note, b, d).as_deref(), &mut formatted))
        }),
        (1, m) if m.starts_with("aligned") => {
            formatted = true;
            verify_aligned(original, shown, m)
        }
        (1, "command(psql)") if note.contains("alignment padding removed") => {
            formatted = true;
            body.is_some_and(|b| verify_psql(original, b))
        }
        (1, m) if m.starts_with("ci+") => {
            formatted = true;
            match ci_view_exact(original, shown, &m[3..], handle) {
                Ok(exact) => exact,
                Err(reason) => return fail(reason),
            }
        }
        (1, m) if m.starts_with("shaped") || m.starts_with("lossless") => {
            let decoded = body.and_then(crate::formats::tabula::audit_decode_reader);
            if exact(decoded.as_deref(), &mut formatted) {
                true
            } else if note.contains("key order") {
                formatted = true;
                decoded
                    .and_then(|d| crate::formats::json::loads(&d).ok())
                    .zip(crate::formats::json::loads(original.trim()).ok())
                    .is_some_and(|(a, b)| crate::formats::tabula::same_values(&a, &b))
            } else if note.contains("whitespace") || note.contains("minified JSON") {
                formatted = true;
                decoded.is_some_and(|s| crate::formats::json::without_space(original) == s)
            } else {
                false
            }
        }
        (2, "shaped" | "shaped+summary") => shaped_level2(original, shown),
        _ => {
            return fail(if level == 2 { "distinct kinds and counts unverified" } else { "exact decoding unverified" })
        }
    };
    Contract {
        level,
        declared_formatting: ok && formatted,
        failure: (!ok).then_some(if level == 1 {
            "view did not decode to original bytes"
        } else {
            "kind or count mismatch"
        }),
    }
}

const PEOPLE_NOTE: &str = "[pithio: every person reduced to a name above, in full (every field), once each:]";
const LEVEL2_NOTE: &str = "[pithio: NOTE level 2, every item shown";

fn shaped_level2(original: &str, shown: &str) -> bool {
    let Some(source) = json::loads(crate::formats::text::strip(original)).ok() else { return false };
    let mut removed = Removed::default();
    let Ok(shaped) = shape::shape(&source, &mut removed) else { return false };
    let declared = removed.note();
    if declared.is_empty() {
        return false;
    }
    let Some((head, footer)) = shown.rsplit_once("\n[pithio: ") else { return false };
    let Some(rest) = footer.strip_prefix(&declared) else { return false };
    if !(rest.starts_with("; original ") && rest.ends_with(']')) {
        return false;
    }
    let head = match head.rsplit_once(&format!("\n{PEOPLE_NOTE}\n")) {
        Some((head, people)) => {
            let full = Val::List(removed.people().to_vec());
            if removed.people().is_empty()
                || removed.people().len() > shape::MAX_PEOPLE
                || people != tabula::encode_reader(&full)
            {
                return false;
            }
            head
        }
        None => head,
    };
    let Some(note) = head.strip_suffix(&tabula::encode_reader(&shaped)).and_then(|h| h.strip_suffix('\n')) else {
        return false;
    };
    let Some(summary) = note.strip_prefix(LEVEL2_NOTE).and_then(|s| s.strip_suffix(']')).and_then(|s| {
        if s.is_empty() {
            Some("")
        } else {
            s.strip_prefix(": ")
        }
    }) else {
        return false;
    };
    match view_rows(&shaped) {
        Some(rows) => counts_declared(summary, &rows),
        None => summary.is_empty(),
    }
}

fn counts_declared(summary: &str, rows: &[Val]) -> bool {
    if summary.is_empty() {
        return true;
    }
    let all = format!("all {} items are shown below (no item left out)", rows.len());
    if summary == all {
        return true;
    }
    summary.strip_prefix(&format!("{all}; ")).is_some_and(|reported| facets_reported(reported, rows))
}

fn facets_reported(declared: &str, rows: &[Val]) -> bool {
    let prefix = format!("value counts over all {} items: ", rows.len());
    let Some(declared) = declared.strip_prefix(&prefix) else { return false };
    let Ok(full) = facets(rows, 400) else { return false };
    let Some(full) = full.strip_prefix(&prefix) else { return false };
    if declared == full {
        return true;
    }
    if !full.starts_with(declared) {
        return false;
    }
    let part = |f: String| f.strip_prefix(&prefix).map(str::len);
    let (mut lo, mut hi) = (1usize, full.matches("; ").count() + 1);
    while lo < hi {
        let mid = (lo + hi) / 2;
        match facets(rows, mid).ok().and_then(part) {
            Some(len) if len < declared.len() => lo = mid + 1,
            Some(_) => hi = mid,
            None => return false,
        }
    }
    facets(rows, lo).is_ok_and(|f| f.strip_prefix(&prefix) == Some(declared))
}

fn declares_omission(note: &str) -> bool {
    let text = note.to_ascii_lowercase();
    [
        "not shown",
        "not listed",
        "removed",
        "omitted",
        "only ",
        "folded",
        "outline",
        "cut ",
        "preview",
        "left out",
        "showing ",
        "passing ",
        "superseded",
    ]
    .iter()
    .any(|s| text.contains(s))
}

fn names_recovery(notes: &[&str], handle: &str) -> bool {
    let tool = format!("pithio_more(handle='{handle}')");
    let local = format!("kept locally as handle {handle}");
    let shell = format!(" more {handle}");
    notes.iter().any(|l| {
        l.contains(&tool)
            || [&local, &shell].iter().any(|form| {
                l.split_once(form.as_str())
                    .is_some_and(|(_, tail)| !tail.starts_with(|c: char| c.is_ascii_alphanumeric()))
            })
    })
}

fn tree_as_indented(original: &str) -> String {
    let rows: Vec<_> = original
        .split('\n')
        .map(|l| {
            drawing()
                .captures(l)
                .map_or_else(|| l.to_string(), |c| format!("{}- {}", " ".repeat(c[1].chars().count() / 2), &c[2]))
        })
        .collect();
    rows.join("\n")
}

fn ci_view_exact(original: &str, shown: &str, inner_method: &str, handle: &str) -> Result<bool, &'static str> {
    let (head, inner) = shown.split_once('\n').ok_or("CI header missing")?;
    if !head.contains("job / step / timestamp prefix of each line replaced by") {
        return Err("CI prefix rewrite undeclared");
    }
    let canonical = ci_values(original).ok_or("CI timestamp values missing from step header")?;
    let inner = check(&canonical, inner, inner_method, handle);
    Ok(inner.level == 1 && inner.failure.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLD: &str = "[... 3 more lines of the kinds shown above (other numbers) ...]";

    #[test]
    fn folded_lines_require_a_visible_kind_and_exact_counts() {
        let line = |n: usize| format!("10:00:0{n} INFO job {n} finished");
        let log = |lines: &[String]| lines.join("\n");
        let body = format!("{}\n{FOLD}", line(1));
        assert!(log_counts(&log(&[line(1), line(2), line(3), line(4)]), &body, 2));
        assert!(!log_counts(&log(&[line(1), line(2), "error".into(), line(4)]), &body, 2));
        assert!(!log_counts(&log(&[line(1), line(2), line(3)]), &body, 2));
        let coloured = log(&[line(1), line(2), line(3), line(4)]).replace("INFO", "\x1b[32mINFO\x1b[0m");
        assert!(log_counts(&coloured, &body, 2));
        assert!(!log_counts(&coloured.replace("job 3", "disk 3"), &body, 2));
    }

    #[test]
    fn redrawn_progress_is_checked_against_the_final_screen() {
        let mut original = String::from("start\n");
        for i in 0..200 {
            original.push_str(&format!("fetching part {i} of 200\r"));
        }
        original.push_str("\nall parts fetched, checksum matches\n");
        let out = crate::pipeline::process(&original, &Store::unstored(), &Default::default(), None).unwrap();
        assert!(out.method.starts_with("cr+"), "{}", out.method);
        let run = |view: &str| check(&original, view, &out.method, "unstored").failure;
        assert_eq!(run(&out.text), None);
        assert!(run(&out.text.replace("checksum matches", "checksum differs")).is_some());
        assert!(run(&out.text.replace("part 199", "part 198")).is_some());
    }

    #[test]
    fn a_diff_view_must_hold_every_change_at_its_line_and_the_exact_context_count() {
        let mut original = String::from("diff --git a/src/a.rs b/src/a.rs\nindex 111..222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,43 +10,43 @@ fn main() {\n");
        for i in 0..42 {
            original.push_str(&format!("     let unchanged_value_{i} = compute(other_value_{i});\n"));
            if i == 20 {
                original.push_str("-    let limit = 10;\n+    let limit = 20;\n");
            }
        }
        let out = crate::pipeline::process(&original, &Store::unstored(), &Default::default(), None).unwrap();
        assert_eq!(out.method, "command(diff)");
        let run = |view: &str| check(&original, view, &out.method, "unstored").failure;
        assert_eq!(run(&out.text), None, "{}", out.text);
        for (from, to) in [
            ("+    let limit = 20;\n", ""),
            ("limit = 20", "limit = 30"),
            ("40 unchanged context", "12 unchanged context"),
            ("@@ -30,", "@@ -31,"),
            ("compute(other_value_20)", "compute(other_value_9)"),
        ] {
            assert!(out.text.contains(from), "{from}\n{}", out.text);
            assert!(run(&out.text.replace(from, to)).is_some(), "{from}");
        }
    }

    #[test]
    fn a_fold_that_hides_rows_of_data_or_a_different_problem_fails() {
        let view = |body: &str, original: &str| {
            let h = Store::handle(original);
            format!("{body}\n[pithio: level 2, repeats only: every kind of line is shown, repeats folded with exact counts; original 90 tokens: kept locally as handle {h}]")
        };
        for rows in [
            "up 1 0.081 0.088\nup 2 0.040 0.021\nup 3 0.297 0.234\nup 4 0.032 0.485",
            "10:00:01 ERROR batch 1 failed\n10:00:02 ERROR batch 2 failed\n10:00:03 ERROR batch 3 failed\n10:00:04 ERROR batch 4 failed",
        ] {
            let shown = view(&format!("{}\n{FOLD}", rows.lines().next().unwrap()), rows);
            let got = check(rows, &shown, "logs-collapsed(lossy)", &Store::handle(rows));
            assert_eq!(got.failure, Some("kind or count mismatch"), "{rows}");
        }
    }

    #[test]
    fn actual_search_csv_and_json_bodies_are_decoded() {
        assert_eq!(ungroup_search("a.rs\n  12: ok\n  13- more\n  --"), Some("a.rs:12:ok\na.rs-13-more\n--".into()));
        let head = "[pithio: level 1, lossless: every row is shown; columns 2 are written once on each \"> \" line for the rows under it (2 groups), and each row line gives columns 1]";
        assert_eq!(ungroup_table(head, "> b\na\n> \"x,y\"\n1\n2", ','), Some("a,b\n1,\"x,y\"\n2,\"x,y\"".into()));
        let source = r#"[{"i":1},{"i":2},{"i":3},{"i":4},{"i":5}]"#;
        let shown = crate::formats::tabula::encode_reader(&crate::formats::json::loads(source).unwrap());
        assert_eq!(crate::formats::tabula::audit_decode_reader(&shown).as_deref(), Some(source));
        assert_ne!(crate::formats::tabula::audit_decode_reader(&shown.replace("5|5", "5|6")).as_deref(), Some(source));
        let pairs =
            r#"[{"q":"a","gold":["x",1]},{"q":"b","gold":["y",2]},{"q":"c","gold":["z",3]},{"q":"d","gold":["w",4]}]"#;
        let shown = crate::formats::tabula::encode_reader(&crate::formats::json::loads(pairs).unwrap());
        assert!(shown.contains("gold.0") && shown.contains("gold.1"), "{shown}");
        assert_eq!(crate::formats::tabula::audit_decode_reader(&shown).as_deref(), Some(pairs));
    }

    #[test]
    fn declared_padding_preserves_values_and_order() {
        let text = std::iter::once("NAME                    STATUS                    ID".into())
            .chain((0..120).map(|i| format!("service{i:<17}  running                   {i}")))
            .collect::<Vec<_>>()
            .join("\n");
        let out = crate::pipeline::process(&text, &Store::unstored(), &Default::default(), None).unwrap();
        let run = |view: &str| check(&text, view, &out.method, "unstored");
        assert!(run(&out.text).declared_formatting);
        assert!(run(&out.text.replace("service14|", "service18|")).failure.is_some());
        assert!(run(&out.text.replace("its columns written with |", "its cells rendered")).failure.is_some());
        assert!(ci_values("build\tunit\t2020-01-01T10:01:02.03Z error").is_none());
    }

    #[test]
    fn recovery_must_point_to_this_original() {
        let orig = "all the lines";
        let h = Store::handle(orig);
        let view = format!(
            "[pithio: NOTE level 3, focused: other rows NOT shown]\nfirst\n[pithio: kept locally as handle {h}]"
        );
        assert!(check(orig, &view, "table-capped", &h).failure.is_none());
        assert!(check(orig, &view.replace(&h, "unstored"), "table-capped", &h).failure.is_some());
        assert!(check(orig, &view.replace("other rows NOT shown", "data"), "table-capped", &h).failure.is_some());
        let shell =
            view.replace(&format!("kept locally as handle {h}"), &format!("original 3 tokens: pithio more {h}"));
        assert!(check(orig, &shell, "table-capped", &h).failure.is_none());
        assert!(check(orig, &shell.replace(&h, &format!("{h}0")), "table-capped", &h).failure.is_some());
    }
}
