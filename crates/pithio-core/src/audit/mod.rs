//! `pithio audit`: checks, on the user's own stored outputs, that shortening kept what it promises to keep.
//!
//! For every shortened output whose original is still stored:
//! 1. **Answer lines kept.** Every line of the original that can carry an answer (error and failure words,
//!    assertions, `file:line` locations, stack frames) appears verbatim in the text the agent was given, unless the
//!    output's note declares that kind of line removed (passing tests, unchanged diff context, older commit bodies).
//!    Routes that re-render instead of deleting lines (JSON to tables, HTML to Markdown) are checked by 2 instead.
//! 2. **Tables decode exactly.** Where JSON was turned into compact tables, the tables decode back to exactly the
//!    same data.
//! 3. **Same input, same output.** Shortening the original again gives identical bytes.
//! 4. **Original intact.** The stored original still matches its handle (the handle is its SHA-256).
//!
//! The answer-line rule is the one the project's own test suite runs on every corpus it measures.

use crate::formats::{json, repeats};
use crate::pipeline::{self, Settings};
use crate::store::Store;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

const LONG: usize = 2000;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).unwrap())
        }
    };
}

pub mod contract;
pub mod numbered;

re!(ansi, r"(?:\x1b|\^\[)\[[0-9;?]*[ -/]*[@-~]");
re!(
    must,
    concat!(
        r"(?i)\b(fail(ed|ure|s)?|error|exception|traceback|panic(ked)?|fatal|denied|refused|timed? ?out)\b",
        r"|\bassert",
        r"|^\s*--> \S",
        r#"|^\s*File "[^"]+", line [0-9]+"#,
        r"|^\s+at \S",
        r"|^\s+[0-9]+: \S",
        r#"|[^\s:"'()<>]{1,200}\.[A-Za-z]{1,5}:[0-9]+"#
    )
);
re!(half_code, r"(?:\x1b|\^(?:\[|$))(?:\[[0-9;?]*)?$");
re!(match_index, r"^(\S.*) \(([0-9]+)\): ([0-9]+(?:[-,][0-9]+)*)$");
re!(unlisted, r"(?m)^\[… ([0-9]+) more files? with ([0-9]+) match(?:es)? NOT listed\]$");
re!(search_match, r"^((?:[A-Za-z]:)?[^:]+):([0-9]+):");
re!(repeated, r"  \[(repeated [0-9]+ times|same line [0-9]+ times in this test)\]$");
re!(ci_prefix, r"(?m)^(?:[^\t\n]+\t[^\t\n]+\t)?\x{feff}?(?:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ?)?");
re!(
    plumbing,
    concat!(
        r"^\s+at (java\.base/(jdk\.internal\.reflect\.|java\.lang\.reflect\.Method\.invoke|java\.util\.(ArrayList\.forEach|stream\.|",
        r"Spliterators?\.|Iterator\.forEachRemaining|concurrent\.)|java\.lang\.Thread\.run)|(org\.junit\.platform|org\.junit\.jupiter\.engine|",
        r"org\.apache\.maven\.surefire|org\.gradle\.api\.internal\.tasks\.testing|org\.gradle\.internal\.(dispatch|remote|concurrent|actor)|",
        r"worker\.org\.gradle)\.|jdk\.internal\.reflect\.|sun\.reflect\.|System\.Reflection\.(MethodBaseInvoker|RuntimeMethodInfo)|",
        r"System\.RuntimeMethodHandle\.|Xunit\.(Sdk|v3)\.)"
    )
);
re!(
    build_declared,
    r"^\s+- Downloading \S+ \(\S+\)$|^\[INFO\] |(?i:progress: (resolved|downloaded|reused|added) [0-9])"
);
re!(digits, r"[0-9]+");
re!(rspec_summary, r"^[0-9]+ examples?, [0-9]+ failures?");
re!(rspec_mark, r"\((FAILED - [0-9]+|PENDING: .*)\)\s*$");

