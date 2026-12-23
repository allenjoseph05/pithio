//! Verify the actual stored view. An unsupported or ambiguous representation does not pass: it is reported as not
//! checked, never as a failure.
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
    /// Why the view could not be checked: neither passed nor failed.
    pub unchecked: Option<&'static str>,
}

re!(level_note, r"^\[pithio: (?:NOTE )?level ([123]), ");
re!(same_line, r"^(.*)  \[repeated ([0-9]+) times\]$");
re!(drawing, r"^([ \t│|`]*)(?:├──|└──|├─┬|└─┬|├─|└─|\+--|`--|\+-\+|`-\+) (.*)$");
re!(ci_time, r"^(?:([^\t]+)\t([^\t]+)\t)?(?:\u{feff}?(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(\.\d+)?Z ?)?(.*)$");
re!(more_lines, r"^\[\.\.\. ([0-9]+) more lines of the kinds shown above \(other numbers\)");
re!(hunk, r"^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@");
re!(columns, r" columns? ([0-9, ]+) (?:is|are) written once .* row line gives columns? ([0-9, ]+)(?:; [^\]]*)?\]");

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

type Checked = Result<bool, &'static str>;

fn nested(contract: Contract) -> Checked {
    contract.unchecked.map_or(Ok(contract.failure.is_none()), Err)
}

fn with_reference(inner: &str, handle: &str) -> String {
    if inner.lines().next_back().is_some_and(|l| l.starts_with("[pithio:")) {
        return inner.to_string();
    }
    format!("{inner}\n[pithio: kept locally as handle {handle}]")
}

fn redrawn(original: &str, shown: &str, inner_method: &str, handle: &str) -> Checked {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let (Some(screen), Some((_, inner))) = (crate::pipeline::render_cr(&plain), shown.split_once('\n')) else {
        return Ok(false);
    };
    if inner_method.starts_with("passthrough") {
        return Ok(inner == screen);
    }
    nested(check(&screen, &with_reference(inner, handle), inner_method, handle))
}

fn after_preamble(original: &str, shown: &str, inner_method: &str, handle: &str) -> Checked {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let Some((before, json, cut_off, after)) = crate::pipeline::json_with_preamble(&plain) else { return Ok(false) };
    if !cut_off.is_empty() {
        return Err("the source cut its JSON off");
    }
    let dense = |s: &str| s.split_whitespace().collect::<String>();
    let inner = shown.rsplit_once("\n[pithio: JSON after a preamble shortened").and_then(|(s, _)| {
        s.strip_suffix(after.as_str())?.strip_suffix('\n')?.strip_prefix(before.as_str())?.strip_prefix('\n')
    });
    let Some(inner) = inner.filter(|_| dense(&plain) == dense(&format!("{before}{json}{after}"))) else {
        return Ok(false);
    };
    nested(check(&json, &with_reference(inner, handle), inner_method, handle))
}

re!(commit_id, r"^commit ([0-9a-f]{12})[0-9a-f]{28}(.*)$");
re!(stat_bar, r"^( .* \| +[0-9]+) [+-]+$");

fn commit_header_kept(original: &str, view: &str, note: &str) -> bool {
    let held: HashSet<&str> = view.lines().map(str::trim_end).collect();
    let source: HashSet<&str> = original.lines().map(|l| l.trim_end()).collect();
    let older_bodies = note.contains("subject lines for the other");
    let kept = |l: &str| {
        let message = l.strip_prefix("    ");
        held.contains(l)
            || message.is_some_and(|m| held.contains(m) || older_bodies || note.contains(&format!("'{}'", m.trim())))
            || l.strip_prefix("Author: ").is_some_and(|a| note.contains(&format!(" by {a}")))
            || l.strip_prefix("Date:   ")
                .is_some_and(|d| held.iter().any(|h| h.starts_with("commit ") && h.ends_with(d)))
            || stat_bar().captures(l).is_some_and(|c| held.contains(c.get(1).map_or("", |m| m.as_str())))
            || commit_id().captures(l).is_some_and(|c| {
                let short = format!("commit {}{}", &c[1], &c[2]);
                held.iter().any(|h| h.starts_with(short.trim_end()))
            })
    };
    let invented = |l: &str| {
        !source.contains(l)
            && !source.contains(format!("    {l}").as_str())
            && !source.iter().any(|s| s.starts_with(l) && (stat_bar().is_match(s) || commit_id().is_match(s)))
            && !(l.starts_with("commit ") && source.iter().any(|s| s.starts_with(l.get(..19).unwrap_or(l))))
    };
    original.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).all(kept) && !held.iter().any(|l| invented(l))
}

