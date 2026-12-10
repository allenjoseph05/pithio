use super::Input;
use super::{more, put, same, Outcome, Res, LEVEL1};
use crate::formats::text;
use crate::formats::tokens::ntok;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

fn fold_repeats(lines: &[&str]) -> (Vec<String>, bool) {
    const MIN_FOLD: usize = 3;
    let ipv4 = crate::formats::patterns::ipv4();
    let addresses = |hidden: &[&str], shown: &[String]| -> String {
        let mut counts: IndexMap<&str, usize> = IndexMap::new();
        for l in hidden {
            for m in ipv4.find_iter(l) {
                *counts.entry(m.as_str()).or_insert(0) += 1;
            }
        }
        counts.retain(|ip, _| !shown.iter().any(|s| s.contains(ip)));
        if counts.is_empty() {
            return String::new();
        }
        let n = counts.len();
        let mut v: Vec<(&str, usize)> = counts.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        let list = v
            .iter()
            .take(100)
            .enumerate()
            .map(|(k, (ip, c))| if k < 20 { format!("{ip} ({c})") } else { ip.to_string() })
            .collect::<Vec<_>>()
            .join(", ");
        if n > 100 {
            format!("; addresses in them: {list}, and {} more", n - 100)
        } else {
            format!("; addresses in them: {list}")
        }
    };
    let event_re = crate::formats::patterns::variable_parts();
    let event = |l: &str| event_re.replace_all(l, "#").into_owned();
    static ERRLINE: OnceLock<Regex> = OnceLock::new();
    let errline = ERRLINE
        .get_or_init(|| Regex::new(r"^(?:E[\s\x1c-\x1f]|>[\s\x1c-\x1f]|[\s\x1c-\x1f]*--> |.*\bassert)").unwrap());
    static FRAME: OnceLock<Regex> = OnceLock::new();
    let frame = FRAME.get_or_init(|| Regex::new(r#"^(?:[\s\x1c-\x1f]*File "[^"\n]*", line [0-9]+|[\s\x1c-\x1f]+at [^\s\x1c-\x1f]|[\s\x1c-\x1f]+[0-9]+: [^\s\x1c-\x1f]|\t[^\s\x1c-\x1f]*\.go:[0-9]+)"#).unwrap());
    static FILELOC: OnceLock<Regex> = OnceLock::new();
    let fileloc = FILELOC.get_or_init(|| Regex::new(r#"[^\s:"'()<>]{1,200}\.[A-Za-z]{1,5}:[0-9]+"#).unwrap());
    let structural = |l: &str| errline.is_match(l) || frame.is_match(l) || fileloc.is_match(l);
    let mut out: Vec<String> = Vec::new();
    let mut lossy = false;
    let mut seen: HashSet<String> = HashSet::new();
    let mut hidden: Vec<&str> = Vec::new();
    let flush = |hidden: &mut Vec<&str>, out: &mut Vec<String>, lossy: &mut bool| {
        if hidden.is_empty() {
            return;
        }
        if hidden.len() < MIN_FOLD {
            out.extend(hidden.iter().map(|l| l.to_string()));
        } else {
            let note = addresses(hidden, out);
            let problems = hidden.iter().filter(|l| crate::formats::patterns::names_problem(l)).count();
            let p = if problems > 0 { format!(", {problems} of them warnings or errors") } else { String::new() };
            out.push(format!(
                "[... {} more lines of the kinds shown above (other numbers){p}{note} ...]",
                hidden.len()
            ));
            *lossy = true;
        }
        hidden.clear();
    };
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let mut j = i;
        while j + 1 < lines.len() && lines[j + 1] == l {
            j += 1;
        }
        if j - i >= 2 {
            flush(&mut hidden, &mut out, &mut lossy);
            out.push(format!("{l}  [repeated {} times]", j - i + 1));
            seen.insert(event(l));
            i = j + 1;
            continue;
        }
        if text::strip(l).is_empty() || structural(l) || seen.insert(event(l)) {
            flush(&mut hidden, &mut out, &mut lossy);
            out.push(l.to_string());
        } else {
            hidden.push(l);
        }
        i += 1;
    }
    flush(&mut hidden, &mut out, &mut lossy);
    (out, lossy)
}

const LEVEL2: &str = "level 2, repeats only: every kind of line is shown, repeats folded with exact counts";

pub(crate) fn line_kind(l: &str) -> String {
    static KIND: OnceLock<Regex> = OnceLock::new();
    let kind_re = KIND.get_or_init(|| {
        Regex::new(concat!(
            r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
            r"|\b(?:\d{1,3}\.){3}\d{1,3}\b|\b(?:0x)?[0-9a-fA-F]{8,}\b|\d+"
        ))
        .unwrap()
    });
    static RUNS: OnceLock<Regex> = OnceLock::new();
    let runs = RUNS.get_or_init(|| Regex::new(r"#(?:[-.:_/,]#)+").unwrap());
    runs.replace_all(&kind_re.replace_all(l, "#"), "#").into_owned()
}

fn errors_first(firsts: &[usize], dec: &[bool], last: Option<usize>) -> (Vec<usize>, usize) {
    let mut ranked: Vec<usize> = firsts.iter().copied().filter(|&i| dec[i]).collect();
    let decisive = ranked.len();
    if let Some(at) = last.and_then(|l| ranked.iter().position(|&i| i == l)) {
        let k = ranked.remove(at);
        ranked.insert(ranked.len().min(1), k);
    }
    ranked.extend(firsts.iter().copied().filter(|&i| !dec[i]));
    (ranked, decisive)
}

fn log_digest(lines: &[&str], budget: usize) -> (String, String) {
    let n = lines.len();
    let kinds: Vec<String> = lines.iter().map(|l| line_kind(l)).collect();
    let prob: Vec<bool> = lines.iter().map(|l| crate::formats::patterns::names_problem(l)).collect();
    let dec: Vec<bool> = lines.iter().map(|l| crate::formats::patterns::decisive().is_match(l)).collect();
    let blank: Vec<bool> = lines.iter().map(|l| l.trim().is_empty()).collect();
    let mut kind_of: IndexMap<&str, (usize, usize, usize)> = IndexMap::new();
    for (i, k) in kinds.iter().enumerate().filter(|(i, _)| !blank[*i]) {
        let e = kind_of.entry(k.as_str()).or_insert((i, i, 0));
        e.1 = i;
        e.2 += 1;
    }
    let cut = |s: &str, max: usize| {
        if text::len(s) > max {
            format!("{}…", s.chars().take(max).collect::<String>())
        } else {
            s.to_string()
        }
    };
    let render = |sel: &BTreeSet<usize>, max_chars: usize| -> String {
        let mut out: Vec<String> = Vec::new();
        let mut next = 0;
        let gap = |a: usize, z: usize| -> String {
            let p = (a..z).filter(|&i| prob[i]).count();
            let p = if p > 0 { format!(", {p} of them naming a problem") } else { String::new() };
            format!("[… lines {}-{} NOT shown: {} lines{p}]", a + 1, z, z - a)
        };
        for &i in sel {
            if i > next {
                out.push(gap(next, i));
            }
            out.push(format!("{}: {}", i + 1, cut(lines[i], max_chars)));
            next = i + 1;
        }
        if next < n {
            out.push(gap(next, n));
        }
        out.join("\n")
    };
    let mut by_count: Vec<(&str, (usize, usize, usize))> = kind_of.iter().map(|(k, v)| (*k, *v)).collect();
    by_count.sort_by_key(|&(_, (f, _, c))| (std::cmp::Reverse(c), f));
    let table = |k: usize| -> String {
        let mut out = vec![format!("[kinds of line ({} in all), most frequent first: count, first and last line, the line with ids and numbers as #; \
                                    ! = names a problem]", by_count.len())];
        for (t, (f, l, c)) in by_count.iter().take(k) {
            out.push(format!("{c:>5}x lines {}-{}{}: {}", f + 1, l + 1, if prob[*f] { " !" } else { "" }, cut(t, 240)));
        }
        if k < by_count.len() {
            let rest: usize = by_count[k..].iter().map(|(_, (_, _, c))| c).sum();
            out.push(format!("[… {} rarer kinds ({rest} lines) NOT listed]", by_count.len() - k));
        }
        out.join("\n")
    };
    let edges: BTreeSet<usize> = (0..n.min(3)).chain(n.saturating_sub(3)..n).filter(|i| !blank[*i]).collect();
    let location = crate::formats::patterns::location();
    let with = |parts: &[usize]| -> BTreeSet<usize> {
        let mut s = edges.clone();
        for &i in parts {
            s.insert(i);
            if dec[i] && i + 1 < n && location.is_match(lines[i + 1]) {
                s.insert(i + 1);
            }
        }
        s
    };
    let ipv4 = crate::formats::patterns::ipv4();
    let addresses = |view: &str, sel: &BTreeSet<usize>| -> String {
        let mut c: IndexMap<&str, usize> = IndexMap::new();
        for (_, l) in lines.iter().enumerate().filter(|(i, _)| !sel.contains(i)) {
            for m in ipv4.find_iter(l) {
                *c.entry(m.as_str()).or_insert(0) += 1;
            }
        }
        c.retain(|ip, _| !view.contains(ip));
        if c.is_empty() {
            return String::new();
        }
        let total = c.len();
        let mut v: Vec<(&str, usize)> = c.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        let list = v.iter().take(60).map(|(ip, n)| format!("{ip} ({n})")).collect::<Vec<_>>().join(", ");
        let more = if total > 60 { format!(", and {} more", total - 60) } else { String::new() };
        format!("\n[addresses in the lines NOT shown: {list}{more}]")
    };
    let render = |sel: &BTreeSet<usize>, max_chars: usize| -> String {
        let v = render(sel, max_chars);
        let a = addresses(&v, sel);
        format!("{v}{a}")
    };
    let every_problem: Vec<usize> = (0..n).filter(|&i| prob[i]).collect();
    let all_firsts: Vec<usize> = kind_of.values().map(|v| v.0).collect();
    let problem_firsts: Vec<usize> = kind_of.values().filter(|v| prob[v.0]).map(|v| v.0).collect();
    let head = "the first and last 3 lines";
    let mut both = every_problem.clone();
    both.extend(&all_firsts);
    let t1 = render(&with(&both), 400);
    if ntok(&t1) <= budget {
        return (t1, format!("{head}, every line naming a problem (fail, error, warn, denied, timeout, ...), and the first line of every other kind of line"));
    }
    let lines_part = render(&with(&problem_firsts), 300);
    let t2 = format!("{lines_part}\n{}", table(by_count.len()));
    if ntok(&t2) <= budget {
        return (t2, format!("{head} and the first line of every kind of line naming a problem; then every kind of line with its count and lines"));
    }
    if ntok(&lines_part) + 60 <= budget {
        let (mut lo, mut hi) = (0, by_count.len());
        let fits = |k: usize| ntok(&format!("{lines_part}\n{}", table(k))) <= budget;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits(mid) {
                lo = mid
            } else {
                hi = mid - 1
            }
        }
        return (format!("{lines_part}\n{}", table(lo)),
                format!("{head} and the first line of every kind of line naming a problem; then the {lo} most frequent of the {} kinds of line with \
                         their counts and lines", by_count.len()));
    }
    let last = (0..n).rev().find(|&i| dec[i]).and_then(|i| kind_of.get(kinds[i].as_str())).map(|v| v.0);
    let (ranked, decisive_kinds) = errors_first(&problem_firsts, &dec, last);
    let fitp = |k: usize| render(&with(&ranked[..k]), 160);
    let (mut lo, mut hi) = (0, ranked.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&fitp(mid)) <= budget {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    let errors = if decisive_kinds == 0 {
        String::new()
    } else {
        format!(
            ", errors and failures first ({} of the {decisive_kinds} kinds naming an error or failure shown, then other problem words such as warnings)",
            lo.min(decisive_kinds)
        )
    };
    (
        fitp(lo),
        format!("{head} and the first line of {lo} of the {} kinds of line naming a problem{errors}", ranked.len()),
    )
}

pub(super) fn logs(inp: &Input) -> Res<Outcome> {
    let Input { text, t_in, store, settings, .. } = *inp;
    let ansi = crate::formats::patterns::terminal_codes();
    let cleaned = ansi.replace_all(text, "");
    static DLD: OnceLock<Regex> = OnceLock::new();
    static DLING: OnceLock<Regex> = OnceLock::new();
    let dld = DLD.get_or_init(|| Regex::new(r"^Downloaded from (\S+): (\S+) \(").unwrap());
    let dling = DLING.get_or_init(|| Regex::new(r"^Downloading from (\S+): (\S+)$").unwrap());
    let all: Vec<&str> = cleaned.split('\n').collect();
    if let Some(rows) = crate::detect::fields::structured(&all) {
        if t_in <= settings.full_view_tokens {
            return Ok(same(text, t_in, "passthrough(field lines: fit)"));
        }
        let (view, how) = crate::detect::fields::digest(&all, &rows, settings.full_view_tokens.saturating_sub(250));
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {} lines with the same fields; shown: {how}; the other lines are NOT shown \
                           here, do not guess them: fetch lines with --start LINE --lines COUNT]\n{view}\n[pithio: original {t_in} tokens: {}]",
                          all.len(), more(&handle));
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "fields-digest".into() });
        }
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    let fetched: HashSet<(&str, &str)> = all
        .iter()
        .filter_map(|l| dld.captures(l))
        .map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()))
        .collect();
    let lines: Vec<&str> = all
        .iter()
        .copied()
        .filter(|l| {
            !dling
                .captures(l)
                .is_some_and(|c| fetched.contains(&(c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())))
        })
        .collect();
    let starts = all.len() - lines.len();
    let (out, lossy) = fold_repeats(&lines);
    let body = out.join("\n");
    let dl = if starts > 0 {
        format!("; {starts} 'Downloading from' lines removed (each has its 'Downloaded from' line)")
    } else {
        String::new()
    };
    let level = if lossy || starts > 0 { LEVEL2 } else { LEVEL1 };
    if ntok(&body) > settings.full_view_tokens {
        let (digest, how) = log_digest(&all, settings.full_view_tokens.saturating_sub(250));
        let handle = put(store, text)?;
        let out_text = format!("[pithio: NOTE level 3, focused: {} lines; shown with their line numbers: {how}; the rest is NOT shown \
                                here, do not guess it: fetch lines with --start LINE --lines COUNT]\n{digest}\n[pithio: original {t_in} tokens: {}]",
                               all.len(), more(&handle));
        let t_out = ntok(&out_text);
        if t_out < t_in {
            return Ok(Outcome { text: out_text, tokens_in: t_in, tokens_out: t_out, method: "logs-digest".into() });
        }
    }
    if body == text {
        return Ok(same(text, t_in, "passthrough(logs: nothing repeated)"));
    }
    let handle = put(store, text)?;
    let out_text = format!("{body}\n[pithio: {level}{dl}; original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out_text);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome {
        text: out_text,
        tokens_in: t_in,
        tokens_out: t_out,
        method: format!("logs-collapsed{}", if lossy { "(lossy)" } else { "(lossless)" }),
    })
}
