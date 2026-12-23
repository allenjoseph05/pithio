use super::listings::common_dir;
use super::{blank, diag_re, loc_re};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

re!(
    cargo_status_re,
    r"^[ \t]{2,}(Compiling|Checking|Finished|Running|Fresh|Building|Blocking|Doc-tests|Locking|Updating|Downloaded|Downloading)[ \t]"
);

re!(ticks_re, r"`[^`]*`");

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
            blocks.push(Block {
                level: Some(level),
                key: Some(format!("{level}{code}: {msg}")),
                loc: None,
                lines: vec![l],
                loc_line: None,
            });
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
        .flat_map(|k| {
            groups[*k][1..]
                .iter()
                .filter(|&&i| blocks[i].lines[0] == first_msg(k))
                .map(|&i| blocks[i].loc.as_deref().unwrap())
        })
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
                let same: Vec<&str> = g[1..]
                    .iter()
                    .filter(|&&i| blocks[i].lines[0] == head)
                    .map(|&i| &blocks[i].loc.as_deref().unwrap()[prefix.len()..])
                    .collect();
                if !same.is_empty() {
                    out.push(format!("[pithio: {} more with this same message at: {}]", same.len(), same.join(", ")));
                }
                let own: Vec<usize> = g[1..].iter().copied().filter(|&i| blocks[i].lines[0] != head).collect();
                if !own.is_empty() {
                    out.push(format!(
                        "[pithio: {} more of this kind, each with its own message (code and help lines not shown):]",
                        own.len()
                    ));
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
    let note = format!("{} more than once ({n_warn} occurrences): the first occurrence of each is shown in full; later occurrences with the same message are listed by location{wher}; later occurrences whose message differs keep their own message and location lines; code snippets and help lines of later occurrences are not shown; errors and warnings that occur once are kept in full; any totals printed by the tool itself are kept as printed", if repeated.len() == 1 { "1 kind of warning occurs".to_string() } else { format!("{} kinds of warning occur", repeated.len()) });
    Some((out.join("\n"), note))
}
