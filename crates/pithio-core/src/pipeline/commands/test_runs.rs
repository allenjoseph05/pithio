use super::{pytest_start_re, tap_ok_re};
use crate::formats::text;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

re!(cargo_ok_re, r"^test .+ \.\.\. ok$");

re!(tap_directive_re, r"(?i)# *(SKIP|TODO)");

re!(pytest_passed_re, r"^[^ ]+::[^ ].* PASSED( +\[ *[0-9]+%\])?$");

re!(pytest_plugin_re, r"^(cachedir: |plugins: |benchmark: [0-9]|hypothesis profile |asyncio: mode=)");

re!(pytest_percent_re, r"[ \t]{3,}(\[ *[0-9]+%\]|[0-9]+% [█▏▎▍▌▋▊▉]+)[ \t]*$");

re!(go_record_re, r"^[ \t]*(--- (PASS|FAIL|SKIP): |=== (RUN|PAUSE|CONT|NAME) +)(\S+)");

re!(go_pass_re, r"^[ \t]*--- PASS: (\S+) \([0-9.]+s\)$");

re!(go_run_re, r"^=== (RUN|PAUSE|CONT|NAME) +(\S+)$");

re!(go_fail_re, r"^[ \t]*--- FAIL: (\S+)");

re!(jest_suite_re, r"^(PASS|FAIL) +\S");

re!(jest_summary_re, r"^Tests: +[0-9]");

re!(jest_pass_re, r"^PASS +\S");

re!(vitest_summary_re, r"^[ \t]*(Test Files|Tests) +[0-9]+ (passed|failed)");

re!(nodetest_summary_re, r"^ℹ (tests|pass|fail) [0-9]+$");

re!(check_pass_re, r"^[ \t]*(✓|✔|√) \S");

re!(phpunit_banner_re, r"^PHPUnit [0-9]+\.[0-9]+");

re!(phpunit_summary_re, r"(Tests: [0-9]+, Assertions: [0-9]+|^OK \([0-9]+ tests?)");

re!(phpunit_dots_re, r"^\.+ +[0-9]+ / [0-9]+ \( *[0-9]+%\)$");

re!(rspec_summary_re, r"^[0-9]+ examples?, [0-9]+ failures?");

re!(rspec_dots_re, r"^[.*]+$");

re!(rspec_marked_re, r"\((FAILED - [0-9]+|PENDING: .*)\)\s*$");

re!(ctest_project_re, r"^Test project ");

re!(ctest_result_re, r"^[ \t]*[0-9]+/[0-9]+ Test +#[0-9]+: ");

re!(ctest_start_re, r"^[ \t]*Start +[0-9]+: \S+$");

re!(ctest_pass_re, r"^[ \t]*[0-9]+/[0-9]+ Test +#[0-9]+: \S+ \.* *Passed +[0-9.]+ sec$");

pub(super) fn runner(lines: &[&str]) -> Option<&'static str> {
    if lines.iter().filter(|l| go_record_re().is_match(l)).count() >= 3 {
        return Some("go");
    }
    if lines.iter().any(|l| jest_summary_re().is_match(l)) && lines.iter().any(|l| jest_suite_re().is_match(l)) {
        return Some("jest");
    }
    if lines.iter().any(|l| vitest_summary_re().is_match(l) || nodetest_summary_re().is_match(l))
        && lines.iter().any(|l| check_pass_re().is_match(l))
    {
        return Some("vitest");
    }
    if lines.iter().any(|l| ctest_project_re().is_match(l)) && lines.iter().any(|l| ctest_result_re().is_match(l)) {
        return Some("ctest");
    }
    if lines.iter().any(|l| phpunit_banner_re().is_match(l)) && lines.iter().any(|l| phpunit_summary_re().is_match(l)) {
        return Some("phpunit");
    }
    if lines.iter().any(|l| rspec_summary_re().is_match(l)) && lines.iter().any(|l| l.starts_with("Finished in ")) {
        return Some("rspec");
    }
    None
}

fn rspec_passing_leaves(lines: &[&str]) -> HashSet<usize> {
    let end = lines
        .iter()
        .position(|l| {
            *l == "Failures:"
                || *l == "Pending: (Failures listed here are expected and do not affect your suite's status)"
                || l.starts_with("Finished in ")
        })
        .unwrap_or(lines.len());
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut out = HashSet::new();
    for i in 0..end {
        let l = lines[i];
        if l.trim().is_empty() || indent(l) == 0 || rspec_marked_re().is_match(l) {
            continue;
        }
        let next = lines[i + 1..end].iter().find(|x| !x.trim().is_empty());
        if next.is_none_or(|n| indent(n) <= indent(l)) {
            out.insert(i);
        }
    }
    out
}

const WORTH_A_SENTENCE: usize = 160;

