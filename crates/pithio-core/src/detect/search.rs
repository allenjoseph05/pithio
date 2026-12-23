//! Search results (`grep -rn`, `git grep -n`, `rg -n`): lines `path:line:text` (and `path-line-text` context lines,
//! `--` between groups). The path repeats on every match, so the contract's level 1 writes each file's path once and its
//! matches under it as `line: text` (decoded and compared before use). When that is still over the budget, level 3:
//! every file with its match count and line numbers, the first matches of each file exactly, the rest fetchable.

use crate::formats::text;
use crate::formats::tokens::ntok;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(crate) fn parse(l: &str) -> Option<(&str, &str, char, &str)> {
    static M: OnceLock<Regex> = OnceLock::new();
    static C: OnceLock<Regex> = OnceLock::new();
    let m = M.get_or_init(|| Regex::new(r"^([^\s:]+?):(\d+):(.*)$").unwrap());
    let c = C.get_or_init(|| Regex::new(r"^([^\s:]+?)-(\d+)-(.*)$").unwrap());
    let (caps, sep) = match m.captures(l) {
        Some(x) => (x, ':'),
        None => (c.captures(l)?, '-'),
    };
    let (path, num, rest) = (caps.get(1)?.as_str(), caps.get(2)?.as_str(), caps.get(3)?.as_str());
    static EXT: OnceLock<Regex> = OnceLock::new();
    let ext = EXT.get_or_init(|| Regex::new(r"\.[A-Za-z][A-Za-z0-9]{0,7}$").unwrap());
    if !(path.contains('/') || path.contains('\\') || ext.is_match(path)) {
        return None;
    }
    Some((path, num, sep, rest))
}

/// Search results when at least 30 lines and 90 % of the non-blank lines are result lines or `--`.
pub fn is_search(text: &str) -> bool {
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 30 {
        return false;
    }
    let ok = lines.iter().filter(|l| **l == "--" || parse(l).is_some()).count();
    if ok * 10 < lines.len() * 9 {
        return false;
    }
    let parsed: Vec<(&str, usize)> =
        lines.iter().filter_map(|l| parse(l)).filter_map(|(p, n, _, _)| n.parse().ok().map(|n| (p, n))).collect();
    let pairs: Vec<bool> = parsed.windows(2).filter(|w| w[0].0 == w[1].0).map(|w| w[1].1 > w[0].1).collect();
    pairs.is_empty() || pairs.iter().filter(|b| **b).count() * 100 >= pairs.len() * 95
}

/// Level 1: each run of results from one file under its path. None when a line is neither a result nor `--` (it
/// could not be told apart from a path line), or the view does not give back every line.
pub fn grouped(text: &str) -> Option<(String, usize, usize)> {
    let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + lines.len() / 4);
    let mut cur: Option<&str> = None;
    let (mut files, mut matches) = (0usize, 0usize);
    for l in &lines {
        if *l == "--" {
            out.push("  --".to_string());
            continue;
        }
        let (path, num, sep, rest) = parse(l)?;
        if cur != Some(path) {
            out.push(path.to_string());
            cur = Some(path);
            files += 1;
        }
        matches += (sep == ':') as usize;
        out.push(format!("  {num}{sep} {rest}"));
    }
    let mut back: Vec<String> = Vec::with_capacity(lines.len());
    let mut path = "";
    for o in &out {
        if let Some(rest) = o.strip_prefix("  ") {
            if rest == "--" {
                back.push("--".into());
                continue;
            }
            let i = rest.find([':', '-'])?;
            let (num, after) = rest.split_at(i);
            let sep = after.chars().next()?;
            back.push(format!("{path}{sep}{num}{sep}{}", after[1..].strip_prefix(' ')?));
        } else {
            path = o;
        }
    }
    if back.len() != lines.len() || back.iter().zip(&lines).any(|(a, b)| a != b) {
        return None;
    }
    Some((out.join("\n"), files, matches))
}

