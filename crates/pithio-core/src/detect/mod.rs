//! Detect the data shape of a tool output.
//! Shapes: records | single | doctree | html | prose | table | logs | code | binary | empty

pub mod codeview;
pub mod fields;
pub mod gaps;
pub mod search;
pub mod structure;
pub mod traces;

use crate::formats::json::{self, Val};
use crate::formats::text::{self, NS, S};
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

struct Res {
    html_start: Regex,
    html: Regex,
    tag: Regex,
    diff: Regex,
    grep: Regex,
    log: Regex,
    code: Regex,
    numbered: Regex,
    sentence: Regex,
    mask: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: String| Regex::new(&p).expect("valid regex");
        Res {
            html_start: r(r"(?is)\A(?:<!--.{0,4000}?-->\s*|<\?xml[^>]*>\s*)*(?:<!DOCTYPE html|<html[\s>])".replace(r"\s", S)),
            html: r(r"(?i)<body[\s>]|<head[\s>]|<div[\s>]|<p[\s>]|<span[\s>]|<a\s+href".replace(r"\s", S)),
            tag: r(r"<[a-zA-Z/][^>]{0,200}>".into()),
            diff: r(r"(?m)^(diff --git |@@ -\d+(,\d+)? \+\d+(,\d+)? @@|\+\+\+ |--- a/)".into()),
            grep: r(r"(?m)^(\./)?[\w./\-]+\.\w{1,8}:\d+[:\-]".into()),
            log: r(concat!(
                r"(?m)^\s*(\[?\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}|\[?\d{2}:\d{2}:\d{2}|(INFO|WARN|WARNING|ERROR|DEBUG|TRACE|FATAL)\b",
                r"|={5,}|_{5,}|-{5,}|collected \d+ items|Traceback|\s+at \S+\(|npm (ERR|WARN)|E\s{2,}|\S+\.py:\d+:)",
                r"|\b(PASSED|FAILED|XFAIL|XPASS|SKIPPED|\d+ passed|\d+ failed|\d+ warnings?|Warning:|Error:|Exception:)"
            ).replace(r"\s", S).replace(r"\S", NS)),
            code: r(concat!(
                r"(?m)^\s*(\d+[\t:]\s?)?(def |class |import |from \S+ import|function |const |let |var |public |private |",
                r"return\b|if\s*\(|for\s*\(|#include|package |func |fn |\}|\{|@\w+)"
            ).replace(r"\s", S).replace(r"\S", NS)),
            numbered: r(r"(?m)^\s*\d+(\t|:)".replace(r"\s", S)),
            sentence: r(r"[a-z][.!?](\s|$)".replace(r"\s", S)),
            mask: r(r"[0-9a-f]{7,}|\d+".into()),
        }
    })
}

fn get<'a>(d: &'a indexmap::IndexMap<String, Val>, k: &str) -> Option<&'a Val> {
    d.get(k)
}

fn is_doctree(obj: &Val) -> bool {
    let Some(d) = obj.as_dict() else { return false };
    if get(d, "type").and_then(Val::as_str) == Some("doc") && matches!(get(d, "content"), Some(Val::List(_))) {
        return true;
    }
    if get(d, "object").and_then(Val::as_str) == Some("list") {
        if let Some(Val::List(res)) = get(d, "results") {
            if !res.is_empty()
                && res
                    .iter()
                    .take(5)
                    .all(|r| r.as_dict().and_then(|rd| rd.get("object")).and_then(Val::as_str) == Some("block"))
            {
                return true;
            }
        }
    }
    if let Some(Val::List(bl)) = get(d, "blocks") {
        if !bl.is_empty()
            && bl.iter().take(5).all(|b| b.as_dict().is_some_and(|bd| bd.contains_key("type")))
            && d.len() <= 4
        {
            return true;
        }
    }
    if let Some(Val::Dict(body)) = get(d, "body") {
        if body.contains_key("content") && d.contains_key("documentId") {
            return true;
        }
    }
    false
}

fn main_records(obj: &Val) -> (usize, usize) {
    let mut best = (0usize, 0usize);
    let mut consider = |v: &Val| {
        if let Val::List(l) = v {
            if !l.is_empty() && l.iter().all(Val::is_dict) {
                let size = text::len(&json::dumps(v, false));
                if size > best.1 {
                    best = (l.len(), size);
                }
            }
        }
    };
    consider(obj);
    if let Val::Dict(d) = obj {
        for v in d.values() {
            consider(v);
            if let Val::Dict(d2) = v {
                for w in d2.values() {
                    consider(w);
                }
            }
        }
    }
    best
}