fn pytest_plugin_lines(lines: &[&str]) -> HashSet<usize> {
    let mut out = HashSet::new();
    let mut starting = false;
    for (i, l) in lines.iter().enumerate() {
        if pytest_start_re().is_match(l) {
            starting = true;
        } else if l.trim().is_empty() || l.starts_with("collect") {
            starting = false;
        } else if starting && pytest_plugin_re().is_match(l) {
            out.insert(i);
        }
    }
    if out.iter().map(|&i| lines[i].len()).sum::<usize>() < WORTH_A_SENTENCE {
        out.clear();
    }
    out
}

pub(crate) fn without_percent_padding(line: &str) -> Option<String> {
    pytest_percent_re().captures(line).map(|c| format!("{}  {}", &line[..c.get(0).unwrap().start()], &c[1]))
}

pub(super) const ALL_SHOWN: &str = "failures, errors, skips, output and summaries kept in full";

/// Drop only the one-line records of passing tests; keep failures, errors, skips, output and summaries verbatim.
pub fn tests(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let which = runner(&lines);
    let failed: HashSet<&str> = if which == Some("go") {
        lines.iter().filter_map(|l| go_fail_re().captures(l).map(|c| c.get(1).unwrap().as_str())).collect()
    } else {
        HashSet::new()
    };
    let leaves = if which == Some("rspec") { rspec_passing_leaves(&lines) } else { HashSet::new() };
    let leaves = if leaves.len() >= 10 { leaves } else { HashSet::new() };
    let pytest = which.is_none() && lines.iter().any(|l| pytest_start_re().is_match(l));
    let plugins = if pytest { pytest_plugin_lines(&lines) } else { HashSet::new() };
    let mut out: Vec<&str> = Vec::new();
    let (mut passed, mut markers) = (0usize, 0usize);
    for (idx, &l) in lines.iter().enumerate() {
        if plugins.contains(&idx) {
            continue;
        }
        let pass = cargo_ok_re().is_match(l)
            || pytest_passed_re().is_match(l)
            || tap_pass(l)
            || match which {
                Some("go") => go_pass_re().is_match(l),
                Some("jest") => jest_pass_re().is_match(l) || check_pass_re().is_match(l),
                Some("vitest") => check_pass_re().is_match(l),
                Some("ctest") => ctest_pass_re().is_match(l),
                Some("phpunit") => check_pass_re().is_match(l) || phpunit_dots_re().is_match(l),
                Some("rspec") => leaves.contains(&idx) || rspec_dots_re().is_match(l),
                _ => false,
            };
        if pass {
            passed += 1;
            continue;
        }
        let marker = match which {
            Some("go") => go_run_re().captures(l).is_some_and(|c| !failed.contains(c.get(2).unwrap().as_str())),
            Some("ctest") => ctest_start_re().is_match(l),
            _ => false,
        };
        if marker {
            markers += 1;
            continue;
        }
        out.push(l);
    }
    let (mut repeats, mut similar) = (0usize, 0usize);
    let mut out: Vec<String> = out.iter().map(|s| s.to_string()).collect();
    if which == Some("go") {
        let mut res: Vec<String> = Vec::new();
        let mut i = 0;
        while i < out.len() {
            if !go_fail_re().is_match(&out[i]) {
                res.push(out[i].clone());
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < out.len() && out[j].starts_with([' ', '\t']) && !go_record_re().is_match(&out[j]) {
                j += 1;
            }
            let mut count: HashMap<&str, usize> = HashMap::new();
            for l in &out[i + 1..j] {
                *count.entry(l.as_str()).or_default() += 1;
            }
            res.push(out[i].clone());
            let mut shown: HashSet<&str> = HashSet::new();
            let mut block: Vec<String> = Vec::new();
            for l in &out[i + 1..j] {
                let n = count[l.as_str()];
                if n >= 3 {
                    if shown.insert(l.as_str()) {
                        block.push(format!("{l}  [same line {n} times in this test]"));
                    } else {
                        repeats += 1;
                    }
                } else {
                    block.push(l.clone());
                }
            }
            res.extend(block);
            i = j;
        }
        let (folded, n) = fold_same_shape(res);
        similar = n;
        out = folded;
    }
    if passed == 0 && repeats == 0 && similar == 0 && !pytest {
        return None;
    }
    let (mut squeezed, mut unpadded) = (0usize, 0usize);
    let out: Vec<String> = out
        .into_iter()
        .map(|l| match squeeze_rule(&l) {
            Some(s) => {
                squeezed += 1;
                s
            }
            None => match without_percent_padding(&l).filter(|_| pytest) {
                Some(s) => {
                    unpadded += 1;
                    s
                }
                None => l,
            },
        })
        .collect();
    if passed == 0 && repeats == 0 && similar == 0 && squeezed == 0 && unpadded == 0 && plugins.is_empty() {
        return None;
    }
    let what = match which {
        Some("go") => "'--- PASS' lines, and the '=== RUN/PAUSE/CONT' lines of tests that did not fail",
        Some("jest") => "'PASS <file>' and '✓' lines",
        Some("vitest") => "'✓' / '✔' lines",
        Some("ctest") => "'Passed' result lines and 'Start' lines",
        Some("phpunit") => "testdox '✔' lines and progress lines made only of dots",
        Some("rspec") => "passing example lines, and progress lines made only of dots / stars",
        _ => "'ok'/'PASSED' lines",
    };
    let extra = if markers > 0 { format!(", {}", text::count(markers, "start marker")) } else { String::new() };
    let mut note = if passed > 0 {
        format!(
            "{} not listed{extra} ({what} removed); failures, errors, skips, output and summaries kept in full",
            text::count(passed, "passing test")
        )
    } else {
        ALL_SHOWN.to_string()
    };
    if repeats > 0 {
        note.push_str(&format!(
            "; {} of a line already shown in the same failing test removed (each shown once with its count)",
            text::count(repeats, "repeat")
        ));
    }
    if similar > 0 {
        note = note.replace(ALL_SHOWN, "every failure line, error, skip and summary kept");
        note.push_str(&format!(
            "; {similar} lines of a failing test that repeat the line before them with other numbers removed \
(the first {SHAPE_KEEP_HEAD} and last {SHAPE_KEEP_TAIL} of each run kept; search the original to read them)"
        ));
    }
    if !plugins.is_empty() {
        note.push_str(&format!(
            "; {} on plugins, their settings and the cache left out",
            text::count(plugins.len(), "start-up line")
        ));
    }
    if unpadded > 0 {
        note.push_str("; padding before the progress percentage removed");
    }
    if squeezed > 0 {
        note.push_str(&format!(
            "; {} (runs of one character such as '=====') shortened to 10 characters",
            text::count(squeezed, "separator line")
        ));
    }
    Some((out.join("\n"), note))
}

pub(crate) fn squeeze_rule(line: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"^(=+|-+|_+|\*+|~+|#+)( .* (=+|-+|_+|\*+|~+|#+))?$").unwrap());
    let c = r.captures(line.trim_end())?;
    let lead = c.get(1)?.as_str();
    let trail = c.get(3).map(|m| m.as_str());
    if lead.len() < 20 && trail.is_none_or(|t| t.len() < 20) {
        return None;
    }
    let cut = |run: &str| run.chars().take(10).collect::<String>();
    let body = c.get(2).map_or(String::new(), |m| {
        let inner = m.as_str();
        let t = trail.unwrap_or("");
        format!("{}{}", &inner[..inner.len() - t.len()], cut(t))
    });
    Some(format!("{}{body}", cut(lead)))
}

