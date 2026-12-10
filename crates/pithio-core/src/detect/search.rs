//! Search results (`grep -rn`, `git grep -n`, `rg -n`): lines `path:line:text` (and `path-line-text` context lines,
//! `--` between groups). The path repeats on every match, so the contract's level 1 writes each file's path once and its
//! matches under it as `line: text` (decoded and compared before use). When that is still over the budget, level 3:
//! every file with its match count and line numbers, the first matches of each file exactly, the rest fetchable.

use crate::formats::text;
use crate::formats::tokens::ntok;
use regex::Regex;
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

/// Level 3 within `budget` tokens: (view, matches shown, files listed in the index, files in all).
pub fn focused(text: &str, budget: usize) -> Option<(String, usize, usize, usize)> {
    let mut files: Vec<(&str, Vec<(usize, &str)>)> = Vec::new();
    for l in text.split('\n') {
        if let Some((path, num, ':', rest)) = parse(l) {
            let n: usize = num.parse().ok()?;
            match files.iter_mut().find(|(p, _)| *p == path) {
                Some((_, v)) => v.push((n, rest)),
                None => files.push((path, vec![(n, rest)])),
            }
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
        let mut out: Vec<String> = Vec::new();
        out.push(format!("[every file with its number of matches and their line numbers ({} files):]", files.len()));
        for (p, v) in files.iter().take(index_files) {
            let mut nums: Vec<usize> = v.iter().map(|(n, _)| *n).collect();
            nums.sort_unstable();
            out.push(format!("{p} ({}): {}", v.len(), ranges(&nums)));
        }
        if index_files < files.len() {
            let rest: usize = files[index_files..].iter().map(|(_, v)| v.len()).sum();
            out.push(format!("[… {} more files with {rest} matches NOT listed]", files.len() - index_files));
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
