//! Field-structured lines: every line the same fields once quotes and brackets are respected (access logs:
//! `IP - - [time] "GET /path HTTP/1.1" 200 1234 "referer" "agent"`; listings: `ls -l`). Their values are the data, so
//! they are never folded like a log. Whole when they fit; otherwise the contract's level 3: counts per field, the
//! lines worth reading shown exactly with their line numbers (the first and last, every problem line, every line with
//! a rare value), and the values of the field that tells the lines apart, for the lines not shown.

use crate::formats::text;
use crate::formats::tokens::ntok;
use indexmap::IndexMap;
use std::collections::BTreeSet;

/// A line split at runs of spaces, a `"..."` or `[...]` field kept whole.
pub fn split(line: &str) -> Vec<&str> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        let close = match b[i] {
            b'"' => Some(b'"'),
            b'[' => Some(b']'),
            _ => None,
        };
        if let Some(c) = close {
            i += 1;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
        }
        while i < b.len() && b[i] != b' ' {
            i += 1;
        }
        out.push(&line[start..i.min(b.len())]);
    }
    out
}

/// The lines' fields when at least 20 non-blank lines and 90 % of them have the same number of fields (4 or more),
/// and the shape is a record, not prose: a quoted or bracketed field on most lines (access logs), or no free text
/// (listings: 6 or more short fields).
pub fn structured<'a>(lines: &[&'a str]) -> Option<Vec<Option<Vec<&'a str>>>> {
    let rows: Vec<Option<Vec<&str>>> =
        lines.iter().map(|l| if l.trim().is_empty() { None } else { Some(split(l)) }).collect();
    let present: Vec<&Vec<&str>> = rows.iter().flatten().collect();
    if present.len() < 20 {
        return None;
    }
    let mut freq: IndexMap<usize, usize> = IndexMap::new();
    for r in &present {
        *freq.entry(r.len()).or_insert(0) += 1;
    }
    let (&width, &n) = freq.iter().max_by_key(|(w, c)| (**c, **w))?;
    if width < 4 || n * 10 < present.len() * 9 {
        return None;
    }
    let same: Vec<&&Vec<&str>> = present.iter().filter(|r| r.len() == width).collect();
    let words = |r: &Vec<&str>| {
        let mut run = 0;
        r.iter().any(|f| {
            let plain = !f.starts_with(['"', '[']) && f.len() >= 2 && f.chars().all(|c| c.is_ascii_lowercase());
            run = if plain { run + 1 } else { 0 };
            run >= 3
        })
    };
    if same.iter().filter(|r| words(r)).count() * 10 >= same.len() * 2 {
        return None;
    }
    let quoted = same.iter().filter(|r| r.iter().any(|f| f.starts_with('"') && f.len() > 2)).count();
    let names_lines = (0..width).any(|k| {
        let vals: std::collections::HashSet<&str> = same.iter().map(|r| r[k]).collect();
        vals.len() * 10 >= same.len() * 6
            && same.iter().filter(|r| r[k].chars().any(|c| c.is_alphabetic())).count() * 10 >= same.len() * 5
    });
    static OPENS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let opens = OPENS.get_or_init(|| {
        regex::Regex::new(concat!(
            r"^\[?(\d{4}-\d{2}-\d{2}|\d{2}/\d{2}/\d{2,4}|\d{2}:\d{2}:\d{2}|\d{8}|",
            r"(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\b|(INFO|WARN|WARNING|ERROR|DEBUG|TRACE|NOTICE|FATAL)\b)"
        ))
        .unwrap()
    });
    let loglike = same
        .iter()
        .filter(|r| {
            r.first().is_some_and(|f| opens.is_match(f))
                || r.iter().any(|f| {
                    matches!(
                        f.trim_matches(['[', ']', ':']),
                        "INFO" | "WARN" | "WARNING" | "ERROR" | "DEBUG" | "TRACE" | "NOTICE" | "FATAL"
                    )
                })
        })
        .count();
    let short = if loglike * 10 >= same.len() * 3 {
        0
    } else {
        same.iter().filter(|r| r.iter().all(|f| text::len(f) <= 60)).count()
    };
    if quoted * 10 >= same.len() * 8 || (width >= 6 && names_lines && short * 10 >= same.len() * 9) {
        Some(rows)
    } else {
        None
    }
}

fn problem(l: &str) -> bool {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(
            r"(?i)fail|error|exception|denied|refused|timeout|invalid|forbidden|unauthori[sz]ed|fatal|critical",
        )
        .unwrap()
    })
    .is_match(l)
}