const SHAPE_RUN: usize = 12;

const SHAPE_KEEP_HEAD: usize = 5;

const SHAPE_KEEP_TAIL: usize = 2;

fn shape(line: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}|0x[0-9A-Fa-f]+|[0-9A-Fa-f]*\d[0-9A-Fa-f]*")
            .unwrap()
    });
    re.replace_all(line, |c: &regex::Captures| {
        let m = c.get(0).unwrap().as_str();
        if m.len() >= 8 && m.chars().any(|ch| ch.is_ascii_alphabetic()) || m.contains('-') || m.starts_with("0x") {
            m.to_string()
        } else if m.chars().all(|ch| ch.is_ascii_digit()) {
            "#".to_string()
        } else {
            m.to_string()
        }
    })
    .into_owned()
}

fn fold_same_shape(lines: Vec<String>) -> (Vec<String>, usize) {
    let mut out = Vec::with_capacity(lines.len());
    let mut removed = 0;
    let mut i = 0;
    while i < lines.len() {
        let s = shape(&lines[i]);
        let mut j = i + 1;
        while j < lines.len() && shape(&lines[j]) == s {
            j += 1;
        }
        let n = j - i;
        if n >= SHAPE_RUN && !s.trim().is_empty() {
            let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
            out.extend(lines[i..i + SHAPE_KEEP_HEAD].iter().cloned());
            let cut = n - SHAPE_KEEP_HEAD - SHAPE_KEEP_TAIL;
            out.push(format!(
                "{indent}[... {} like the ones above, with other numbers]",
                text::count(cut, "more line")
            ));
            out.extend(lines[j - SHAPE_KEEP_TAIL..j].iter().cloned());
            removed += cut;
        } else {
            out.extend(lines[i..j].iter().cloned());
        }
        i = j;
    }
    (out, removed)
}

fn tap_pass(l: &str) -> bool {
    tap_ok_re().is_match(l) && !tap_directive_re().is_match(l)
}