#[derive(Default, PartialEq)]
struct DiffFacts<'a> {
    kept: Vec<(usize, &'a str)>,
    context: Vec<(usize, usize, &'a str)>,
    wrong_sizes: bool,
}

fn diff_facts(text: &str) -> Option<DiffFacts<'_>> {
    let mut facts = DiffFacts::default();
    let (mut old, mut new, mut left, mut in_hunk, mut in_file) = (0, 0, (0, 0), false, false);
    for line in text.split('\n') {
        if let Some(c) = hunk().captures(line) {
            facts.wrong_sizes |= left != (0, 0);
            let size = |at: usize| c.get(at).map_or(Some(1i64), |m| m.as_str().parse().ok());
            (old, new, left) = (c[1].parse().ok()?, c[3].parse().ok()?, (size(2)?, size(4)?));
            in_hunk = true;
            continue;
        }
        let mark = line.chars().next().filter(|_| in_hunk);
        match mark {
            Some('+') => facts.kept.push((new, line)),
            Some('-') => facts.kept.push((old, line)),
            Some(' ' | '\\') => facts.context.push((old, new, line)),
            _ => {
                in_hunk = false;
                in_file |= line.starts_with("diff --git ");
                if !(in_file && ["index ", "--- ", "+++ "].iter().any(|h| line.starts_with(h))) {
                    facts.kept.push((0, line));
                }
            }
        }
        let (in_old, in_new) = (matches!(mark, Some(' ' | '-')), matches!(mark, Some(' ' | '+')));
        (old, new) = (old + usize::from(in_old), new + usize::from(in_new));
        left = (left.0 - i64::from(in_old), left.1 - i64::from(in_new));
    }
    facts.wrong_sizes |= left != (0, 0);
    Some(facts)
}