/// The level 3 view within `budget` tokens. Returns (view, what it shows).
pub fn digest(lines: &[&str], rows: &[Option<Vec<&str>>], budget: usize) -> (String, String) {
    let width = rows
        .iter()
        .flatten()
        .map(Vec::len)
        .fold(IndexMap::<usize, usize>::new(), |mut m, w| {
            *m.entry(w).or_insert(0) += 1;
            m
        })
        .into_iter()
        .max_by_key(|(w, c)| (*c, *w))
        .map(|(w, _)| w)
        .unwrap_or(0);
    let full: Vec<(usize, &Vec<&str>)> =
        rows.iter().enumerate().filter_map(|(i, r)| r.as_ref().filter(|r| r.len() == width).map(|r| (i, r))).collect();
    let n = full.len();
    let mut counts: Vec<IndexMap<&str, usize>> = vec![IndexMap::new(); width];
    for (_, r) in &full {
        for (k, f) in r.iter().enumerate() {
            *counts[k].entry(*f).or_insert(0) += 1;
        }
    }
    let mut facets: Vec<String> = Vec::new();
    let mut rare: IndexMap<usize, usize> = IndexMap::new();
    for (k, c) in counts.iter().enumerate() {
        if c.len() == 1 {
            continue;
        }
        let mut v: Vec<(&&str, &usize)> = c.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let show = |x: &[(&&str, &usize)]| {
            x.iter().map(|(s, n)| format!("{} {n}", crate::detect::fields::cut(s, 60))).collect::<Vec<_>>().join(", ")
        };
        if c.len() <= 20 {
            facets.push(format!("field {}: {}", k + 1, show(&v)));
            for (val, cnt) in &v {
                if **cnt * 50 <= n && **cnt <= 20 {
                    for (i, _) in full.iter().filter(|(_, r)| r[k] == **val) {
                        let e = rare.entry(*i).or_insert(**cnt);
                        *e = (*e).min(**cnt);
                    }
                }
            }
        } else {
            let rest = c.len() - 10.min(c.len());
            facets.push(format!(
                "field {}: {} distinct values; most frequent: {}{}",
                k + 1,
                c.len(),
                show(&v[..10.min(v.len())]),
                if rest > 0 { format!(", and {rest} other values") } else { String::new() }
            ));
        }
    }
    let ident = (0..width)
        .filter(|&k| counts[k].len() * 10 >= n * 3 && counts[k].keys().all(|s| text::len(s) <= 120))
        .max_by_key(|&k| counts[k].len());
    let blank: Vec<bool> = lines.iter().map(|l| l.trim().is_empty()).collect();
    let total = lines.len();
    let edges: Vec<usize> = (0..total.min(3)).chain(total.saturating_sub(3)..total).filter(|i| !blank[*i]).collect();
    let problems: Vec<usize> = (0..total).filter(|&i| !blank[i] && problem(lines[i])).collect();
    let render = |sel: &BTreeSet<usize>, idx_chars: usize| -> String {
        let mut out =
            vec![format!("[{} lines of {width} fields; values per field, most frequent first, with their counts]", n)];
        out.extend(facets.iter().cloned());
        let mut next = 0;
        for &i in sel {
            if i > next {
                out.push(gap(&blank, &problems, next, i));
            }
            out.push(format!("{}: {}", i + 1, cut(lines[i], 400)));
            next = i + 1;
        }
        if next < total {
            out.push(gap(&blank, &problems, next, total));
        }
        if let (Some(k), true) = (ident, idx_chars > 0) {
            let mut list = String::new();
            let mut listed = 0;
            let hidden: Vec<(usize, &str)> =
                full.iter().filter(|(i, _)| !sel.contains(i)).map(|(i, r)| (*i, r[k])).collect();
            for (i, v) in &hidden {
                let item = format!("{} ({})", cut(v, 80), i + 1);
                if text::len(&list) + text::len(&item) > idx_chars {
                    break;
                }
                if !list.is_empty() {
                    list.push_str(", ");
                }
                list.push_str(&item);
                listed += 1;
            }
            let more =
                if listed < hidden.len() { format!(", and {} more", hidden.len() - listed) } else { String::new() };
            out.push(format!("[field {} of the lines NOT shown, with their line numbers: {list}{more}]", k + 1));
        }
        let ipv4 = crate::formats::patterns::ipv4();
        let mut ips: IndexMap<&str, usize> = IndexMap::new();
        for (_, l) in lines.iter().enumerate().filter(|(i, _)| !sel.contains(i)) {
            for m in ipv4.find_iter(l) {
                *ips.entry(m.as_str()).or_insert(0) += 1;
            }
        }
        if !ips.is_empty() && idx_chars > 0 {
            let total = ips.len();
            let mut v: Vec<(&str, usize)> = ips.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let list = v.iter().take(60).map(|(ip, c)| format!("{ip} ({c})")).collect::<Vec<_>>().join(", ");
            let more = if total > 60 { format!(", and {} more", total - 60) } else { String::new() };
            out.push(format!("[addresses in the lines NOT shown, with their counts: {list}{more}]"));
        }
        out.join("\n")
    };
    let mut wanted: Vec<usize> = edges.clone();
    wanted.extend(problems.iter().copied());
    let mut by_rarity: Vec<(usize, usize)> = rare.iter().map(|(i, c)| (*c, *i)).collect();
    by_rarity.sort_unstable();
    wanted.extend(by_rarity.into_iter().map(|(_, i)| i));
    let mut seen = BTreeSet::new();
    wanted.retain(|i| seen.insert(*i));
    let fits = |k: usize, idx: usize| ntok(&render(&wanted[..k].iter().copied().collect(), idx)) <= budget;
    if !fits(0, 0) {
        return (render(&BTreeSet::new(), 0), "counts per field only".into());
    }
    let (mut lo, mut hi) = (0usize, wanted.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid, 0) {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    let idx = [4000, 2000, 1000, 500].into_iter().find(|&i| fits(lo, i)).unwrap_or(0);
    let sel: BTreeSet<usize> = wanted[..lo].iter().copied().collect();
    let how = format!("counts of every value of the fields with few values and the most frequent of the others; {} of the {} \
                       lines worth reading (the first and last, lines naming a problem, lines with a rare value, rarest first) shown \
                       exactly{}", lo, wanted.len(), if idx > 0 { "; the identifying field and the addresses of the lines not shown" } else { "" });
    (render(&sel, idx), how)
}

fn gap(blank: &[bool], problems: &[usize], a: usize, z: usize) -> String {
    let k = (a..z).filter(|&i| !blank[i]).count();
    let p = problems.iter().filter(|&&i| i >= a && i < z).count();
    let p = if p > 0 { format!(", {p} of them naming a problem") } else { String::new() };
    format!("[… lines {}-{} NOT shown: {k} lines{p}]", a + 1, z)
}

pub fn cut(s: &str, max: usize) -> String {
    if text::len(s) > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s.to_string()
    }
}
