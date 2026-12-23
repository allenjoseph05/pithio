//! Command output with a known structure: compiler diagnostics, git log, unified diffs.
//! Delete redundant lines, never rewrite the lines that carry the answer; every error line is kept.

macro_rules! re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).unwrap())
        }
    };
}

mod builds;
mod diagnostics;
mod git;
mod listings;
mod terraform;
mod test_runs;
#[cfg(test)]
mod tests;

pub(crate) use self::builds::{build_noise, runner_noise};
use self::builds::{docker_build, gradle, msbuild};
use self::diagnostics::diagnostics;
use self::git::{diff, gitlog};
use self::listings::{a11y, paths, psql, tree, tree_outline};
use self::terraform::terraform;
use self::test_runs::{runner, tests, ALL_SHOWN};
pub(crate) use self::test_runs::{squeeze_rule, without_percent_padding};
use super::Input;
use super::{more, put, Outcome, Res, LEVEL1};
use crate::formats::text;
use crate::formats::tokens::ntok;
use regex::Regex;
use std::sync::OnceLock;

pub const LOG_BODIES: usize = 15;

pub const DIFF_CONTEXT: usize = 1;

re!(diag_re, r"^(warning|error)(\[[A-Za-z0-9_]+\])?: (.*)$");

re!(loc_re, r"^[ \t]*--> ([^ \t].*):([0-9]+):([0-9]+)$");

re!(commit_re, r"^commit ([0-9a-f]{40})( \(.*\))?$");

re!(diff_git_re, r"^diff --git a/(.*) b/(.*)$");

re!(hunk_re, r"^@@ -[0-9]+(,[0-9]+)? \+[0-9]+(,[0-9]+)? @@");

re!(cargo_running_re, r"^running [0-9]+ tests?$");

re!(cargo_result_re, r"^test result: ");

re!(pytest_start_re, r"^(=+ test session starts =+|Test session starts \(platform: .*\))$");

re!(tap_ok_re, r"^[ \t]*ok [0-9]+( |$)");

re!(tap_plan_re, r"^[ \t]*(TAP version [0-9]+|1\.\.[0-9]+)$");

re!(tree_re, r"^([ \t│|`]*)(├──|└──|├─┬|└─┬|├─|└─|\+--|`--|\+-\+|`-\+) (.*)$");

fn blank(l: &str) -> bool {
    text::strip(l).is_empty()
}

pub fn kind(text: &str) -> Option<&'static str> {
    let lines0: Vec<&str> = text.split('\n').collect();
    if (lines0.iter().any(|l| cargo_running_re().is_match(l)) && lines0.iter().any(|l| cargo_result_re().is_match(l)))
        || lines0.iter().any(|l| pytest_start_re().is_match(l))
        || (lines0.iter().any(|l| tap_plan_re().is_match(l))
            && lines0.iter().filter(|l| tap_ok_re().is_match(l)).count() >= 3)
        || runner(&lines0).is_some()
    {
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
    if text.contains(" DONE ")
        && lines0.iter().filter(|l| bk_step_re().is_match(l)).count() >= 2
        && docker_build(text).is_some()
    {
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
    let (maybe_diff, maybe_log, maybe_diag) =
        (text.contains("diff --git a/"), text.contains("commit "), text.contains("--> "));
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

re!(digits_re, r"[0-9]+");

re!(bk_step_re, r"^#([0-9]+) \[");

re!(psql_count_re, r"^\([0-9]+ rows?\)$");

pub(super) fn command(inp: &Input, kind: &str) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, .. } = *inp;
    let Some((body, note)) = run(kind, plain) else { return Ok(None) };
    let level = match kind {
        "psql" | "paths" | "tree" => LEVEL1,
        "diagnostics" => "level 2, repeats only",
        "diff" => "level 2, every added and removed line kept",
        "a11y" => "level 2, every named node kept",
        _ => "level 3, focused",
    };
    let handle = put(store, text)?;
    let out = format!("[pithio: NOTE {level}: {note}]\n{body}\n[pithio: original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    let small_gain = (kind == "paths" || note.starts_with(ALL_SHOWN)) && t_out * 100 > t_in * 90;
    if t_out >= t_in || small_gain || t_out > settings.full_view_tokens {
        return if kind == "tree" { outline(inp, &handle) } else { Ok(None) };
    }
    Ok(Some(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("command({kind})") }))
}

fn outline(inp: &Input, handle: &str) -> Res<Option<Outcome>> {
    let Input { plain, t_in, settings, .. } = *inp;
    let Some((body, shown, hidden)) = tree_outline(plain) else { return Ok(None) };
    let note = format!(
        "outline of a tree of {} items: the {shown} top-level items shown, each with the lines of the items nested \
         under it; those {hidden} nested items are NOT shown here, do not guess them: fetch a branch with --start LINE \
         --lines COUNT",
        shown + hidden
    );
    let out =
        format!("[pithio: NOTE level 3, focused: {note}]\n{body}\n[pithio: original {t_in} tokens: {}]", more(handle));
    let t_out = ntok(&out);
    if t_out >= t_in || t_out > settings.full_view_tokens {
        return Ok(None);
    }
    Ok(Some(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "command(tree-outline)".into() }))
}