/// Occurrences of `d` outside double-quoted fields.
pub fn sep_count(line: &str, d: char) -> usize {
    let (mut n, mut quoted) = (0, false);
    for ch in line.chars() {
        if ch == '"' {
            quoted = !quoted;
        } else if ch == d && !quoted {
            n += 1;
        }
    }
    n
}

fn is_table(lines: &[&str]) -> bool {
    let sample: Vec<&str> = lines.iter().take(30).copied().filter(|l| !text::strip(l).is_empty()).collect();
    if sample.len() < 4 {
        return false;
    }
    static MS: OnceLock<Regex> = OnceLock::new();
    let ms = MS.get_or_init(|| Regex::new(r"\d:\d\d,\d{3}\b").unwrap());
    let no_ms: Vec<String> = sample.iter().map(|l| ms.replace_all(l, "").into_owned()).collect();
    for d in [',', '\t', ';', '|'] {
        let lines: Vec<&str> = if d == ',' { no_ms.iter().map(String::as_str).collect() } else { sample.clone() };
        let (count, same) = crate::formats::csv::usual_count(&lines, d);
        if count >= 1 && same as f64 >= 0.8 * lines.len() as f64 {
            return true;
        }
    }
    quoted_records(lines).is_some()
}

/// A CSV whose quoted fields hold line breaks (tweets, abstracts, descriptions): its lines do not have one count of
/// commas, its records do. The separator when the first records, read as CSV (quotes respected), have the header's
/// field count (at least 3), most of them do, and at least one record spans lines.
pub fn quoted_records(lines: &[&str]) -> Option<char> {
    let head: String = lines.iter().take(400).copied().collect::<Vec<_>>().join("\n");
    if !head.contains('"') {
        return None;
    }
    for d in [',', '\t', ';'] {
        let Ok(rows) = crate::formats::csv::read(&head, d) else { continue };
        let rows = &rows[..rows.len().saturating_sub(1)];
        let Some(width) = rows.first().map(Vec::len).filter(|w| *w >= 3) else { continue };
        let multi = rows.iter().any(|r| r.iter().any(|f| f.contains('\n')));
        let same = rows.iter().filter(|r| r.len() == width).count();
        if rows.len() >= 5 && multi && same * 10 >= rows.len() * 9 {
            return Some(d);
        }
    }
    None
}

/// The contents of a file with a number before every line (`cat -n`, a file-reading tool, a page viewer): the numbers
/// only go up, and what follows has no usual count of tabs. A tab-separated table with a counting first column is one
/// only when it has at least three columns.
pub fn numbered_file(text: &str) -> bool {
    static NUMBERED: OnceLock<Regex> = OnceLock::new();
    let numbered = NUMBERED.get_or_init(|| Regex::new(r"^ *L?([0-9]{1,7})(\t|\x{2192}|: |:$)").unwrap());
    let lines: Vec<&str> = text.split('\n').filter(|l| !text::strip(l).is_empty()).collect();
    let (mut last, mut found, mut rising) = (None, 0, 0);
    for c in lines.iter().filter_map(|l| numbered.captures(l)) {
        let number = c[1].parse::<usize>().unwrap_or(0);
        found += 1;
        rising += usize::from(last.is_none_or(|n| number == n + 1));
        last = Some(number);
    }
    if lines.len() < 8 || found * 10 < lines.len() * 8 || rising * 10 < found * 9 {
        return false;
    }
    let (tabs, usual) = crate::formats::csv::usual_count(&lines, '\t');
    !(tabs >= 2 && usual * 10 >= lines.len() * 9)
}

fn repetitive_starts(lines: &[&str]) -> f64 {
    let mut keys = Vec::new();
    for l in lines {
        let w = text::split_ws(l);
        if !w.is_empty() {
            let two = w.iter().take(2).copied().collect::<Vec<_>>().join(" ").to_lowercase();
            keys.push(res().mask.replace_all(&two, "#").into_owned());
        }
    }
    if keys.len() < 20 {
        return 0.0;
    }
    let mut c: HashMap<&str, usize> = HashMap::new();
    for k in &keys {
        *c.entry(k.as_str()).or_insert(0) += 1;
    }
    keys.iter().filter(|k| c[k.as_str()] >= 3).count() as f64 / keys.len() as f64
}

