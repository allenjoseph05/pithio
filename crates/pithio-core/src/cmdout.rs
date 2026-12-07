//! Command output with a known structure: compiler diagnostics, git log, unified diffs.
//! Delete redundant lines, never rewrite the lines that carry the answer; every error line is kept.

use crate::text;
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

pub const LOG_BODIES: usize = 15;
pub const DIFF_CONTEXT: usize = 1;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).unwrap())
        }
    };
}

re!(diag_re, r"^(warning|error)(\[[A-Za-z0-9_]+\])?: (.*)$");
re!(loc_re, r"^[ \t]*--> ([^ \t].*):([0-9]+):([0-9]+)$");
re!(cargo_status_re, r"^[ \t]{2,}(Compiling|Checking|Finished|Running|Fresh|Building|Blocking|Doc-tests|Locking|Updating|Downloaded|Downloading)[ \t]");
re!(ticks_re, r"`[^`]*`");
re!(commit_re, r"^commit ([0-9a-f]{40})( \(.*\))?$");
re!(stat_graph_re, r"^( .* \| +[0-9]+) [+-]+$");
re!(diff_git_re, r"^diff --git a/(.*) b/(.*)$");
re!(hunk_re, r"^@@ -[0-9]+(,[0-9]+)? \+[0-9]+(,[0-9]+)? @@");
re!(hunk_nums_re, r"^@@ -([0-9]+)(,[0-9]+)? \+([0-9]+)(,[0-9]+)? @@(.*)$");
re!(trailer_re, r"^    [A-Za-z-]+-[Bb]y: ");
re!(cargo_running_re, r"^running [0-9]+ tests?$");
re!(cargo_result_re, r"^test result: ");
re!(cargo_ok_re, r"^test .+ \.\.\. ok$");
re!(pytest_start_re, r"^=+ test session starts =+$");
re!(tap_ok_re, r"^[ \t]*ok [0-9]+( |$)");
re!(tap_plan_re, r"^[ \t]*(TAP version [0-9]+|1\.\.[0-9]+)$");
re!(tap_directive_re, r"(?i)# *(SKIP|TODO)");
re!(tree_re, r"^([ \t│|`]*)(├──|└──|├─┬|└─┬|├─|└─|\+--|`--|\+-\+|`-\+) (.*)$");
re!(pytest_passed_re, r"^[^ ]+::[^ ].* PASSED( +\[ *[0-9]+%\])?$");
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
re!(msbuild_end_re, r"^Build (succeeded|FAILED)\.$");
re!(msbuild_diag_re, r": (warning|error)( [A-Z]+[0-9]+)? ?: ");
re!(msbuild_routine_re, r"^\s+(Determining projects to restore\.\.\.|All projects are up-to-date for restore\.|Restored \S.* \(in [0-9.]+ (ms|sec)\)\.|[A-Za-z0-9_.-]+ -> \S.*\.(dll|exe|nupkg|pdb))$");

fn blank(l: &str) -> bool {
    text::strip(l).is_empty()
}

pub fn kind(text: &str) -> Option<&'static str> {
    let lines0: Vec<&str> = text.split('\n').collect();
    if (lines0.iter().any(|l| cargo_running_re().is_match(l)) && lines0.iter().any(|l| cargo_result_re().is_match(l)))
        || lines0.iter().any(|l| pytest_start_re().is_match(l))
        || (lines0.iter().any(|l| tap_plan_re().is_match(l)) && lines0.iter().filter(|l| tap_ok_re().is_match(l)).count() >= 3)
        || runner(&lines0).is_some() {
        return Some("tests");
    }
    if !lines0.iter().any(|l| diff_git_re().is_match(l)) {
        let nonblank: Vec<&&str> = lines0.iter().filter(|l| !blank(l)).collect();
        let tree = nonblank.iter().filter(|l| tree_re().is_match(l)).count();
        if tree >= 8 && tree as f64 >= 0.5 * nonblank.len() as f64 {
            return Some("tree");
        }
    }
    if (text.contains("Build succeeded.") || text.contains("Build FAILED.")) && msbuild(text).is_some() {
        return Some("msbuild");
    }
    if text.contains(" DONE ") && lines0.iter().filter(|l| bk_step_re().is_match(l)).count() >= 2 && docker_build(text).is_some() {
        return Some("docker-build");
    }
    if paths(text).is_some() {
        return Some("paths");
    }
    if text.contains("-+-") && lines0.iter().any(|l| psql_count_re().is_match(l.trim())) && psql(text).is_some() {
        return Some("psql");
    }
    if (text.contains("[ref=") || text.contains("uid=")) && a11y(text).is_some() {
        return Some("a11y");
    }
    if text.contains("> Task :") && gradle(text).is_some() {
        return Some("gradle");
    }
    if (text.contains("Terraform will perform") || text.contains(" complete after ")) && terraform(text).is_some() {
        return Some("terraform");
    }
    let (maybe_diff, maybe_log, maybe_diag) = (text.contains("diff --git a/"), text.contains("commit "), text.contains("--> "));
    if !(maybe_diff || maybe_log || maybe_diag) {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    if maybe_diff && lines.iter().any(|l| diff_git_re().is_match(l)) && lines.iter().any(|l| hunk_re().is_match(l)) {
        return Some("diff");
    }
    let first = lines.iter().find(|l| !blank(l)).copied().unwrap_or("");
    if commit_re().is_match(first) && lines.iter().filter(|l| commit_re().is_match(l)).count() >= 2 {
        return Some("gitlog");
    }
    let diags = lines.iter().filter(|l| diag_re().is_match(l)).count();
    let locs = lines.iter().filter(|l| loc_re().is_match(l)).count();
    if diags >= 3 && locs >= 3 {
        return Some("diagnostics");
    }
    None
}

/// Dispatch by kind name.
pub fn run(kind: &str, text: &str) -> Option<(String, String)> {
    match kind {
        "tests" => tests(text),
        "tree" => tree(text),
        "diagnostics" => diagnostics(text),
        "gitlog" => Some(gitlog(text)),
        "diff" => diff(text),
        "msbuild" => msbuild(text),
        "gradle" => gradle(text),
        "a11y" => a11y(text),
        "paths" => paths(text),
        "psql" => psql(text),
        "docker-build" => docker_build(text),
        "terraform" => terraform(text),
        _ => None,
    }
}