fn declared(route: &str) -> Option<&'static Regex> {
    macro_rules! once {
        ($pat:expr) => {{
            static R: OnceLock<Regex> = OnceLock::new();
            Some(R.get_or_init(|| Regex::new($pat).unwrap()))
        }};
    }
    match route {
        "command(tests)" => once!(concat!(
            r"^\s*(ok [0-9]+\b|test .* \.\.\. ok$|\S+::\S.* PASSED|--- PASS: |=== (RUN|PAUSE|CONT|NAME) ",
            r"|(cachedir|plugins|benchmark): |hypothesis profile |asyncio: mode=",
            r"|PASS +\S|(✓|✔|√) \S|Start +[0-9]+: |[0-9]+/[0-9]+ Test +#[0-9]+: .* Passed )"
        )),
        "command(gitlog)" => once!(r"^    |^ \S.* \| +[0-9]+ [+-]+$"),
        "command(diff)" => once!(r"^ |^@@ |^(---|\+\+\+) "),
        "command(gradle)" => once!(r"^(> Task :\S+( (UP-TO-DATE|NO-SOURCE|SKIPPED|FROM-CACHE))?$| - |> )"),
        "command(terraform)" => once!(
            r"^(\S+: (Creating|Destroying|Modifying|Reading|Still \w+)\.\.\.|\s+[+~-] |\s+}|\s+\]|  # \S+ (will|must) be )"
        ),
        "command(docker-build)" => once!(r"^#[0-9]+ ([0-9]+\.[0-9]+ |sha256:|extracting sha256:)"),
        "logs-collapsed" => once!(r"^Downloading from \S+: \S+$"),
        "command(diagnostics)" => once!(r"^\s*(\||=|[0-9]+ (\||~|\+|-)|--> )"),
        _ => None,
    }
}

const RENDERED: [&str; 11] = [
    "shaped",
    "lossless",
    "table",
    "html",
    "doctree",
    "command(tree)",
    "prose",
    "command(a11y)",
    "command(paths)",
    "command(psql)",
    "search-grouped",
];

fn rspec_passing(text: &str) -> HashSet<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if !lines.iter().any(|l| rspec_summary().is_match(l)) {
        return HashSet::new();
    }
    let end = lines
        .iter()
        .position(|l| {
            *l == "Failures:" || l.starts_with("Finished in ") || l.starts_with("Pending: (Failures listed here")
        })
        .unwrap_or(lines.len());
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut out = HashSet::new();
    for i in 0..end {
        let l = lines[i];
        if l.trim().is_empty() || indent(l) == 0 || rspec_mark().is_match(l) {
            continue;
        }
        let next = lines[i + 1..end].iter().find(|x| !x.trim().is_empty());
        if next.is_none_or(|n| indent(n) <= indent(l)) {
            out.insert(l.trim_end().to_string());
        }
    }
    if out.len() >= 10 {
        out
    } else {
        HashSet::new()
    }
}

fn numbered_line(line: &str) -> Option<(&str, &str)> {
    let (number, text) = line.split_once(": ")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((number, text))
}

const CUT_AT: usize = 80;

fn listed_matches(shown: &str) -> HashSet<(String, usize)> {
    let mut listed = HashSet::new();
    for c in shown.lines().filter_map(|l| match_index().captures(l)) {
        let mut lines = Vec::new();
        for part in c[3].split(',') {
            let (from, to) = part.split_once('-').unwrap_or((part, part));
            let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) else { continue };
            lines.extend(from..=to.min(from + 100_000));
        }
        if c[2].parse() == Ok(lines.len()) {
            listed.extend(lines.into_iter().map(|n| (c[1].to_string(), n)));
        }
    }
    listed
}