fn diff_kept(original: &str, body: &str, note: &str) -> bool {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let (mut source, mut view) = (&*plain, body);
    if note.contains("commit header: ") {
        let from =
            |s: &str| if s.starts_with("diff --git ") { Some(0) } else { s.find("\ndiff --git ").map(|i| i + 1) };
        let (Some(a), Some(b)) = (from(source), from(view)) else { return false };
        if !commit_header_kept(&source[..a], &view[..b], note) {
            return false;
        }
        (source, view) = (&source[a..], &view[b..]);
    }
    let (Some(source), Some(view)) = (diff_facts(source), diff_facts(view)) else { return false };
    let dropped = source.context.len().checked_sub(view.context.len());
    let mut rest = source.context.iter();
    source.kept == view.kept
        && (source.wrong_sizes || !view.wrong_sizes)
        && view.context.iter().all(|shown| rest.any(|line| line == shown))
        && dropped.is_some_and(|n| {
            note.contains(&format!("; {} dropped ", crate::formats::text::count(n, "unchanged context line")))
        })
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
    let shown_rows: HashSet<usize> = rows.iter().map(|(at, _)| *at).collect();
    let declared = |(i, line): (usize, &str)| {
        shown_rows.contains(&i)
            || line.trim().is_empty() && decl.contains("blank lines omitted")
            || i == h + 1
                && line.chars().all(|c| matches!(c, '-' | '=' | ' '))
                && decl.contains("the rule under the header omitted")
    };
    if !original.split('\n').enumerate().skip(h + 1).all(declared) || shown_rows.iter().any(|&at| at >= src.len()) {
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

/// The contract level a view states: the least complete one its notes name, 0 when they name none.
pub fn stated_level(shown: &str) -> usize {
    let notes = shown.lines().filter_map(|l| level_note().captures(l));
    notes.filter_map(|c| c[1].parse().ok()).max().unwrap_or(0)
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
    let fail = |reason| Contract { level, declared_formatting: false, failure: Some(reason), unchecked: None };
    let unchecked = |why| Contract { level, declared_formatting: false, failure: None, unchecked: Some(why) };
    if method.contains("+kept-secret-lines") {
        return unchecked("a line that looks like a secret is not in the stored copy");
    }
    if original.lines().any(|l| l.starts_with("[pithio:")) {
        return unchecked("the output itself holds pithio notes");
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
        let base = method.strip_prefix("crlf+").unwrap_or(method);
        let wrong = super::numbered::announces_gaps(base)
            .and_then(|gaps| super::numbered::differs(&original.replace("\r\n", "\n"), shown, gaps));
        return Contract { level, declared_formatting: false, failure: wrong, unchecked: None };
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
        (2, m) if m.starts_with("cr+") => match redrawn(original, shown, &m[3..], handle) {
            Ok(same) => same,
            Err(why) => return unchecked(why),
        },
        (1 | 2, m) if m.starts_with("preamble+") => match after_preamble(original, shown, &m[9..], handle) {
            Ok(same) => same,
            Err(why) => return unchecked(why),
        },
        (2, "command(diff)") => body.is_some_and(|b| diff_kept(original, b, note)),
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
                Err(reason) => return unchecked(reason),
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
        _ => return unchecked("no check exists for this kind of view"),
    };
    Contract {
        level,
        declared_formatting: ok && formatted,
        failure: (!ok).then_some(if level == 1 {
            "view did not decode to original bytes"
        } else {
            "kind or count mismatch"
        }),
        unchecked: None,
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
    if !(rest == "]" || rest.starts_with("; original ") && rest.ends_with(']')) {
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
    let inner = check(&canonical, &with_reference(inner, handle), inner_method, handle);
    Ok(inner.level == 1 && nested(inner)?)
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
            ("+30,3 @@", "+30,4 @@"),
            ("compute(other_value_20)", "compute(other_value_9)"),
        ] {
            assert!(out.text.contains(from), "{from}\n{}", out.text);
            assert!(run(&out.text.replace(from, to)).is_some(), "{from}");
        }
    }

    #[test]
    fn a_shown_commit_is_checked_from_its_header_to_its_last_change() {
        let mut original = String::from(
            "commit 0123456789abcdef0123456789abcdef01234567\nAuthor: Dana Field <dana@example.com>\nDate:   Tue Dec 1 10:00:00 2026 +0000\n\n    Raise the limit\n\n    The old limit was too low for the nightly job.\n\ndiff --git a/src/a.rs b/src/a.rs\nindex 111..222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,41 +1,41 @@\n",
        );
        for i in 0..40 {
            original.push_str(&format!("     let unchanged_value_{i} = compute(other_value_{i});\n"));
            if i == 20 {
                original.push_str("-    let limit = 10;\n+    let limit = 20;\n");
            }
        }
        let out = crate::pipeline::process(&original, &Store::unstored(), &Default::default(), None).unwrap();
        assert_eq!(out.method, "command(diff)");
        assert!(out.text.contains("commit header: "), "{}", out.text);
        let run = |view: &str| check(&original, view, &out.method, "unstored").failure;
        assert_eq!(run(&out.text), None, "{}", out.text);
        for (from, to) in [
            ("commit 0123456789ab", "commit 0123456789ac"),
            ("nightly job", "daily job"),
            ("Raise the limit\n", ""),
            ("Dana Field", "Dan Field"),
            ("Dec 1", "Dec 2"),
            ("limit = 20", "limit = 30"),
        ] {
            assert!(out.text.contains(from), "{from}\n{}", out.text);
            assert!(run(&out.text.replace(from, to)).is_some(), "{from}");
        }
    }

    #[test]
    fn a_view_without_a_check_is_reported_as_not_checked_and_never_as_verified_or_wrong() {
        let source = "<p>All the lines</p>";
        let h = Store::handle(source);
        let view = format!("[pithio: NOTE level 2, every paragraph kept]\nAll the lines\n[pithio: original 9 tokens: kept locally as handle {h}]");
        let got = check(source, &view, "html->markdown", &h);
        assert_eq!((got.level, got.failure, got.unchecked.is_some()), (2, None, true));
        let report = crate::audit::Report {
            handle: h,
            lines: None,
            contract: got,
            shown_kept: true,
            tables: None,
            same_output: true,
            intact: true,
        };
        assert!(!report.passed() && !report.failed());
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