fn runner(lines: &[&str]) -> Option<&'static str> {
    if lines.iter().filter(|l| go_record_re().is_match(l)).count() >= 3 {
        return Some("go");
    }
    if lines.iter().any(|l| jest_summary_re().is_match(l)) && lines.iter().any(|l| jest_suite_re().is_match(l)) {
        return Some("jest");
    }
    if lines.iter().any(|l| vitest_summary_re().is_match(l) || nodetest_summary_re().is_match(l))
        && lines.iter().any(|l| check_pass_re().is_match(l)) {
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
    let end = lines.iter().position(|l| *l == "Failures:" || *l == "Pending: (Failures listed here are expected and do not affect your suite's status)"
        || l.starts_with("Finished in ")).unwrap_or(lines.len());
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
    let mut out: Vec<&str> = Vec::new();
    let (mut passed, mut markers) = (0usize, 0usize);
    for (idx, &l) in lines.iter().enumerate() {
        let pass = cargo_ok_re().is_match(l) || pytest_passed_re().is_match(l) || tap_pass(l)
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
    if passed == 0 && repeats == 0 && similar == 0 {
        return None;
    }
    let mut squeezed = 0usize;
    let out: Vec<String> = out.into_iter().map(|l| match squeeze_rule(&l) {
        Some(s) => {
            squeezed += 1;
            s
        }
        None => l,
    }).collect();
    let what = match which {
        Some("go") => "'--- PASS' lines, and the '=== RUN/PAUSE/CONT' lines of tests that did not fail",
        Some("jest") => "'PASS <file>' and '✓' lines",
        Some("vitest") => "'✓' / '✔' lines",
        Some("ctest") => "'Passed' result lines and 'Start' lines",
        Some("phpunit") => "testdox '✔' lines and progress lines made only of dots",
        Some("rspec") => "passing example lines, and progress lines made only of dots / stars",
        _ => "'ok'/'PASSED' lines",
    };
    let extra = if markers > 0 { format!(", {markers} start markers") } else { String::new() };
    let mut note = if passed > 0 {
        format!("{passed} passing tests not listed{extra} ({what} removed); failures, errors, skips, output and summaries kept in full")
    } else {
        "failures, errors, skips, output and summaries kept in full".to_string()
    };
    if repeats > 0 {
        note.push_str(&format!("; {repeats} repeats of a line already shown in the same failing test removed (each shown once with its count)"));
    }
    if similar > 0 {
        note = note.replace("failures, errors, skips, output and summaries kept in full",
                            "every failure line, error, skip and summary kept");
        note.push_str(&format!("; {similar} lines of a failing test that repeat the line before them with other numbers removed \
(the first {SHAPE_KEEP_HEAD} and last {SHAPE_KEEP_TAIL} of each run kept; search the original to read them)"));
    }
    if squeezed > 0 {
        note.push_str(&format!("; {squeezed} separator lines (runs of one character such as '=====') shortened to 10 characters"));
    }
    Some((out.join("\n"), note))
}

fn squeeze_rule(line: &str) -> Option<String> {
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
    let re = RE.get_or_init(|| Regex::new(r"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}|0x[0-9A-Fa-f]+|[0-9A-Fa-f]*\d[0-9A-Fa-f]*").unwrap());
    re.replace_all(line, |c: &regex::Captures| {
        let m = c.get(0).unwrap().as_str();
        if m.len() >= 8 && m.chars().any(|ch| ch.is_ascii_alphabetic()) || m.contains('-') || m.starts_with("0x") {
            m.to_string()
        } else if m.chars().all(|ch| ch.is_ascii_digit()) {
            "#".to_string()
        } else {
            m.to_string()
        }
    }).into_owned()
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
            out.push(format!("{indent}[... {cut} more lines like the ones above, with other numbers]"));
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


re!(gradle_task_re, r"^> Task :\S+( (UP-TO-DATE|NO-SOURCE|SKIPPED|FROM-CACHE))?$");
re!(gradle_end_re, r"^BUILD (SUCCESSFUL|FAILED) in ");

/// Remove the lines of tasks that did not fail, the first-run welcome banner and the generic "* Try:" hints; every
/// failure, "What went wrong" and the build summary stay.
pub fn gradle(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    if !lines.iter().any(|l| gradle_end_re().is_match(l)) {
        return None;
    }
    let (mut out, mut tasks, mut banner, mut hints) = (Vec::new(), 0usize, false, 0usize);
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.starts_with("Welcome to Gradle ") {
            if let Some(k) = lines[i..].iter().position(|x| x.starts_with("For more details see ")) {
                banner = true;
                i += k + 1;
                continue;
            }
        }
        if l == "* Try:" {
            let mut j = i + 1;
            while j < lines.len() && lines[j].starts_with("> ") {
                j += 1;
            }
            hints += j - i - 1;
            i = j;
            continue;
        }
        if gradle_task_re().is_match(l) {
            tasks += 1;
        } else {
            out.push(l);
        }
        i += 1;
    }
    if tasks + hints == 0 && !banner {
        return None;
    }
    let mut parts = vec![format!("{tasks} '> Task' lines of tasks that did not fail")];
    if banner {
        parts.push("the welcome banner".into());
    }
    if hints > 0 {
        parts.push(format!("{hints} generic '* Try:' hints"));
    }
    let note = format!("{} removed; failures, 'What went wrong' and the build summary kept in full", parts.join(", "));
    Some((out.join("\n"), note))
}


re!(tf_progress_re, r"^(\S+): (Creating|Destroying|Modifying|Reading|Still (creating|destroying|modifying|reading))\.\.\.( \[[^\]]*\])?$");
re!(tf_done_re, r"^(\S+): (Creation|Destruction|Modifications|Read) complete");
re!(tf_block_re, r"^  # (\S+) (will be|must be) (.+)$");
re!(tf_index_re, r"\[[^\]]*\]$");
re!(digits_re, r"[0-9]+");

/// Apply: progress lines of resources whose "... complete" line exists are removed. Plan: a run of 3+ instances of
/// one resource (count) whose blocks differ only in numbers keeps its first and last block in full and names every
/// instance in between. Everything else stays.
pub fn terraform(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let done: HashSet<&str> = lines.iter().filter_map(|l| tf_done_re().captures(l).map(|c| c.get(1).unwrap().as_str())).collect();
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if tf_block_re().is_match(lines[i]) {
            if let Some(k) = lines[i + 1..].iter().take_while(|l| !tf_block_re().is_match(l)).position(|l| *l == "    }") {
                blocks.push((i, i + 1 + k));
                i += k + 2;
                continue;
            }
        }
        i += 1;
    }
    let masked = |b: (usize, usize)| -> String {
        let head = tf_block_re().captures(lines[b.0]).unwrap();
        let base = tf_index_re().replace(head.get(1).unwrap().as_str(), "[]").into_owned();
        let body = digits_re().replace_all(&lines[b.0 + 1..=b.1].join("\n"), "#").into_owned();
        format!("{base} {} {}\n{body}", head.get(2).unwrap().as_str(), head.get(3).unwrap().as_str())
    };
    let gap_blank = |a: (usize, usize), b: (usize, usize)| lines[a.1 + 1..b.0].iter().all(|l| blank(l));
    let mut fold: HashMap<usize, (Vec<String>, usize)> = HashMap::new();
    let mut hidden: HashSet<usize> = HashSet::new();
    let mut k = 0;
    while k < blocks.len() {
        let key = masked(blocks[k]);
        let mut e = k;
        while e + 1 < blocks.len() && gap_blank(blocks[e], blocks[e + 1]) && masked(blocks[e + 1]) == key {
            e += 1;
        }
        if e - k >= 2 {
            let names: Vec<String> = (k + 1..e)
                .map(|m| tf_block_re().captures(lines[blocks[m].0]).unwrap().get(1).unwrap().as_str().to_string()).collect();
            fold.insert(blocks[k].0, (names, blocks[e].0));
            for b in &blocks[k + 1..e] {
                for x in b.0..=b.1 + 1 {
                    hidden.insert(x);
                }
            }
        }
        k = e + 1;
    }
    let (mut out, mut progress, mut folded) = (Vec::new(), 0usize, 0usize);
    let mut ends: HashMap<usize, usize> = HashMap::new();
    for b in &blocks {
        ends.insert(b.0, b.1);
    }
    for (n, &l) in lines.iter().enumerate() {
        if hidden.contains(&n) {
            continue;
        }
        if tf_progress_re().captures(l).is_some_and(|c| done.contains(c.get(1).unwrap().as_str())) {
            progress += 1;
            continue;
        }
        out.push(l.to_string());
        if let Some((start, _)) = fold.iter().find(|(s, _)| ends.get(s) == Some(&n)) {
            let (names, _) = &fold[start];
            folded += names.len();
            out.push(String::new());
            out.push(format!("  # pithio: {} more, same as the block above apart from numbers: {}", names.len(), names.join(", ")));
        }
    }
    if progress + folded == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if folded > 0 {
        parts.push(format!("{folded} plan blocks of counted instances shown by name only (each the same as its neighbours apart from numbers)"));
    }
    if progress > 0 {
        parts.push(format!("{progress} 'Creating... / Still creating...' lines of resources whose 'complete' line is kept"));
    }
    let note = format!("{}; errors, the plan summary and outputs kept in full", parts.join("; "));
    Some((out.join("\n"), note))
}


re!(bk_step_re, r"^#([0-9]+) \[");
re!(bk_done_re, r"^#([0-9]+) (DONE|CACHED)\b");
re!(bk_out_re, r"^#([0-9]+) [0-9]+\.[0-9]+ ");
re!(bk_layer_re, r"^#([0-9]+) (sha256:[0-9a-f]{64} \S+ / \S+ [0-9.]+s|extracting sha256:[0-9a-f]{64})$");
re!(bk_keep_re, r"(?i)warn|error|fail|deprecat|denied|not found|vulnerab");

/// Steps that finished (DONE / CACHED): their layer-download progress and the routine output of their commands are
/// removed, except lines mentioning warnings, errors, failures or deprecations. Failed steps, the error box and the
/// Dockerfile excerpt stay untouched.
pub fn docker_build(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let done: HashSet<&str> = lines.iter().filter_map(|l| bk_done_re().captures(l).map(|c| c.get(1).unwrap().as_str())).collect();
    let (mut out, mut layer, mut quiet) = (Vec::new(), 0usize, 0usize);
    for &l in &lines {
        if let Some(c) = bk_layer_re().captures(l) {
            if done.contains(c.get(1).unwrap().as_str()) {
                layer += 1;
                continue;
            }
        }
        if let Some(c) = bk_out_re().captures(l) {
            if done.contains(c.get(1).unwrap().as_str()) && !bk_keep_re().is_match(l) {
                quiet += 1;
                continue;
            }
        }
        out.push(l);
    }
    if layer + quiet == 0 {
        return None;
    }
    let note = format!("steps that finished: {quiet} routine output lines and {layer} layer-progress lines removed (lines mentioning warnings, errors or deprecations kept); failed steps and the error report kept in full");
    Some((out.join("\n"), note))
}