fn line_evidence(shown: &str, original: &[&str], numbered: bool) -> (HashSet<String>, HashSet<String>) {
    let mut verbatim = HashSet::new();
    let mut checked = HashSet::new();
    for line in shown.split('\n').map(|l| l.trim_end()) {
        let prefix = if numbered { numbered_line(line) } else { None };
        let Some((number, text)) = prefix else {
            verbatim.insert(repeated().replace(line, "").into_owned());
            continue;
        };
        let at = number.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let Some(source) = at.and_then(|i| original.get(i).copied()) else { continue };
        let cut = text.strip_suffix('…').filter(|start| start.chars().count() >= CUT_AT);
        if source == text || cut.is_some_and(|start| source.starts_with(&*half_code().replace(start, ""))) {
            checked.insert(source.to_string());
        }
    }
    (verbatim, checked)
}

/// The answer-line check of one output.
#[derive(Debug, Clone, PartialEq)]
pub struct Lines {
    /// Answer lines in the original.
    pub checked: usize,
    /// Those not in the shortened text and not of a kind its note declares removed (expected: none).
    pub missing: Vec<String>,
}

/// Check 1 for an original, the text the agent was given and the route that produced it (the method in the savings
/// log). None when the route re-renders, so a verbatim line check does not apply.
pub fn answer_lines(original: &str, shown: &str, method: &str) -> Option<Lines> {
    let mut method = method.to_string();
    for tag in ["+kept-secret-lines", "+unstored"] {
        if let Some(i) = method.find(tag) {
            method.truncate(i);
        }
    }
    let mut text = original.to_string();
    let (mut frames, mut build, mut ci) = (false, false, false);
    loop {
        if let Some(rest) = method.strip_prefix("preamble+") {
            method = rest.into();
        } else if let Some(rest) = method.strip_prefix("build+") {
            method = rest.into();
            build = true;
        } else if let Some(rest) = method.strip_prefix("ci+") {
            method = rest.into();
            text = ci_prefix().replace_all(&text, "").into_owned();
            ci = true;
        } else if let Some(rest) = method.strip_prefix("cr+") {
            method = rest.into();
            if let Some(r) = pipeline::render_cr(&text) {
                text = r;
            }
        } else if let Some(rest) = method.strip_prefix("crlf+") {
            method = rest.into();
            text = text.replace("\r\n", "\n");
        } else if let Some(rest) = method.strip_prefix("ndjson+") {
            method = rest.into();
        } else if let Some(rest) = method.strip_prefix("frames+") {
            method = rest.into();
            frames = true;
        } else {
            break;
        }
    }
    let route =
        if method.starts_with("command") { method.clone() } else { method.split('(').next().unwrap_or("").to_string() };
    if route.is_empty() || RENDERED.iter().any(|r| route.starts_with(r)) {
        return None;
    }
    let shown = ansi().replace_all(shown, "");
    let plain = ansi().replace_all(&text, "").into_owned();
    let original: Vec<&str> = plain.split('\n').map(|l| l.trim_end()).collect();
    let (out_lines, numbered) = line_evidence(&shown, &original, route == "logs-digest");
    let outline = matches!(route.as_str(), "code-outline" | "config-outline");
    let mut must: Vec<String> = plain
        .split('\n')
        .filter(|l| !outline || crate::formats::patterns::run_output().is_match(l))
        .filter(|l| !l.trim().is_empty() && l.chars().count() <= LONG && must().is_match(l))
        .map(|l| l.trim_end().to_string())
        .collect();
    must.sort();
    must.dedup();
    let allowed = declared(&route);
    let mut missing: Vec<String> = must
        .iter()
        .filter(|l| !out_lines.contains(*l) && !numbered.contains(*l) && !allowed.is_some_and(|a| a.is_match(l)))
        .cloned()
        .collect();
    if build {
        missing.retain(|l| !build_declared().is_match(l));
    }
    if route == "command(tests)" && !missing.is_empty() {
        let passing = rspec_passing(&plain);
        let shortened = |l: &str| pipeline::squeeze_rule(l).or_else(|| pipeline::without_percent_padding(l));
        missing.retain(|l| !passing.contains(l) && !shortened(l).is_some_and(|s| out_lines.contains(s.trim_end())));
    }
    if route == "logs-digest" && !missing.is_empty() {
        missing.retain(|l| !numbered::declared_by_digest(l, &shown, &numbered, &original));
    }
    if frames && !missing.is_empty() {
        let stripped: HashSet<&str> = out_lines.iter().map(|x| x.trim()).collect();
        missing.retain(|l| !plumbing().is_match(l) && !stripped.contains(l.trim()));
    }
    if route == "logs-collapsed" && !missing.is_empty() {
        let kinds: HashSet<String> = out_lines.iter().filter_map(|l| repeats::key(l, ci)).collect();
        missing.retain(|l| repeats::key(l, ci).is_none_or(|k| !kinds.contains(&k)));
    }
    if route == crate::hook::seen::METHOD && !missing.is_empty() {
        let body = shown.rsplit_once("\n[pithio:").map_or("", |(b, _)| b);
        let named: HashSet<&str> =
            crate::hook::seen::left_out(&plain, body).unwrap_or_default().iter().map(|l| l.trim_end()).collect();
        missing.retain(|l| !named.contains(l.as_str()));
    }
    if route == "search-focused" && !missing.is_empty() {
        let listed = listed_matches(&shown);
        let files: HashSet<&str> = listed.iter().map(|(f, _)| f.as_str()).collect();
        let others = || {
            let hidden = plain.lines().filter(|l| !out_lines.contains(l.trim_end()));
            hidden.filter_map(|l| search_match().captures(l)).filter(|c| !files.contains(&c[1]))
        };
        let left: HashSet<String> = others().map(|c| c[1].to_string()).collect();
        let said = unlisted().captures(&shown);
        if said.is_some_and(|c| c[1] == left.len().to_string() && c[2] == others().count().to_string()) {
            missing.retain(|l| search_match().captures(l).is_none_or(|c| !left.contains(&c[1])));
        }
        missing.retain(|l| {
            search_match()
                .captures(l)
                .is_none_or(|c| c[2].parse::<usize>().map_or(true, |line| !listed.contains(&(c[1].to_string(), line))))
        });
    }
    if shown.contains(" like the ones above, with other numbers]") && !missing.is_empty() {
        let masked: HashSet<String> = out_lines.iter().map(|l| digits().replace_all(l, "#").into_owned()).collect();
        missing.retain(|l| !masked.contains(digits().replace_all(l, "#").as_ref()));
    }
    Some(Lines { checked: must.len(), missing })
}