fn ranges(nums: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < nums.len() {
        let mut j = i;
        while j + 1 < nums.len() && nums[j + 1] == nums[j] + 1 {
            j += 1;
        }
        out.push(if j > i { format!("{}-{}", nums[i], nums[j]) } else { nums[i].to_string() });
        i = j + 1;
    }
    out.join(",")
}

const OTHER_LINES: usize = 10;

/// Level 3 within `budget` tokens: (view, matches shown, files listed in the index, files in all).
pub fn focused(text: &str, budget: usize) -> Option<(String, usize, usize, usize)> {
    static ANY: OnceLock<Regex> = OnceLock::new();
    let any = ANY.get_or_init(|| Regex::new(r"^((?:[A-Za-z]:)?[^:]{1,300}?):(\d+):(.*)$").unwrap());
    let any_file = |l| {
        let c = any.captures(l)?;
        Some((c.get(1)?.as_str(), c.get(2)?.as_str(), ':', c.get(3)?.as_str()))
    };
    let mut files: Vec<(&str, Vec<(usize, &str)>)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    let (mut context, mut others) = (0, Vec::new());
    for l in text.split('\n').filter(|l| !l.trim().is_empty() && *l != "--") {
        match parse(l).or_else(|| any_file(l)) {
            Some((path, num, ':', rest)) => {
                let n: usize = num.parse().ok()?;
                let file = *at.entry(path).or_insert_with(|| {
                    files.push((path, Vec::new()));
                    files.len() - 1
                });
                files[file].1.push((n, rest));
            }
            Some(_) => context += 1,
            None => others.push(l),
        }
    }
    if files.is_empty() {
        return None;
    }
    let cut = |s: &str| {
        if text::len(s) > 200 {
            format!("{}…", s.chars().take(200).collect::<String>())
        } else {
            s.to_string()
        }
    };
    let render = |per_file: usize, index_files: usize| -> String {
        let mut out: Vec<String> = others.iter().take(OTHER_LINES).map(|l| cut(l)).collect();
        if others.len() > OTHER_LINES {
            let more = text::count(others.len() - OTHER_LINES, "more line");
            out.push(format!("[… {more} without a match NOT shown]"));
        }
        if context > 0 {
            out.push(format!("[… {} around the matches NOT shown]", text::count(context, "line")));
        }
        out.push(if index_files < files.len() {
            format!(
                "[{index_files} of the {} files, each with its number of matches and their line numbers:]",
                files.len()
            )
        } else {
            format!(
                "[every file with its number of matches and their line numbers ({}):]",
                text::count(files.len(), "file")
            )
        });
        for (p, v) in files.iter().take(index_files) {
            let mut nums: Vec<usize> = v.iter().map(|(n, _)| *n).collect();
            nums.sort_unstable();
            out.push(format!("{p} ({}): {}", v.len(), ranges(&nums)));
        }
        if index_files < files.len() {
            let rest: usize = files[index_files..].iter().map(|(_, v)| v.len()).sum();
            let es = if rest == 1 { "" } else { "es" };
            out.push(format!(
                "[… {} with {rest} match{es} NOT listed]",
                text::count(files.len() - index_files, "more file")
            ));
        }
        if per_file > 0 {
            out.push(format!("[the first {per_file} match{} of each file:]", if per_file > 1 { "es" } else { "" }));
            for (p, v) in &files {
                out.push(p.to_string());
                for (n, t) in v.iter().take(per_file) {
                    out.push(format!("  {n}: {}", cut(t)));
                }
            }
        }
        out.join("\n")
    };
    for per_file in [5, 3, 2, 1, 0] {
        let v = render(per_file, files.len());
        if ntok(&v) <= budget {
            let shown = files.iter().map(|(_, m)| m.len().min(per_file)).sum();
            return Some((v, shown, files.len(), files.len()));
        }
    }
    let (mut lo, mut hi) = (1usize, files.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&render(0, mid)) <= budget {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    Some((render(0, lo), 0, lo, files.len()))
}