re!(frame_any_re, r"^\s+at \S");
re!(plumbing_re, r"^\s+at (java\.base/(jdk\.internal\.reflect\.|java\.lang\.reflect\.Method\.invoke|java\.util\.(ArrayList\.forEach|stream\.|Spliterators?\.|Iterator\.forEachRemaining|concurrent\.)|java\.lang\.Thread\.run)|(org\.junit\.platform|org\.junit\.jupiter\.engine|org\.apache\.maven\.surefire|org\.gradle\.api\.internal\.tasks\.testing|org\.gradle\.internal\.(dispatch|remote|concurrent|actor)|worker\.org\.gradle)\.|jdk\.internal\.reflect\.|sun\.reflect\.|System\.Reflection\.(MethodBaseInvoker|RuntimeMethodInfo)|System\.RuntimeMethodHandle\.|Xunit\.(Sdk|v3)\.)");
re!(mtp_from_re, r"^  from \S.*\.dll \(");

/// Remove test-runner plumbing frames (the first frame of each trace and every other frame stay; each removed run
/// becomes one "... N frames omitted" line), and for dotnet test the second copy of each failure message and repeats
/// of an identical "from <dll>" line. None when there is nothing to remove.
pub fn runner_noise(text: &str) -> Option<(String, String)> {
    if !text.contains("\tat ") && !text.contains("   at ") && !text.contains("  from ") {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut frames, mut dup, mut froms): (Vec<String>, usize, usize, usize) = (Vec::new(), 0, 0, 0);
    let mut seen_from: HashSet<&str> = HashSet::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if mtp_from_re().is_match(l) {
            let start = out.iter().rposition(|x| x.starts_with("failed ")).unwrap_or(out.len().saturating_sub(8));
            let above: HashSet<String> = out[start..].iter().map(|x| x.trim().to_string()).collect();
            if seen_from.insert(l) {
                out.push(l.to_string());
            } else {
                froms += 1;
            }
            i += 1;
            while i < lines.len() && !frame_any_re().is_match(lines[i]) && !lines[i].trim().is_empty()
                && above.contains(lines[i].trim()) {
                dup += 1;
                i += 1;
            }
            continue;
        }
        if plumbing_re().is_match(l) && i > 0 && frame_any_re().is_match(lines[i - 1]) {
            let mut j = i;
            while j < lines.len() && plumbing_re().is_match(lines[j]) {
                j += 1;
            }
            let n = j - i;
            let indent: String = l.chars().take_while(|c| c.is_whitespace()).collect();
            out.push(format!("{indent}... {n} test-runner frame{} omitted (pithio)", if n == 1 { "" } else { "s" }));
            frames += n;
            i = j;
            continue;
        }
        out.push(l.to_string());
        i += 1;
    }
    if frames + dup + froms == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if frames > 0 {
        parts.push(format!("{frames} stack frames of the test runner's own machinery (JUnit / Surefire / Gradle / reflection) omitted, the first frame of every trace and all project frames kept"));
    }
    if dup + froms > 0 {
        parts.push(format!("{dup} repeated failure-message lines and {froms} repeated 'from <dll>' lines removed"));
    }
    Some((out.join("\n"), parts.join("; ")))
}


re!(mvn_noise_re, r"^\[INFO\] ?(\s*|[-=]{20,}|--- .+ ---|Scanning for projects\.\.\.|Copying [0-9]+ resources?.*|Nothing to compile.*|Recompiling the module.*|Changes detected - recompiling the module!.*|Compiling [0-9]+ source files?.*|skip non existing resourceDirectory.*|Using auto detected provider.*|Using '[^']+' encoding.*|No sources to compile|Building jar: .*|Tests are skipped\.|Not copying test resources|Not compiling test sources)$");
re!(snapshot_re, r"(?i)\bprogress: (resolved|downloaded|reused|added) [0-9]");
re!(composer_download_re, r"^\s+- Downloading (\S+) \((\S+)\)$");
re!(composer_install_re, r"^\s+- Installing (\S+) \((\S+)\)");