/// Check 2: where the route turned JSON into tables, whether they decode back to exactly the same data. None when
/// the output was not JSON shown as tables.
pub fn tables_exact(original: &str, method: &str) -> Option<bool> {
    let lossless = method.starts_with("lossless");
    if !lossless && !method.starts_with("shaped") {
        return None;
    }
    let obj = json::loads(crate::formats::text::strip(original)).ok()?;
    if lossless {
        return Some(crate::formats::tabula::round_trips(&obj));
    }
    let mut removed = crate::pipeline::shape::Removed::default();
    let shaped = crate::pipeline::shape::shape(&obj, &mut removed).ok()?;
    Some(crate::formats::tabula::round_trips(&shaped))
}

/// Check 3: shortening `original` twice (in a scratch store) gives identical bytes.
pub fn same_output(original: &str, settings: &Settings) -> bool {
    let Ok(dir) = tempfile::tempdir() else { return false };
    let Ok(store) = Store::new(dir.path()) else { return false };
    let a = pipeline::process(original, &store, settings, None).map(|o| o.text);
    let b = pipeline::process(original, &store, settings, None).map(|o| o.text);
    matches!((a, b), (Ok(x), Ok(y)) if x == y)
}

/// All checks of one stored output.
#[derive(Debug, Clone)]
pub struct Report {
    pub contract: contract::Contract,
    pub handle: String,
    /// The stored original still matches its handle.
    pub intact: bool,
    pub lines: Option<Lines>,
    pub tables: Option<bool>,
    pub same_output: bool,
    /// The text the agent was given was kept (outputs shortened before it was kept are checked on a fresh
    /// shortening instead).
    pub shown_kept: bool,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.contract.unchecked.is_none() && !self.failed()
    }

    /// Something is wrong, as opposed to not checked.
    pub fn failed(&self) -> bool {
        !(self.contract.failure.is_none()
            && self.intact
            && self.same_output
            && self.tables != Some(false)
            && self.lines.as_ref().is_none_or(|l| l.missing.is_empty()))
    }
}