fn headings(lines: &[&str]) -> usize {
    let heading = |l: &str| {
        let title = l.trim_start_matches('#');
        (1..=6).contains(&(l.len() - title.len())) && title.starts_with(' ') && title.contains(char::is_alphabetic)
    };
    let blank = |i: Option<usize>| i.and_then(|i| lines.get(i)).is_none_or(|l| l.trim().is_empty());
    (0..lines.len()).filter(|&i| heading(lines[i]) && blank(i.checked_sub(1)) && blank(Some(i + 1))).count()
}

pub fn detect(text: &str) -> &'static str {
    if text.is_empty() || text::strip(text).is_empty() {
        return "empty";
    }
    if text::head(text, 2000).contains('\0') {
        return "binary";
    }
    let s = text::strip(text);
    if s.starts_with('[') || s.starts_with('{') {
        if let Ok(obj) = json::loads(s) {
            if is_doctree(&obj) {
                return "doctree";
            }
            let (n, size) = main_records(&obj);
            return if n >= 3 && size as f64 >= 0.5 * text::len(s) as f64 { "records" } else { "single" };
        }
    }
    let r = res();
    let head = text::head(s, 5000);
    if r.html_start.is_match(head) {
        return "html";
    }
    if r.diff.find_iter(s).count() >= 2 || numbered_file(s) || crate::detect::codeview::looks_like_source(s) {
        return "code";
    }
    if let Some(k) = crate::detect::structure::kind(s) {
        return if k == "markdown" { "prose" } else { "config" };
    }
    if r.html.is_match(head)
        && r.tag.find_iter(head).count() > 20
        && !is_table(&s.split('\n').take(400).collect::<Vec<_>>())
    {
        return "html";
    }
    let lines: Vec<&str> = s.split('\n').collect();
    let n = lines.len().max(1) as f64;
    if r.grep.find_iter(s).count() as f64 >= 0.5 * n {
        return "code";
    }
    if quoted_records(&lines).is_some() {
        return "table";
    }
    static OPENING: OnceLock<Regex> = OnceLock::new();
    let opening = OPENING.get_or_init(|| Regex::new(r"^\s*\[?(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}|\d{8}[-T ]?\d{2}:?\d{2}:?\d{2}|\d{2}:\d{2}:\d{2}|(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) +\d{1,2} \d{2}:\d{2}:\d{2}|(INFO|WARN|WARNING|ERROR|DEBUG|TRACE|NOTICE|FATAL)\b)").unwrap());
    let sample: Vec<&str> = lines.iter().copied().filter(|l| !text::strip(l).is_empty()).take(40).collect();
    let records = sample
        .iter()
        .filter(|l| {
            opening.is_match(l)
                && (text::split_ws(l).len() >= 5
                    || l.split('|').next_back().is_some_and(|m| text::split_ws(m).len() >= 2))
        })
        .count();
    if sample.len() >= 4 && records * 10 >= sample.len() * 8 {
        return "logs";
    }
    if is_table(&lines) && !r.code.is_match(&lines.iter().take(20).copied().collect::<Vec<_>>().join("\n")) {
        return "table";
    }
    let log_frac = r.log.find_iter(s).count() as f64 / n;
    let code_frac = r.code.find_iter(s).count() as f64 / n;
    let numbered = r.numbered.find_iter(s).count() as f64 / n;
    let words: Vec<usize> =
        lines.iter().filter(|l| !text::strip(l).is_empty()).map(|l| text::split_ws(l).len()).collect();
    let avg_words = words.iter().sum::<usize>() as f64 / words.len().max(1) as f64;
    let sentences = r.sentence.find_iter(s).count() as f64 / n;
    if numbered > 0.6 {
        return "code";
    }
    let links = lines.iter().filter(|l| l.contains("](")).count();
    if links >= 8 && links as f64 >= 0.05 * n || headings(&lines) >= 4 {
        return "prose";
    }
    if crate::formats::patterns::run_output().is_match(s) {
        return "logs";
    }
    if log_frac > 0.15 || (code_frac <= 0.25 && repetitive_starts(&lines) >= 0.5) {
        return "logs";
    }
    if code_frac > 0.25 {
        return "code";
    }
    if avg_words >= 8.0 || sentences > 0.3 {
        return "prose";
    }
    if code_frac > 0.1 {
        return "code";
    }
    if avg_words >= 4.0 {
        "prose"
    } else {
        "logs"
    }
}

