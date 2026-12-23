//! Views that show some lines of the original with their line numbers: log digests and outlines. What they show must be
//! the line with that number, and what they leave out must be announced.
use crate::formats::patterns;
use crate::pipeline::line_kind;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

re!(shown_line, r"^ *([0-9]+): (.*)$");
re!(gap, r"^\[… lines? ([0-9]+)(?:-([0-9]+))? NOT shown");
re!(kinds_shown, r"first line of ([0-9]+) of the ([0-9]+) kinds");
re!(kind_row, r"^ *[0-9]+x lines ([0-9]+)-[0-9]+(?: !)?: (.*)$");
re!(rarer, r"(?m)^\[… [0-9]+ rarer kinds \([0-9]+ lines\) NOT listed\]$");
re!(frame, r#"^\s*File "[^"]+", line [0-9]+|^\s+at \S.*(?:\(|:[0-9]+)|^\s+\S+\.go:[0-9]+"#);

const CUT_AT: usize = 80;

/// Whether a view of this method shows lines with their numbers, and whether it announces every gap.
pub fn announces_gaps(method: &str) -> Option<bool> {
    match method.split('(').next().unwrap_or("") {
        "logs-digest" | "fields-digest" | "config-outline" => Some(true),
        "code-outline" => Some(false),
        _ => None,
    }
}

/// None when every numbered line of `shown` is that line of `original` (or a marked cut of it) and, for a view that
/// announces its gaps, every other line that is not blank lies in one; else what is wrong.
pub fn differs(original: &str, shown: &str, gaps: bool) -> Option<&'static str> {
    let plain = patterns::terminal_codes().replace_all(original, "");
    let (lines, bare): (Vec<&str>, Vec<&str>) = (original.split('\n').collect(), plain.split('\n').collect());
    let mut covered = HashSet::new();
    for line in shown.split('\n') {
        if let Some(c) = shown_line().captures(line) {
            let Some(at) = c[1].parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|&i| i < lines.len())
            else {
                return Some("a line number beyond the original");
            };
            let text = c.get(2).map_or("", |m| m.as_str());
            let cut = text.strip_suffix('…').filter(|start| start.chars().count() >= CUT_AT);
            let same =
                |source: &str| source.trim_end() == text.trim_end() || cut.is_some_and(|s| source.starts_with(s));
            if !same(lines[at]) && !bare.get(at).is_some_and(|l| same(l)) {
                return Some("a numbered line differs from the original");
            }
            covered.insert(at);
        } else if let Some(c) = gap().captures(line) {
            let from = c[1].parse::<usize>().unwrap_or(0);
            let to = c.get(2).map_or(from, |m| m.as_str().parse().unwrap_or(0));
            covered.extend((from..=to.min(lines.len())).filter_map(|n| n.checked_sub(1)));
        }
    }
    let silent = gaps && (0..lines.len()).any(|i| !covered.contains(&i) && !bare[i].trim().is_empty());
    silent.then_some("lines left out without a note")
}

/// Whether the note of a log digest declares that `line` is left out: it shows the first line of every kind (or says
/// how many kinds it leaves out), every line naming a problem when it says so, and every different line of a stack
/// trace unless it says that some are missing. A line that names no problem is declared when its kind is in the list of
/// kinds, or when the list says that it leaves out the rarer ones. `held` are the lines of the original found in the
/// view, `original` all of them.
pub fn declared_by_digest(line: &str, shown: &str, held: &HashSet<String>, original: &[&str]) -> bool {
    let note = shown.lines().find(|l| l.contains("level 3, focused: ")).unwrap_or("");
    if !note.contains("first line of") {
        return false;
    }
    if frame().is_match(line) {
        return note.contains(" of the stack traces NOT shown");
    }
    if note.contains("every line naming a problem") && patterns::names_problem(line) {
        return false;
    }
    if kinds_shown().captures(note).is_some_and(|c| c[1] != c[2]) {
        return true;
    }
    let kind = line_kind(line.trim_end());
    let listed = |c: regex::Captures| {
        let first = c[1].parse::<usize>().ok().and_then(|n| original.get(n.checked_sub(1)?));
        let row = &c[2];
        first.is_some_and(|l| line_kind(l.trim_end()) == kind)
            && (row == kind || row.strip_suffix('…').is_some_and(|start| kind.starts_with(start)))
    };
    if !patterns::names_problem(line)
        && (rarer().is_match(shown) || shown.lines().filter_map(|l| kind_row().captures(l)).any(listed))
    {
        return true;
    }
    held.iter().any(|l| line_kind(l.trim_end()) == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_numbered_view_must_hold_true_lines_and_announce_its_gaps() {
        let long = format!("ERROR {}", "x".repeat(300));
        let original = format!("start\n\nstep 1\nstep 2\n{long}\nend");
        let cut: String = long.chars().take(160).collect();
        let good = format!("1: start\n[… lines 3-4 NOT shown: 2 lines]\n5: {cut}…\n6: end");
        assert_eq!(differs(&original, &good, true), None);
        for (from, to, gaps) in [
            ("6: end", "6: End", false),
            ("5: ERROR", "4: ERROR", false),
            ("6: end", "9: end", false),
            ("lines 3-4", "lines 3-3", true),
            ("[… lines 3-4 NOT shown: 2 lines]\n", "", true),
        ] {
            assert!(differs(&original, &good.replace(from, to), gaps).is_some(), "{from} -> {to}");
        }
        assert_eq!(differs(&original, "    1: start", false), None);
    }

    #[test]
    fn a_digest_declares_repeats_of_a_kind_but_never_a_hidden_frame_or_problem() {
        let original = ["job 1 failed at a.py:3:", "  File \"a.py\", line 3, in run", "opened b.py:7", "opened b.py:9"];
        let held = [original[0], original[1]].map(String::from).into();
        let declared = |line: &str, note: &str| {
            declared_by_digest(line, &format!("[pithio: NOTE level 3, focused: {note}]"), &held, &original)
        };
        let first = "the first line of every kind of line naming a problem";
        assert!(declared("job 2 failed at a.py:9:", first));
        assert!(!declared("disk 2 failed at a.py:9:", first));
        assert!(!declared("job 2 failed at a.py:9:", "every line naming a problem"));
        assert!(!declared("  File \"a.py\", line 9, in run", first));
        let partly = format!("{first}; 3 different lines of the stack traces NOT shown");
        assert!(declared("  File \"a.py\", line 9, in run", &partly));
        assert!(declared("disk full, failed", "the first line of 3 of the 9 kinds of line naming a problem"));
        assert!(!declared("opened b.py:9", first));
        assert!(declared("opened b.py:9", &format!("{first}]\n    2x lines 3-4: opened b.py:#\n[")));
        assert!(!declared("opened b.py:9", &format!("{first}]\n    2x lines 1-4: opened b.py:#\n[")));
        let rarer = format!("{first}]\n[… 8 rarer kinds (8 lines) NOT listed");
        assert!(declared("opened c.rs:9", &rarer) && !declared("disk 2 failed at a.py:9:", &rarer));
    }
}
