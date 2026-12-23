use super::{blank, commit_re, diff_git_re, DIFF_CONTEXT, LOG_BODIES};
use crate::formats::text;
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

re!(stat_graph_re, r"^( .* \| +[0-9]+) [+-]+$");

re!(hunk_nums_re, r"^@@ -([0-9]+)(,[0-9]+)? \+([0-9]+)(,[0-9]+)? @@(.*)$");

re!(trailer_re, r"^    [A-Za-z-]+-[Bb]y: ");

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
            commits.push(Commit {
                sha: m.get(1).unwrap().as_str(),
                refs: m.get(2).map_or("", |g| g.as_str()),
                head: Vec::new(),
                msg: Vec::new(),
                rest: Vec::new(),
            });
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
    let authors: BTreeSet<&str> =
        commits.iter().flat_map(|c| c.head.iter().copied().filter(|h| h.starts_with("Author: "))).collect();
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
        let all = if commits.len() == 1 { "" } else { "all " };
        parts.push(format!(
            "{all}{} by {}",
            text::count(commits.len(), "commit"),
            &authors.iter().next().unwrap()[8..]
        ));
    }
    if !common.is_empty() {
        let each = common.iter().map(|t| format!("'{}' ({} commits)", text::strip(t), trailer_count[t]));
        parts.push(format!("trailers left out of the messages: {}", each.collect::<Vec<_>>().join(", ")));
    }
    if commits.len() > LOG_BODIES {
        parts.push(format!(
            "full messages for the newest {LOG_BODIES} commits, subject lines for the other {}",
            commits.len() - LOG_BODIES
        ));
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
            let changed: Vec<usize> =
                (0..hunk.len()).filter(|&k| matches!(first_char(hunk[k]), Some('+' | '-'))).collect();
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
    let files = text::count(n_files, "file");
    let context = text::count(dropped_ctx, "unchanged context line");
    let note = format!("{head_note}{files}; {context} dropped (at most {DIFF_CONTEXT} kept around each change); index and ---/+++ header lines removed");
    Some((out.join("\n"), note))
}