#[cfg(test)]
mod tests {
    use super::{detect, numbered_file};

    #[test]
    fn a_file_read_with_line_numbers_is_not_a_table() {
        let source: String =
            (1..=60).map(|n| format!("{n:>6}\tlet value_{n} = read(path, {n}, true); // step {n}\n")).collect();
        assert!(numbered_file(&source));
        assert_eq!(detect(&source), "code");
        let table: String = (1..=60).map(|n| format!("{n}\tuser-{n}\t2026-12-{:02}\n", n % 28 + 1)).collect();
        assert!(!numbered_file(&table), "an id column that counts up, with two more columns, is a table");
        let gaps: String = (1..=60).map(|n| format!("{}\tuser-{n}\n", n * 7)).collect();
        assert!(!numbered_file(&gaps), "numbers that do not rise one by one are values");
    }

    #[test]
    fn a_web_page_with_links_is_prose_and_never_an_outline_of_code() {
        let page: String = (0..60)
            .map(|i| match i % 4 {
                0 => format!("## Section {i}: install (Linux and macOS)\n"),
                1 => format!("- [Release notes {i}](https://example.com/notes/{i})\n* `tool run {i}` (optional)\n"),
                2 => format!("Class {i} of settings (see [the guide](https://example.com/g/{i})) controls retries.\n"),
                _ => "def is a word used here (in Python, for instance): it names a function.\n\n".to_string(),
            })
            .collect();
        assert_eq!(detect(&page), "prose");
        assert!(!super::codeview::looks_like_source(&page));
    }

    #[test]
    fn a_page_that_opens_with_a_comment_is_html_and_a_text_with_headings_is_prose() {
        for before in ["<!--- managed by a tool.\n Do not edit --->\n", "<?xml version=\"1.0\"?>\n<!-- a -->\n", ""] {
            let page = format!("{before}<!doctype html>\n<html class=\"no-js\">\n<head></head><body>one</body></html>");
            assert_eq!(detect(&page), "html", "{before}");
        }
        assert_ne!(detect("<!-- settings -->\n<project>\n<a>1</a>\n</project>\n"), "html");
        let mut doc = String::new();
        for i in 0..8 {
            doc.push_str(&format!("## Part {i}\n\n- errors in this\n- errors in that\n- warning: old\n- failed\n\n"));
        }
        assert_eq!(detect(&doc), "prose");
        let script: String = (0..30).map(|i| format!("# step {i}\nWARN retry {i}\n\nERROR gave up {i}\n")).collect();
        assert_eq!(detect(&script), "logs");
    }

    #[test]
    fn a_failing_test_run_is_a_log_even_when_it_prints_source() {
        let mut run =
            String::from("=================================== FAILURES ===================================\n");
        for i in 0..20 {
            run.push_str(&format!(
                "____ test_case_{i} ____\n\n    def test_case_{i}():\n        value = compute({i})\n>       assert value == {i}\nE       assert 0 == {i}\n\ntests/test_a.py:{i}: AssertionError\n"
            ));
        }
        assert_eq!(detect(&run), "logs");
        assert!(!super::codeview::looks_like_source(&run));
        assert!(super::structure::kind(&run).is_none());
    }

    #[test]
    fn a_diff_is_never_read_as_a_config_file_or_a_table() {
        let mut diff = String::new();
        for i in 0..12 {
            diff.push_str(&format!(
                "diff --git a/c{i}.yml b/c{i}.yml\nindex 1111111..2222222 100644\n--- a/c{i}.yml\n+++ b/c{i}.yml\n@@ -1,3 +1,3 @@\n name: app\n-port: {i}\n+port: 9{i}\n debug: false\n"
            ));
        }
        assert_eq!(detect(&diff), "code");
    }

    #[test]
    fn repeated_labels_are_a_log_but_several_yaml_documents_are_a_config() {
        let log: String = (0..40).map(|i| format!("LOG: request {i} took {i} ms\nWARN: slow disk {i}\n")).collect();
        assert_ne!(super::structure::kind(&log), Some("yaml"));
        let docs: String = (0..12)
            .map(|i| format!("---\napiVersion: v1\nkind: Service\nmetadata:\n  name: s{i}\nspec:\n  port: {i}\n"))
            .collect();
        assert_eq!(super::structure::kind(&docs), Some("yaml"));
    }
}
