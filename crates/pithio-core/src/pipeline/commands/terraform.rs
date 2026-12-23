use super::{blank, digits_re};
use crate::formats::text;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

re!(
    tf_progress_re,
    r"^(\S+): (Creating|Destroying|Modifying|Reading|Still (creating|destroying|modifying|reading))\.\.\.( \[[^\]]*\])?$"
);

re!(tf_done_re, r"^(\S+): (Creation|Destruction|Modifications|Read) complete");

re!(tf_block_re, r"^  # (\S+) (will be|must be) (.+)$");

re!(tf_index_re, r"\[[^\]]*\]$");

/// Apply: progress lines of resources whose "... complete" line exists are removed. Plan: a run of 3+ instances of
/// one resource (count) whose blocks differ only in numbers keeps its first and last block in full and names every
/// instance in between. Everything else stays.
pub fn terraform(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let done: HashSet<&str> =
        lines.iter().filter_map(|l| tf_done_re().captures(l).map(|c| c.get(1).unwrap().as_str())).collect();
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if tf_block_re().is_match(lines[i]) {
            if let Some(k) =
                lines[i + 1..].iter().take_while(|l| !tf_block_re().is_match(l)).position(|l| *l == "    }")
            {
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
                .map(|m| tf_block_re().captures(lines[blocks[m].0]).unwrap().get(1).unwrap().as_str().to_string())
                .collect();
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
            out.push(format!(
                "  # pithio: {} more, same as the block above apart from numbers: {}",
                names.len(),
                names.join(", ")
            ));
        }
    }
    if progress + folded == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if folded > 0 {
        parts.push(format!(
            "{} of counted instances shown by name only (each the same as its neighbours apart from numbers)",
            text::count(folded, "plan block")
        ));
    }
    if progress > 0 {
        parts.push(format!(
            "{} of resources whose 'complete' line is kept",
            text::count(progress, "'Creating... / Still creating...' line")
        ));
    }
    let note = format!("{}; errors, the plan summary and outputs kept in full", parts.join("; "));
    Some((out.join("\n"), note))
}