/// Audit the stored output `handle`, shortened by `method` (from the savings log). None if it is no longer stored.
pub fn audit(store: &Store, handle: &str, method: &str, settings: &Settings) -> Option<Report> {
    let original = store.original_text(handle)?;
    let intact = Store::handle(&original) == handle;
    let (shown, method, shown_kept) = match store.shown(handle) {
        Some(s) => (s, method.to_string(), true),
        None => {
            let Ok(dir) = tempfile::tempdir() else { return None };
            let scratch = Store::new(dir.path()).ok()?;
            let o = pipeline::process(&original, &scratch, settings, None).ok()?;
            (o.text, o.method, false)
        }
    };
    Some(Report {
        contract: if shown_kept {
            contract::check(&original, &shown, &method, handle)
        } else {
            let why = "the text the agent was given was not kept (it held a secret, or an earlier version wrote it); only a new shortening of the original was checked";
            contract::Contract { level: 0, declared_formatting: false, failure: None, unchecked: Some(why) }
        },
        handle: handle.into(),
        intact,
        lines: answer_lines(&original, &shown, &method),
        tables: tables_exact(&original, &method),
        same_output: same_output(&original, settings),
        shown_kept,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_run() -> String {
        let mut t = String::new();
        for i in 0..80 {
            t.push_str(&format!("test tests::case_{i} ... ok\n"));
        }
        t.push_str("test tests::parses_dates ... FAILED\n\nfailures:\n\n---- tests::parses_dates stdout ----\n");
        t.push_str("thread 'tests::parses_dates' panicked at src/date.rs:41:9:\nassertion `left == right` failed\n");
        t.push_str("\ntest result: FAILED. 80 passed; 1 failed; 0 ignored\n");
        t
    }

    #[test]
    fn a_shortened_test_run_keeps_every_answer_line() {
        let text = test_run();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let o = pipeline::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(o.tokens_out < o.tokens_in, "{}", o.method);
        let l = answer_lines(&text, &o.text, &o.method).expect("a text route");
        assert!(l.checked >= 4 && l.missing.is_empty(), "{l:?}");
    }

    #[test]
    fn a_cut_line_counts_only_as_the_start_of_its_own_line() {
        let long = format!("ERROR read {}", "configuration ".repeat(20));
        let original = format!("start\n{long}\ndone");
        let cut: String = long.chars().take(160).collect();
        let missing = |shown: &str| answer_lines(&original, shown, "logs-digest").unwrap().missing.len();
        assert_eq!(missing(&format!("1: start\n2: {cut}…")), 0);
        assert_eq!(missing(&format!("1: start\n3: {cut}…")), 1);
        assert_eq!(missing(&format!("1: start\n2: {}…", cut.replace("read", "send"))), 1);
        assert_eq!(missing("1: start\n2: ERROR read…"), 1);
    }

    #[test]
    fn a_search_match_counts_when_its_file_and_line_are_listed() {
        let original = "src\\a.js:12:  throw new Error('x')\nsrc\\a.js:14:  log(error)\nsrc\\b.js:3:  error = 1";
        let missing = |shown: &str| answer_lines(original, shown, "search-focused").unwrap().missing.len();
        assert_eq!(missing("src\\a.js (2): 12,14\nsrc\\b.js (1): 3"), 0);
        assert_eq!(missing("src\\a.js (3): 12-14\nsrc\\b.js (1): 3"), 0);
        assert_eq!(missing("src\\a.js (1): 12\nsrc\\b.js (1): 3"), 1);
        assert_eq!(missing("src\\a.js (9): 12,14\nsrc\\b.js (1): 3"), 2);
    }

    #[test]
    fn an_error_folded_into_another_error_is_reported() {
        let original = "10:00:01 ERROR batch 1 failed\n10:00:02 ERROR batch 2 failed\n10:00:09 ERROR batch 1 failed";
        let l = answer_lines(original, "10:00:01 ERROR batch 1 failed", "logs-collapsed(lossy)").unwrap();
        assert_eq!(l.missing, ["10:00:02 ERROR batch 2 failed"]);
    }

    #[test]
    fn a_dropped_failure_line_is_reported() {
        let text = test_run();
        let shown = text.lines().filter(|l| !l.contains("panicked")).collect::<Vec<_>>().join("\n");
        let l = answer_lines(&text, &shown, "command(tests)").unwrap();
        assert_eq!(l.missing, ["thread 'tests::parses_dates' panicked at src/date.rs:41:9:"]);
        let shown = text.lines().filter(|l| !l.ends_with("... ok")).collect::<Vec<_>>().join("\n");
        assert!(answer_lines(&text, &shown, "command(tests)").unwrap().missing.is_empty());
    }

    #[test]
    fn a_numbers_only_fold_in_a_test_run_is_a_declared_cut() {
        let original = "--- FAIL: TestX
    a_test.go:9: version 15
    a_test.go:9: version 14
    a_test.go:9: version 13
FAIL";
        let shown = "--- FAIL: TestX
    a_test.go:9: version 14
    [... 1 more lines like the ones above, with other numbers]
    a_test.go:9: version 13
FAIL";
        assert!(answer_lines(original, shown, "command(tests)").unwrap().missing.is_empty());
        let dropped = "--- FAIL: TestX
    a_test.go:9: version 14
FAIL";
        assert!(!answer_lines(original, dropped, "command(tests)").unwrap().missing.is_empty());
    }

    #[test]
    fn a_line_cut_inside_a_colour_code_counts_as_shown() {
        let source = format!("ERROR {}", "x y ".repeat(40));
        let (cut, other) = (format!("1: {source}^[[3…"), format!("1: {source}z^[[3…"));
        assert!(line_evidence(&cut, &[&format!("{source}and more")], true).1.len() == 1);
        assert!(line_evidence(&other, &[&format!("{source}and more")], true).1.is_empty());
    }

    #[test]
    fn a_log_digest_line_counts_only_when_its_number_matches_the_original_line() {
        let original = "start\nERROR read a1/a2/a3.py\nINFO ok\n2: ERROR old style\nERROR tail";
        let shown = "1: start\n2: ERROR read a1/a2/a3.py\n4: 2: ERROR old style\n5: ERROR tail";
        let l = answer_lines(original, shown, "logs-digest").unwrap();
        assert_eq!(l.checked, 3);
        assert!(l.missing.is_empty(), "{l:?}");
        let wrong = "1: start\n3: ERROR read a1/a2/a3.py\n4: 2: ERROR old style\n5: ERROR tail";
        assert_eq!(answer_lines(original, wrong, "logs-digest").unwrap().missing, ["ERROR read a1/a2/a3.py"]);
        let beyond = "1: start\n2: ERROR read a1/a2/a3.py\n4: 2: ERROR old style\n9: ERROR tail";
        assert_eq!(answer_lines(original, beyond, "logs-digest").unwrap().missing, ["ERROR tail"]);
        let dropped = "1: start\n2: ERROR read a1/a2/a3.py\n4: 2: ERROR old style";
        assert_eq!(answer_lines(original, dropped, "logs-digest").unwrap().missing, ["ERROR tail"]);
    }

    #[test]
    fn a_numbered_display_line_is_not_evidence_for_another_original_line() {
        let original = "Agent: scan fixtures\nERROR alpha\n7: ERROR alpha\n2: ERROR alpha\nINFO done";
        let shown =
            "1: Agent: scan fixtures\n2: ERROR alpha\n3: 7: ERROR alpha\n[… lines 4-5 NOT shown: 2 lines, 1 of them naming a problem]";
        let l = answer_lines(original, shown, "logs-digest").unwrap();
        assert_eq!(l.checked, 3);
        assert_eq!(l.missing, ["2: ERROR alpha"]);
        let eight = "Agent: scan fixtures\nERROR alpha\n7: ERROR alpha\n8: ERROR alpha\nINFO done";
        assert_eq!(answer_lines(eight, shown, "logs-digest").unwrap().missing, ["8: ERROR alpha"]);
        let covered = "1: Agent: scan fixtures\n2: ERROR alpha\n3: 7: ERROR alpha\n4: 2: ERROR alpha\n5: INFO done";
        let l = answer_lines(original, covered, "logs-digest").unwrap();
        assert_eq!(l.checked, 3);
        assert!(l.missing.is_empty(), "{l:?}");
        let misnumbered = "1: Agent: scan fixtures\n2: ERROR alpha\n3: 7: ERROR alpha\n5: 2: ERROR alpha\n4: INFO done";
        assert_eq!(answer_lines(original, misnumbered, "logs-digest").unwrap().missing, ["2: ERROR alpha"]);
        let plain = "Agent: scan fixtures\nERROR beta\nINFO ok";
        let l = answer_lines(plain, "Agent: scan fixtures\nERROR beta", "logs-digest").unwrap();
        assert_eq!(l.checked, 1);
        assert!(l.missing.is_empty(), "{l:?}");
    }

    #[test]
    fn an_audit_of_a_numbered_log_digest_passes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let mut log: Vec<String> = vec!["Agent: scan fixtures".into()];
        for i in 0..598 {
            let level = if i < 46 { "ERROR" } else { "INFO" };
            let a = char::from(b'a' + (i / 676 % 26) as u8);
            let b = char::from(b'a' + (i / 26 % 26) as u8);
            let c = char::from(b'a' + (i % 26) as u8);
            log.push(format!("{level} read {a}1/{b}2/{c}3.py"));
        }
        let text = log.join("\n");
        let settings = Settings { full_view_tokens: 4000, ..Settings::default() };
        let o = pipeline::process(&text, &store, &settings, None).unwrap();
        assert_eq!(o.method, "logs-digest");
        let h = Store::handle(&text);
        store.put_shown(&h, &o.text);
        let r = audit(&store, &h, &o.method, &settings).unwrap();
        assert!(r.passed(), "{r:?}");
        let l = r.lines.unwrap();
        assert_eq!(l.checked, 46);
        assert!(l.missing.is_empty(), "{l:?}");
    }

    #[test]
    fn re_rendered_routes_are_checked_by_their_tables() {
        assert_eq!(answer_lines("a\nerror", "x", "lossless"), None);
        assert_eq!(answer_lines("a\nerror", "x", "html->markdown"), None);
        let rows: Vec<String> =
            (0..40).map(|i| format!("{{\"id\": {i}, \"state\": \"open\", \"title\": \"issue {i}\"}}")).collect();
        let json = format!("[{}]", rows.join(","));
        assert_eq!(tables_exact(&json, "lossless"), Some(true));
        assert_eq!(tables_exact(&json, "shaped+capped"), Some(true));
        assert_eq!(tables_exact(&json, "command(tests)"), None);
    }

    #[test]
    fn audit_of_a_stored_output() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let text = test_run();
        let o = pipeline::process(&text, &store, &Settings::default(), None).unwrap();
        let h = Store::handle(&text);
        store.put_shown(&h, &o.text);
        let r = audit(&store, &h, &o.method, &Settings::default()).unwrap();
        assert!(r.passed() && r.shown_kept && r.intact && r.same_output, "{r:?}");
        std::fs::write(dir.path().join("originals").join(format!("{h}.txt")), "changed").unwrap();
        assert!(!audit(&store, &h, &o.method, &Settings::default()).unwrap().intact);
        assert!(audit(&store, "0123456789abcdef", "x", &Settings::default()).is_none());
    }
}