/// Lines that only report progress of a build step that went on: Maven's standard `[INFO]` messages (separators,
/// plugin banners, "Compiling N source files", ...; every [ERROR], [WARNING], test and build result stays) and
/// progress snapshots superseded by a later one of the same kind (pnpm "Progress: resolved N, reused N, ..."; the last
/// stays). None when there is nothing to remove.
pub fn build_noise(text: &str) -> Option<(String, String)> {
    let maven = text.contains("[INFO] ") && text.split('\n').filter(|l| l.starts_with("[INFO]")).take(5).count() == 5;
    let snap = text.contains("rogress: ");
    let composer = text.contains("- Downloading ") && text.contains("- Installing ");
    if !maven && !snap && !composer {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let installed: HashSet<(String, String)> = if composer {
        lines.iter().filter_map(|l| composer_install_re().captures(l))
            .map(|c| (c[1].to_string(), c[2].to_string())).collect()
    } else {
        HashSet::new()
    };
    let key = |l: &str| digits_re().replace_all(l, "#").into_owned();
    let mut last: HashMap<String, usize> = HashMap::new();
    if snap {
        for (i, l) in lines.iter().enumerate() {
            if snapshot_re().is_match(l) {
                let k = key(l.trim_end_matches(", done"));
                last.insert(k, i);
            }
        }
    }
    let (mut out, mut info, mut snaps, mut downloads) = (Vec::new(), 0usize, 0usize, 0usize);
    for (i, &l) in lines.iter().enumerate() {
        if composer && composer_download_re().captures(l).is_some_and(|c| installed.contains(&(c[1].to_string(), c[2].to_string()))) {
            downloads += 1;
            continue;
        }
        if maven && mvn_noise_re().is_match(l) {
            info += 1;
            continue;
        }
        if snap && snapshot_re().is_match(l) && last.get(&key(l.trim_end_matches(", done"))) != Some(&i) {
            snaps += 1;
            continue;
        }
        out.push(l);
    }
    if info + snaps + downloads == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if downloads > 0 {
        parts.push(format!("{downloads} composer '- Downloading' lines removed (each package's '- Installing' line with the same version kept)"));
    }
    if info > 0 {
        parts.push(format!("{info} routine Maven [INFO] lines (separators, plugin banners, 'Compiling N source files' and the like) removed; every [ERROR], [WARNING], test and build result kept"));
    }
    if snaps > 0 {
        parts.push(format!("{snaps} progress snapshots removed (the last of each kind kept)"));
    }
    Some((out.join("\n"), parts.join("; ")))
}


re!(pw_node_re, r"^\s*- [a-z]+\b.*\[ref=[^\]]+\]");
re!(pw_wrap_re, r"^\s*- (generic|rowgroup|cell|group|none|presentation) \[ref=[^\]]+\]:?$");
re!(pw_punct_re, r#"^\s*- text: "[^A-Za-z0-9]*"$"#);
re!(pw_cursor_re, r"^(\s*- (link|button|checkbox|radio|tab|menuitem|option|combobox|textbox|switch|searchbox)\b.*?) \[cursor=pointer\]");
re!(dt_node_re, r"^\s*uid=\S+ ");
re!(dt_punct_re, r#"^\s*uid=\S+ "[^A-Za-z0-9]*"$"#);

/// Playwright `browser_snapshot` / DevTools `take_snapshot`. Removed: nameless layout wrappers (generic, rowgroup,
/// cell, group with only a ref; their children move up one level), punctuation-only text nodes, and
/// `[cursor=pointer]` on roles that are clickable by definition (link, button, ...). Every named node, its ref, every
/// URL, and every wrapper with a name or another attribute stay; rows, lists and tables keep their structure.
pub fn a11y(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let pw = lines.iter().filter(|l| pw_node_re().is_match(l)).count() >= 20;
    let dt = !pw && lines.iter().filter(|l| dt_node_re().is_match(l)).count() >= 20;
    if !pw && !dt {
        return None;
    }
    let (mut out, mut wraps, mut puncts, mut cursors): (Vec<String>, usize, usize, usize) = (Vec::new(), 0, 0, 0);
    let mut dropped: Vec<usize> = Vec::new();
    for &l in &lines {
        let ind = l.len() - l.trim_start().len();
        if pw {
            while dropped.last().is_some_and(|&d| ind <= d && !l.trim().is_empty()) {
                dropped.pop();
            }
            if pw_wrap_re().is_match(l) {
                dropped.push(ind);
                wraps += 1;
                continue;
            }
            if pw_punct_re().is_match(l) {
                puncts += 1;
                continue;
            }
            let mut s = l.to_string();
            if pw_cursor_re().is_match(&s) {
                s = pw_cursor_re().replace(&s, "$1").into_owned();
                cursors += 1;
            }
            let shift = 2 * dropped.len();
            out.push(if s.trim().is_empty() || ind < shift { s } else { format!("{}{}", " ".repeat(ind - shift), s.trim_start()) });
        } else if dt_punct_re().is_match(l) {
            puncts += 1;
        } else {
            out.push(l.to_string());
        }
    }
    if wraps + puncts + cursors == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if wraps > 0 {
        parts.push(format!("{wraps} nameless layout wrappers (generic / rowgroup / cell / group with only a ref) removed, their children moved up one level"));
    }
    if puncts > 0 {
        parts.push(format!("{puncts} punctuation-only text nodes removed"));
    }
    if cursors > 0 {
        parts.push(format!("'[cursor=pointer]' dropped on {cursors} links / buttons (clickable by role)"));
    }
    Some((out.join("\n"), format!("{}; every named node, its ref and every URL kept", parts.join("; "))))
}


re!(psql_rule_re, r"^-+(\+-+)*$");
re!(psql_count_re, r"^\([0-9]+ rows?\)$");

/// psql's aligned output pads every cell to its column's width. Each table (header, ----+---- rule, rows, "(N
/// rows)") is written with its cells trimmed and ` | ` between them: every row and value stays, only the padding
/// goes. Other lines (notices, errors, \d footers) stay as they are.
pub fn psql(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let (mut rows, mut tables) = (0usize, 0usize);
    let mut i = 0;
    while i < lines.len() {
        if i + 1 < lines.len() && psql_rule_re().is_match(lines[i + 1].trim()) && lines[i].contains(" | ") == lines[i + 1].contains('+')
            && lines[i].matches(" | ").count() == lines[i + 1].matches('+').count() && !lines[i].trim().is_empty() {
            let cols = lines[i].matches(" | ").count() + 1;
            let trim = |l: &str| l.split(" | ").map(|c| c.trim()).collect::<Vec<_>>().join(" | ");
            out.push(trim(lines[i]));
            out.push("-".repeat(3));
            let mut j = i + 2;
            while j < lines.len() && !psql_count_re().is_match(lines[j].trim()) && !lines[j].trim().is_empty()
                && lines[j].matches(" | ").count() + 1 >= cols.min(1) {
                out.push(trim(lines[j]));
                rows += 1;
                j += 1;
            }
            tables += 1;
            i = j;
            continue;
        }
        out.push(lines[i].to_string());
        i += 1;
    }
    if tables == 0 || rows == 0 {
        return None;
    }
    Some((out.join("\n"), format!("psql table{}: alignment padding removed ({rows} rows, every row and value kept)", if tables > 1 { "s" } else { "" })))
}


re!(bare_file_re, r"^\.?[\w@+~-][\w.@+~-]*$");
re!(path_line_re, r"^(?:[A-Za-z]:)?[\\/]?(?:[\w.@+~-]+[\\/])+[\w.@+~ -]*[\w.@+~-]$");

/// A list of paths, one per line (20+ lines, 90 % of the non-blank ones look like paths with a folder): the folder
/// shared by all is written once, and each run of entries in one folder becomes the folder followed by its entries,
/// indented. Lossless: every path is the root + its folder + its entry; order is kept.
pub fn paths(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let items: Vec<&str> = lines.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    let hits = items.iter().filter(|l| path_line_re().is_match(l)).count();
    let bare = items.iter().filter(|l| !path_line_re().is_match(l) && bare_file_re().is_match(l)).count();
    if items.len() < 20 || hits + bare != items.len() || (hits as f64) < 0.8 * items.len() as f64 {
        return None;
    }
    let sep = if items.iter().filter(|l| l.contains('\\')).count() > items.len() / 2 { '\\' } else { '/' };
    let split = |p: &str| -> (String, String) {
        match p.rfind(sep) {
            Some(i) => (p[..=i].to_string(), p[i + 1..].to_string()),
            None => (String::new(), p.to_string()),
        }
    };
    let dirs: Vec<String> = items.iter().map(|p| split(p).0).collect();
    let mut root = dirs[0].clone();
    for d in &dirs {
        while !d.starts_with(&root) {
            root.pop();
            match root.rfind(sep) {
                Some(i) => root.truncate(i + 1),
                None => root.clear(),
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    if !root.is_empty() {
        out.push(format!("{root}  (every path below starts here)"));
    }
    let mut cur: Option<String> = None;
    for p in &items {
        let (d, f) = split(p);
        let rel = d[root.len()..].to_string();
        if cur.as_deref() != Some(rel.as_str()) {
            out.push(if rel.is_empty() { "./".to_string() } else { rel.clone() });
            cur = Some(rel);
        }
        out.push(format!("  {f}"));
    }
    let note = format!("{} paths grouped by folder{}; every path = {}folder + entry, order kept",
                       items.len(), if root.is_empty() { String::new() } else { " under one shared root".into() },
                       if root.is_empty() { "" } else { "root + " });
    Some((out.join("\n"), note))
}


/// Remove the end summary's second copy of each warning / error (the line is kept where it first appeared). Nothing
/// else changes: counts ("2 Warning(s)"), timings and every first occurrence stay.
pub fn msbuild(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let end = lines.iter().rposition(|l| msbuild_end_re().is_match(l))?;
    let before: HashSet<&str> = lines[..end].iter().copied().filter(|l| msbuild_diag_re().is_match(l)).collect();
    let routine = |l: &str| msbuild_routine_re().is_match(l);
    let mut out: Vec<&str> = lines[..=end].iter().copied().filter(|l| !routine(l)).collect();
    let progress = end + 1 - out.len();
    let mut removed = 0usize;
    for &l in &lines[end + 1..] {
        if msbuild_diag_re().is_match(l) && before.contains(l) {
            removed += 1;
        } else {
            out.push(l);
        }
    }
    if removed + progress == 0 {
        return None;
    }
    let mut note = format!("{removed} warnings / errors repeated in MSBuild's end summary removed (each is shown once, where it was first reported); counts kept");
    if progress > 0 {
        note.push_str(&format!("; {progress} routine lines removed (restore status, 'Project -> output.dll')"));
    }
    Some((out.join("\n"), note))
}


/// Replace the drawing in front of each item by indentation (two columns = one space); items verbatim.
pub fn tree(text: &str) -> Option<(String, String)> {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0usize;
    for l in text.split('\n') {
        match tree_re().captures(l) {
            Some(m) if !m[3].is_empty() => {
                out.push(format!("{}- {}", " ".repeat(m[1].chars().count() / 2), &m[3]));
                n += 1;
            }
            _ => out.push(l.to_string()),
        }
    }
    if n == 0 {
        return None;
    }
    Some((out.join("\n"), format!("tree drawing replaced by indentation on {n} lines (depth kept: one space per level of the original drawing); every item kept verbatim")))
}


fn common_dir(paths: &[&str]) -> String {
    if paths.len() < 2 {
        return String::new();
    }
    let sep = if paths[0].contains('\\') { "\\" } else { "/" };
    let parts: Vec<Vec<&str>> = paths.iter().map(|p| {
        let mut v: Vec<&str> = p.split(sep).collect();
        v.pop();
        v
    }).collect();
    let width = parts.iter().map(Vec::len).min().unwrap_or(0);
    let mut common = Vec::new();
    for c in 0..width {
        if parts.iter().all(|p| p[c] == parts[0][c]) {
            common.push(parts[0][c]);
        } else {
            break;
        }
    }
    if common.is_empty() { String::new() } else { common.join(sep) + sep }
}

struct Block<'a> {
    level: Option<&'a str>,
    key: Option<String>,
    loc: Option<String>,
    lines: Vec<&'a str>,
    loc_line: Option<&'a str>,
}

pub fn diagnostics(text: &str) -> Option<(String, String)> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut cur: Option<usize> = None;
    for l in text.split('\n') {
        if let Some(m) = diag_re().captures(l) {
            let level = m.get(1).unwrap().as_str();
            let code = m.get(2).map_or("", |g| g.as_str());
            let msg = ticks_re().replace_all(m.get(3).unwrap().as_str(), "`_`");
            blocks.push(Block { level: Some(level), key: Some(format!("{level}{code}: {msg}")), loc: None, lines: vec![l], loc_line: None });
            cur = Some(blocks.len() - 1);
            continue;
        }
        if let Some(c) = cur {
            if blocks[c].lines.last().is_some_and(|x| blank(x)) && !blank(l) && !l.starts_with([' ', '\t']) {
                cur = None;
            }
        }
        if let Some(c) = cur {
            if !blank(l) && !cargo_status_re().is_match(l) {
                let b = &mut blocks[c];
                if b.loc.is_none() {
                    if let Some(loc) = loc_re().captures(l) {
                        b.loc = Some(format!("{}:{}:{}", &loc[1], &loc[2], &loc[3]));
                        b.loc_line = Some(l);
                    }
                }
                b.lines.push(l);
                continue;
            }
            if blank(l) {
                blocks[c].lines.push(l);
                continue;
            }
        }
        cur = None;
        blocks.push(Block { level: None, key: None, loc: None, lines: vec![l], loc_line: None });
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, b) in blocks.iter().enumerate() {
        if b.level == Some("warning") && b.loc.is_some() {
            let k = b.key.clone().unwrap();
            if !groups.contains_key(&k) {
                order.push(k.clone());
            }
            groups.entry(k).or_default().push(i);
        }
    }
    let repeated: Vec<&String> = order.iter().filter(|k| groups[*k].len() >= 2).collect();
    if repeated.is_empty() {
        return None;
    }
    let rep_set: HashSet<&String> = repeated.iter().copied().collect();
    let first_msg = |k: &String| blocks[groups[k][0]].lines[0];
    let listed: Vec<&str> = repeated
        .iter()
        .flat_map(|k| groups[*k][1..].iter().filter(|&&i| blocks[i].lines[0] == first_msg(k)).map(|&i| blocks[i].loc.as_deref().unwrap()))
        .collect();
    let prefix = common_dir(&listed);
    let mut out: Vec<String> = Vec::new();
    let mut done: HashSet<&String> = HashSet::new();
    for b in &blocks {
        if let (Some("warning"), Some(k)) = (b.level, b.key.as_ref()) {
            if rep_set.contains(k) {
                if done.contains(k) {
                    continue;
                }
                done.insert(k);
                let g = &groups[k];
                out.extend(b.lines.iter().map(|s| s.to_string()));
                if out.last().is_some_and(|l| blank(l)) {
                    out.pop();
                }
                let head = b.lines[0];
                let same: Vec<&str> = g[1..].iter().filter(|&&i| blocks[i].lines[0] == head).map(|&i| &blocks[i].loc.as_deref().unwrap()[prefix.len()..]).collect();
                if !same.is_empty() {
                    out.push(format!("[pithio: {} more with this same message at: {}]", same.len(), same.join(", ")));
                }
                let own: Vec<usize> = g[1..].iter().copied().filter(|&i| blocks[i].lines[0] != head).collect();
                if !own.is_empty() {
                    out.push(format!("[pithio: {} more of this kind, each with its own message (code and help lines not shown):]", own.len()));
                    for i in own {
                        out.push(blocks[i].lines[0].to_string());
                        out.push(blocks[i].loc_line.unwrap().to_string());
                    }
                }
                out.push(String::new());
                continue;
            }
        }
        out.extend(b.lines.iter().map(|s| s.to_string()));
    }
    let n_warn: usize = repeated.iter().map(|k| groups[*k].len()).sum();
    let wher = if prefix.is_empty() { String::new() } else { format!(" (locations relative to {prefix})") };
    let note = format!("{} warning kinds that occur more than once ({n_warn} occurrences): the first occurrence of each is shown in full; later occurrences with the same message are listed by location{wher}; later occurrences whose message differs keep their own message and location lines; code snippets and help lines of later occurrences are not shown; errors and warnings that occur once are kept in full; any totals printed by the tool itself are kept as printed", repeated.len());
    Some((out.join("\n"), note))
}


struct Commit<'a> {
    sha: &'a str,
    refs: &'a str,
    head: Vec<&'a str>,
    msg: Vec<&'a str>,
    rest: Vec<&'a str>,
}

const HEAD_PREFIXES: [&str; 6] = ["Author: ", "Date:   ", "Merge: ", "Commit: ", "AuthorDate: ", "CommitDate: "];

pub fn gitlog(text: &str) -> (String, String) {
    let mut commits: Vec<Commit> = Vec::new();
    let mut pre: Vec<&str> = Vec::new();
    for l in text.split('\n') {
        if let Some(m) = commit_re().captures(l) {
            commits.push(Commit { sha: m.get(1).unwrap().as_str(), refs: m.get(2).map_or("", |g| g.as_str()),
                                  head: Vec::new(), msg: Vec::new(), rest: Vec::new() });
        } else if commits.is_empty() {
            pre.push(l);
        } else {
            let c = commits.last_mut().unwrap();
            if c.msg.is_empty() && c.rest.is_empty() && HEAD_PREFIXES.iter().any(|p| l.starts_with(p)) {
                c.head.push(l);
            } else if l.starts_with("    ") || (l.is_empty() && c.rest.is_empty()) {
                c.msg.push(l);
            } else {
                c.rest.push(l);
            }
        }
    }
    let authors: BTreeSet<&str> = commits.iter().flat_map(|c| c.head.iter().copied().filter(|h| h.starts_with("Author: "))).collect();
    let one_author = authors.len() == 1 && commits.iter().all(|c| c.head.iter().any(|h| h.starts_with("Author: ")));
    let mut trailer_count: HashMap<&str, usize> = HashMap::new();
    for c in &commits {
        let distinct: HashSet<&str> = c.msg.iter().copied().collect();
        for l in distinct {
            if trailer_re().is_match(l) {
                *trailer_count.entry(l).or_insert(0) += 1;
            }
        }
    }
    let common: BTreeSet<&str> = trailer_count.iter().filter(|(_, n)| **n >= 3).map(|(t, _)| *t).collect();
    let mut out: Vec<String> = pre.iter().map(|s| s.to_string()).collect();
    for (i, c) in commits.iter().enumerate() {
        let head: Vec<&str> = c.head.iter().copied().filter(|h| !(one_author && h.starts_with("Author: "))).collect();
        let date = head.iter().find(|h| h.starts_with("Date:   ")).map(|h| &h[8..]);
        let head: Vec<&str> = head.into_iter().filter(|h| !h.starts_with("Date:   ")).collect();
        let mut line = format!("commit {}{}", &c.sha[..12], c.refs);
        if let Some(d) = date {
            line += &format!("  {d}");
        }
        out.push(line);
        out.extend(head.iter().map(|s| s.to_string()));
        let mut body: Vec<&str> = c.msg.iter().copied().filter(|l| !common.contains(l) && !blank(l)).collect();
        if i >= LOG_BODIES && !body.is_empty() {
            body.truncate(1);
        }
        out.extend(body.iter().map(|l| l.strip_prefix("    ").unwrap_or(l).to_string()));
        for l in &c.rest {
            match stat_graph_re().captures(l) {
                Some(m) => out.push(m[1].to_string()),
                None => out.push(l.to_string()),
            }
        }
    }
    while out.last().is_some_and(|l| blank(l)) {
        out.pop();
    }
    let mut parts: Vec<String> = Vec::new();
    if one_author {
        parts.push(format!("all {} commits by {}", commits.len(), &authors.iter().next().unwrap()[8..]));
    }
    for t in &common {
        parts.push(format!("{} commits carry the trailer '{}'", trailer_count[t], text::strip(t)));
    }
    if commits.len() > LOG_BODIES {
        parts.push(format!("full messages for the newest {LOG_BODIES} commits, subject lines for the other {}", commits.len() - LOG_BODIES));
    }
    parts.push("ids shortened to 12 characters, blank lines and --stat bars removed".into());
    (out.join("\n"), parts.join("; "))
}


fn first_char(l: &str) -> Option<char> {
    l.chars().next()
}

pub fn diff(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let first = lines.iter().position(|l| diff_git_re().is_match(l)).unwrap_or(lines.len());
    let head = &lines[..first];
    let mut out: Vec<String> = Vec::new();
    let mut head_note = String::new();
    let first_head = head.iter().find(|l| !blank(l)).copied().unwrap_or("");
    if !head.is_empty() && commit_re().is_match(first_head) {
        let (body, note) = gitlog(&head.join("\n"));
        out.extend(body.split('\n').map(String::from));
        head_note = format!("commit header: {note}; ");
    } else {
        out.extend(head.iter().map(|s| s.to_string()));
    }
    let mut dropped_ctx = 0usize;
    let mut i = first;
    let mut paths: Option<(String, String)> = None;
    while i < lines.len() {
        let l = lines[i];
        if let Some(m) = diff_git_re().captures(l) {
            paths = Some((m[1].to_string(), m[2].to_string()));
            out.push(l.to_string());
            i += 1;
            continue;
        }
        if l.starts_with("index ") && paths.is_some() {
            i += 1;
            continue;
        }
        if let Some((a, b)) = &paths {
            if l == format!("--- a/{a}") || l == format!("+++ b/{b}") || l == "--- /dev/null" || l == "+++ /dev/null" {
                i += 1;
                continue;
            }
        }
        if let Some(hm) = hunk_nums_re().captures(l) {
            let (Ok(mut old_no), Ok(mut new_no)) = (hm[1].parse::<u128>(), hm[3].parse::<u128>()) else { return None };
            let suffix = hm.get(5).map_or("", |g| g.as_str()).to_string();
            i += 1;
            let mut hunk: Vec<&str> = Vec::new();
            while i < lines.len() && matches!(first_char(lines[i]), Some(' ' | '+' | '-' | '\\')) {
                hunk.push(lines[i]);
                i += 1;
            }
            let changed: Vec<usize> = (0..hunk.len()).filter(|&k| matches!(first_char(hunk[k]), Some('+' | '-'))).collect();
            let mut keep: HashSet<usize> = changed.iter().copied().collect();
            for &k in &changed {
                for x in k.saturating_sub(DIFF_CONTEXT)..(k + DIFF_CONTEXT + 1).min(hunk.len()) {
                    keep.insert(x);
                }
            }
            for (k, line) in hunk.iter().enumerate() {
                if line.starts_with('\\') && k >= 1 && keep.contains(&(k - 1)) {
                    keep.insert(k);
                }
            }
            let mut k = 0;
            let mut first_seg = true;
            let counts_old = |h: &str| matches!(first_char(h), Some(' ' | '-'));
            let counts_new = |h: &str| matches!(first_char(h), Some(' ' | '+'));
            while k < hunk.len() {
                if !keep.contains(&k) {
                    old_no += counts_old(hunk[k]) as u128;
                    new_no += counts_new(hunk[k]) as u128;
                    dropped_ctx += 1;
                    k += 1;
                    continue;
                }
                let (seg_start, o0, n0) = (k, old_no, new_no);
                while k < hunk.len() && keep.contains(&k) {
                    old_no += counts_old(hunk[k]) as u128;
                    new_no += counts_new(hunk[k]) as u128;
                    k += 1;
                }
                let seg = &hunk[seg_start..k];
                let oc = seg.iter().filter(|h| counts_old(h)).count();
                let nc = seg.iter().filter(|h| counts_new(h)).count();
                out.push(format!("@@ -{o0},{oc} +{n0},{nc} @@{}", if first_seg { suffix.as_str() } else { "" }));
                out.extend(seg.iter().map(|s| s.to_string()));
                first_seg = false;
            }
            if hunk.is_empty() {
                out.push(l.to_string());
            }
            continue;
        }
        out.push(l.to_string());
        i += 1;
    }
    let n_files = lines.iter().filter(|l| diff_git_re().is_match(l)).count();
    let note = format!("{head_note}{n_files} files; every added and removed line kept; {dropped_ctx} unchanged context lines dropped (at most {DIFF_CONTEXT} kept around each change); index and ---/+++ header lines removed");
    Some((out.join("\n"), note))
}

#[cfg(test)]
mod tests {
    use super::{diagnostics, squeeze_rule, tests};

    #[test]
    fn separator_runs_are_cut_and_other_lines_are_left_alone() {
        let wide = format!("{} test session starts {}", "=".repeat(200), "=".repeat(200));
        assert_eq!(squeeze_rule(&wide).as_deref(), Some("========== test session starts =========="));
        assert_eq!(squeeze_rule(&"-".repeat(80)).as_deref(), Some("----------"));
        assert_eq!(squeeze_rule("===== short ====="), None);
        assert_eq!(squeeze_rule(&format!("E   assert '{}' == 'x'", "-".repeat(40))), None);
        assert_eq!(squeeze_rule(&format!("-{}", "x".repeat(40))), None);
        let mut t = format!("{} test session starts {}\n", "=".repeat(150), "=".repeat(150));
        for i in 0..30 {
            t.push_str(&format!("tests/test_a.py::test_{i} PASSED\n"));
        }
        t.push_str(&format!("{} 30 passed in 0.1s {}\n", "=".repeat(150), "=".repeat(150)));
        let (out, note) = tests(&t).unwrap();
        assert!(out.contains("========== 30 passed in 0.1s ==========") && !out.contains(&"=".repeat(11)), "{out}");
        assert!(note.contains("2 separator lines"), "{note}");
    }

    fn warn(item: &str, line: usize) -> String {
        format!("warning: this function could have a `#[must_use]` attribute\n  --> src/lib.rs:{line}:5\n   |\n{line} | pub fn {item}() -> u8 {{ 1 }}\n   |     ^^^^\n   = help: add the attribute\n\n")
    }

    #[test]
    fn a_failing_go_test_looping_over_values_keeps_every_distinct_line() {
        let mut t = String::from("=== RUN   TestOk\n--- PASS: TestOk (0.00s)\n=== RUN   TestVersion6\n");
        for i in 0..400 {
            t.push_str(&format!("    version6_test.go:{}: got {}, want version 6\n", 40 + i % 9, i));
        }
        t.push_str("    version6_test.go:88: unexpected nil clock\n--- FAIL: TestVersion6 (0.01s)\nFAIL\nFAIL\texample.com/uuid\t0.2s\nFAIL\n");
        let (out, note) = tests(&t).unwrap();
        assert!(out.contains("got 0, want version 6") && out.contains("got 399, want version 6"), "first and last kept");
        assert!(out.contains("[... 393 more lines like the ones above, with other numbers]"), "{out}");
        assert!(out.contains("unexpected nil clock") && out.contains("--- FAIL: TestVersion6"), "another shape is kept");
        assert!(note.contains("393 lines of a failing test") && !note.contains("output and summaries kept in full"), "{note}");
        let short = t.lines().take(14).collect::<Vec<_>>().join("\n") + "\n--- FAIL: TestVersion6 (0.01s)\n";
        assert!(!tests(&short).map(|(o, _)| o.contains("more lines like")).unwrap_or(false));
    }

    #[test]
    fn text_after_a_repeated_warning_is_kept() {
        let text = format!("{}{}For more information about this error, try `rustc --explain E0554`.\n{}",
                           warn("a", 3), warn("b", 9), "warning: `demo` (lib) generated 2 warnings\n");
        let (body, _) = diagnostics(&text).expect("repeated warnings are grouped");
        assert!(body.contains("For more information about this error, try `rustc --explain E0554`."), "{body}");
        assert!(body.contains("generated 2 warnings"));
        assert_eq!(body.matches("= help: add the attribute").count(), 1);
    }

    fn run_tests(text: &str) -> String {
        assert_eq!(super::kind(text), Some("tests"), "not recognised: {text}");
        tests(text).expect("passing records removed").0
    }

    #[test]
    fn go_test_keeps_failures_and_their_run_lines() {
        let text = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n    b_test.go:12: got 4, want 3\n\
                    --- FAIL: TestB (0.00s)\n=== RUN   TestC\n=== PAUSE TestC\n=== CONT  TestC\n    c_test.go:3: note\n\
                    --- PASS: TestC (0.01s)\nFAIL\nFAIL\texample.com/pkg\t0.02s\nok  \texample.com/other\t0.01s\n";
        let body = run_tests(text);
        for keep in ["=== RUN   TestB", "b_test.go:12: got 4, want 3", "--- FAIL: TestB (0.00s)", "c_test.go:3: note",
                     "FAIL\texample.com/pkg\t0.02s", "ok  \texample.com/other\t0.01s"] {
            assert!(body.contains(keep), "{keep} missing: {body}");
        }
        assert!(!body.contains("--- PASS") && !body.contains("TestA") && !body.contains("=== PAUSE"), "{body}");
    }

    #[test]
    fn jest_vitest_ctest_drop_only_passing_records() {
        let jest = "PASS test/a.test.js\nPASS test/b.test.js\nFAIL test/c.test.js\n  ● sum › adds\n\n    expect(received).toBe(expected)\n\
                    \n      at Object.<anonymous> (test/c.test.js:4:20)\n\nTest Suites: 1 failed, 2 passed, 3 total\nTests:       1 failed, 9 passed, 10 total\n";
        let body = run_tests(jest);
        assert!(!body.contains("PASS test/a.test.js") && body.contains("FAIL test/c.test.js") && body.contains("c.test.js:4:20"));
        let vitest = " ✓ test/a.test.ts (4 tests) 3ms\n ❯ test/b.test.ts (2 tests | 1 failed) 5ms\n     × adds 2ms\n\n\
                      FAIL  test/b.test.ts > adds\nAssertionError: expected 3 to be 4\n ❯ test/b.test.ts:7:15\n\n Test Files  1 failed | 1 passed (2)\n      Tests  1 failed | 5 passed (6)\n";
        let body = run_tests(vitest);
        assert!(!body.contains("✓ test/a.test.ts") && body.contains("× adds") && body.contains("b.test.ts:7:15"));
        let ctest = "Test project /p/build\n    Start 1: a\n1/2 Test #1: a ................   Passed    0.01 sec\n    Start 2: b\n\
                     2/2 Test #2: b ................***Failed    0.02 sec\nb.c:9:test_b:FAIL: Expected 1 Was 2\n\n50% tests passed, 1 tests failed out of 2\n";
        let body = run_tests(ctest);
        assert!(!body.contains("Passed    0.01") && !body.contains("Start 1") && body.contains("***Failed") && body.contains("50% tests passed"));
    }

    #[test]
    fn gradle_keeps_failures_and_the_failed_task() {
        let text = "Welcome to Gradle 9.3.1!\n\nHere are the highlights:\n - x\n\nFor more details see https://docs.gradle.org\n\n\
                    > Task :compileJava\n> Task :processResources NO-SOURCE\n> Task :test\n\nATest > adds() FAILED\n    \
                    org.opentest4j.AssertionFailedError at ATest.java:9\n\n1 tests completed, 1 failed\n\n> Task :test FAILED\n\n\
                    FAILURE: Build failed with an exception.\n\n* What went wrong:\nExecution failed for task ':test'.\n\n\
                    * Try:\n> Run with --scan to get full insights.\n\nBUILD FAILED in 7s\n";
        assert_eq!(super::kind(text), Some("gradle"));
        let (body, _) = super::gradle(text).unwrap();
        for keep in ["ATest > adds() FAILED", "ATest.java:9", "1 tests completed, 1 failed", "> Task :test FAILED",
                     "Execution failed for task ':test'.", "BUILD FAILED in 7s"] {
            assert!(body.contains(keep), "{keep} missing: {body}");
        }
        assert!(!body.contains("Welcome") && !body.contains("> Task :compileJava") && !body.contains("--scan"), "{body}");
    }

    #[test]
    fn terraform_names_every_folded_instance() {
        let block = |i: usize| format!("  # null_resource.step[{i}] will be created\n  + resource \"null_resource\" \"step\" {{\n      \
                                        + id       = (known after apply)\n      + triggers = {{\n          + \"step\" = \"{i}\"\n        }}\n    }}\n");
        let blocks: Vec<String> = (0..5).map(block).collect();
        let text = format!("Terraform will perform the following actions:\n\n{}\nPlan: 5 to add, 0 to change, 0 to destroy.\n", blocks.join("\n"));
        assert_eq!(super::kind(&text), Some("terraform"));
        let (body, _) = super::terraform(&text).unwrap();
        assert!(body.contains("# null_resource.step[0] will be created") && body.contains("# null_resource.step[4] will be created"));
        assert!(body.contains("3 more, same as the block above apart from numbers: null_resource.step[1], null_resource.step[2], null_resource.step[3]"), "{body}");
        assert!(!body.contains("\"step\" = \"2\"") && body.contains("Plan: 5 to add"), "{body}");
        let apply = "a.b[0]: Creating...\na.b[1]: Creating...\na.b[0]: Creation complete after 0s [id=1]\na.b[1]: Still creating... [10s elapsed]\n\
                     a.b[1]: Creation complete after 12s [id=2]\nc.d: Creating...\n\nError: boom\n";
        let (body, _) = super::terraform(apply).unwrap();
        assert!(!body.contains("a.b[0]: Creating...") && !body.contains("Still creating") && body.contains("c.d: Creating...") && body.contains("Error: boom"));
    }

    #[test]
    fn docker_build_keeps_failed_steps_and_warnings() {
        let h = "0".repeat(64);
        let text = format!("#4 [1/3] FROM docker.io/library/alpine\n#4 sha256:{h} 0B / 3.63MB 0.2s\n#4 sha256:{h} 3.63MB / 3.63MB 0.8s done\n\
                            #4 DONE 1.3s\n\n#6 [2/3] RUN apk add jq\n#6 0.30 (1/2) Installing oniguruma\n#6 0.31 WARNING: opening x: No such file\n\
                            #6 DONE 0.4s\n\n#9 [3/3] RUN sh ./build.sh\n#9 0.307 step fetch: ok\n#9 ERROR: process did not complete successfully: exit code: 3\n");
        assert_eq!(super::kind(&text), Some("docker-build"));
        let (body, _) = super::docker_build(&text).unwrap();
        assert!(!body.contains("0B / 3.63MB") && !body.contains("Installing oniguruma"), "{body}");
        for keep in ["3.63MB / 3.63MB 0.8s done", "WARNING: opening x", "#9 0.307 step fetch: ok", "exit code: 3", "#6 DONE 0.4s"] {
            assert!(body.contains(keep), "{keep} missing: {body}");
        }
    }

    #[test]
    fn runner_frames_go_but_throw_site_and_project_frames_stay() {
        let java = "org.opentest4j.AssertionFailedError: expected: <1> but was: <2>\n\
                    \tat org.junit.jupiter.api.AssertionFailureBuilder.build(AssertionFailureBuilder.java:151)\n\
                    \tat org.example.MoneyTest.adds(MoneyTest.java:42)\n\
                    \tat java.base/jdk.internal.reflect.DirectMethodHandleAccessor.invoke(DirectMethodHandleAccessor.java:103)\n\
                    \tat java.base/java.lang.reflect.Method.invoke(Method.java:580)\n\
                    \tat org.junit.platform.commons.util.ReflectionUtils.invokeMethod(ReflectionUtils.java:767)\n\
                    \tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)\n\
                    Caused by: java.lang.IllegalStateException: boom\n\
                    \tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)\n";
        let (body, _) = super::runner_noise(java).unwrap();
        for keep in ["AssertionFailedError: expected: <1> but was: <2>", "AssertionFailureBuilder.build(AssertionFailureBuilder.java:151)",
                     "MoneyTest.adds(MoneyTest.java:42)", "\t... 4 test-runner frames omitted (pithio)", "Caused by: java.lang.IllegalStateException: boom",
                     "\tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)"] {
            assert!(body.contains(keep), "{keep} missing: {body}");
        }
        assert!(!body.contains("Method.invoke"), "{body}");
        let dotnet = "failed T.A (3ms)\n  Assert.Equal() Failure: Values differ\nExpected: 2\nActual:   0\n  from C:\\t\\T.dll (net10.0|x64)\n\
                      \x20 Assert.Equal() Failure: Values differ\n  Expected: 2\n  Actual:   0\n    at T.A() in C:\\t\\A.cs:75\n\
                      \x20   at System.Reflection.MethodBaseInvoker.InterpretedInvoke_Method(Object obj, IntPtr* args)\n\
                      failed T.B (1ms)\n  Assert.True() Failure\n  from C:\\t\\T.dll (net10.0|x64)\n  Assert.True() Failure\n    at T.B() in C:\\t\\B.cs:9\n";
        let (body, _) = super::runner_noise(dotnet).unwrap();
        assert_eq!(body.matches("Values differ").count(), 1, "{body}");
        assert_eq!(body.matches("from C:\\t\\T.dll").count(), 1, "{body}");
        assert!(body.contains("A.cs:75") && body.contains("B.cs:9") && body.contains("failed T.B") && !body.contains("MethodBaseInvoker"), "{body}");
    }

    #[test]
    fn build_noise_keeps_results_and_the_last_snapshot() {
        let mvn = "[INFO] Scanning for projects...\n[INFO] \n[INFO] -----------------< com.x:app >------------------\n\
                   [INFO] Building app 1.0\n[INFO] --- compiler:3.14.1:compile (default-compile) @ app ---\n\
                   [INFO] Recompiling the module because of changed source code.\n[INFO] Compiling 3 source files with javac\n\
                   [ERROR] /p/A.java:[7,30] incompatible types\n[WARNING] deprecated API\n[INFO] Tests run: 4, Failures: 1\n\
                   [INFO] ------------------------------------------------------------------------\n[INFO] BUILD FAILURE\n";
        let (body, _) = super::build_noise(mvn).unwrap();
        for keep in ["Building app 1.0", "[ERROR] /p/A.java:[7,30] incompatible types", "[WARNING] deprecated API",
                     "Tests run: 4, Failures: 1", "BUILD FAILURE", "-----< com.x:app >-----"] {
            assert!(body.contains(keep), "{keep} missing: {body}");
        }
        assert!(!body.contains("Compiling 3 source") && !body.contains("--- compiler"), "{body}");
        let pnpm = ".../p | Progress: resolved 1, reused 0, downloaded 0, added 0\n.../p | +306 ++++\n\
                    .../p | Progress: resolved 306, reused 306, downloaded 0, added 82\n.../p | Progress: resolved 306, reused 306, downloaded 0, added 306, done\nDone in 3.4s\n";
        let (body, _) = super::build_noise(pnpm).unwrap();
        assert_eq!(body.matches("Progress:").count(), 1, "{body}");
        assert!(body.contains("added 306, done") && body.contains("+306") && body.contains("Done in 3.4s"));
    }

    #[test]
    fn phpunit_rspec_composer_keep_every_failure() {
        let php = "PHPUnit 12.5.4 by Sebastian Bergmann and contributors.\n\n...............................................................  63 / 130 ( 48%)\n\
                   .....F.........................................................  126 / 130 ( 96%)\n....  130 / 130 (100%)\n\n\
                   There was 1 failure:\n\n1) A\\BTest::testX\nFailed asserting that 2 is identical to 3.\n\n/app/src/BTest.php:12\n\n\
                   FAILURES!\nTests: 130, Assertions: 200, Failures: 1.\n";
        let body = run_tests(php);
        assert!(!body.contains("63 / 130") && body.contains(".....F...") && body.contains("BTest.php:12") && body.contains("Tests: 130"), "{body}");
        let mut doc = String::from("\nFactoryBot\n");
        for i in 0..12 {
            doc.push_str(&format!("  sequence {i}\n    works with integers\n    works with dates\n"));
        }
        doc.push_str("  set_sequence\n    collides (FAILED - 1)\n    later (PENDING: not yet)\n\nFailures:\n\n  1) FactoryBot collides\n     \
                      expected: 2\n          got: 3\n     # ./spec/a_spec.rb:9\n\nFinished in 1.2 seconds\n38 examples, 1 failure, 1 pending\n\n\
                      Failed examples:\n\nrspec ./spec/a_spec.rb:9 # FactoryBot collides\n");
        let body = run_tests(&doc);
        assert!(!body.contains("works with integers") && body.contains("collides (FAILED - 1)") && body.contains("later (PENDING"), "{body}");
        assert!(body.contains("expected: 2") && body.contains("a_spec.rb:9") && body.contains("38 examples, 1 failure"), "{body}");
        let comp = "  - Downloading league/uri (7.5.1)\n  - Downloading psr/log (3.0.2)\n  - Installing league/uri (7.5.1): Extracting archive\n\
                    \x20 - Installing psr/log (3.0.2): Extracting archive\n  - Downloading x/y (1.0)\nGenerating autoload files\n";
        let (body, _) = super::build_noise(comp).unwrap();
        assert!(!body.contains("Downloading league/uri") && body.contains("Installing psr/log (3.0.2)") && body.contains("Downloading x/y (1.0)"), "{body}");
    }

    #[test]
    fn a11y_keeps_named_nodes_refs_urls_and_rows() {
        let mut t = String::from("### Snapshot\n```yaml\n- table [ref=e1]:\n  - rowgroup [ref=e2]:\n");
        for i in 0..12 {
            t.push_str(&format!("    - row [ref=r{i}]:\n      - cell [ref=c{i}]:\n        - generic [ref=g{i}]:\n          - link \"Story {i}\" [ref=l{i}] [cursor=pointer]:\n            - /url: item?id={i}\n          - text: \"|\"\n          - generic [ref=k{i}] [cursor=pointer]: hide\n"));
        }
        t.push_str("```\n");
        assert_eq!(super::kind(&t), Some("a11y"));
        let (body, _) = super::a11y(&t).unwrap();
        for keep in ["- table [ref=e1]:", "  - row [ref=r3]:", "    - link \"Story 3\" [ref=l3]:", "      - /url: item?id=3", "[ref=k3] [cursor=pointer]: hide"] {
            assert!(body.contains(keep), "{keep} missing:\n{body}");
        }
        assert!(!body.contains("rowgroup") && !body.contains("cell [ref") && !body.contains("[ref=g3]") && !body.contains("text: \"|\""), "{body}");
    }

    #[test]
    fn psql_tables_lose_only_padding() {
        let text = " id |   name    | price 
----+-----------+-------
  1 | Balls     |  0.99
  2 | Fast As a |  1.99
(2 rows)

";
        assert_eq!(super::kind(text), Some("psql"));
        let (body, _) = super::psql(text).unwrap();
        assert_eq!(body, "id | name | price
---
1 | Balls | 0.99
2 | Fast As a | 1.99
(2 rows)

");
    }

    #[test]
    fn path_lists_group_by_folder_losslessly() {
        let mut v: Vec<String> = (0..12).map(|i| format!("/work/click/src/click/m{i}.py")).collect();
        v.extend((0..10).map(|i| format!("/work/click/tests/test_{i}.py")));
        let text = v.join("
");
        assert_eq!(super::kind(&text), Some("paths"));
        let (body, _) = super::paths(&text).unwrap();
        assert!(body.starts_with("/work/click/  (every path below starts here)
src/click/
  m0.py"), "{body}");
        assert!(body.contains("tests/
  test_0.py") && body.matches("  m").count() == 12, "{body}");
        assert_eq!(super::paths("not
a
path list"), None);
    }

    #[test]
    fn go_repeats_within_a_failing_test_are_counted() {
        let rep = "    a_test.go:65: flag \"bytes\" does not exist\n";
        let text = format!("--- FAIL: TestA (0.00s)\n{rep}    a_test.go:68: expected \"01\"\n{rep}    a_test.go:68: expected \"0101\"\n{rep}\
                            --- FAIL: TestB (0.00s)\n    b_test.go:3: other\n--- FAIL: TestC (0.00s)\n    c_test.go:9: x\nFAIL\nFAIL\tpkg\t0.1s\n");
        let (body, _) = tests(&text).unwrap();
        assert_eq!(body.matches("does not exist").count(), 1, "{body}");
        assert!(body.contains("[same line 3 times in this test]") && body.contains("expected \"01\"") && body.contains("expected \"0101\""), "{body}");
    }

    #[test]
    fn msbuild_summary_repeats_are_removed_once_shown() {
        let w = r"C:\p\A.cs(7,24): error CS0029: Cannot implicitly convert type 'int' to 'string' [C:\p\A.csproj]";
        let v = r"C:\p\A.cs(15,34): warning CS8602: Dereference of a possibly null reference. [C:\p\A.csproj]";
        let text = format!("  Determining projects to restore...\n{v}\n{w}\n\nBuild FAILED.\n\n{v}\n{w}\n    1 Warning(s)\n    1 Error(s)\n\nTime Elapsed 00:00:01.20\n");
        assert_eq!(super::kind(&text), Some("msbuild"));
        let (body, _) = super::msbuild(&text).unwrap();
        assert_eq!(body.matches("CS0029").count(), 1);
        assert_eq!(body.matches("CS8602").count(), 1);
        assert!(body.contains("    1 Warning(s)") && body.contains("    1 Error(s)") && body.contains("Build FAILED."));
    }
}
