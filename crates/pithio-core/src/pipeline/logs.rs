use super::Input;
use super::{more, put, same, Outcome, Res, LEVEL1};
use crate::detect::gaps::{Numbers, NOTE_CHARS};
use crate::detect::traces::{traces, Trace};
use crate::formats::tokens::ntok;
use crate::formats::{repeats, text};
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

fn fold_repeats(lines: &[&str], ci: bool) -> (Vec<String>, bool) {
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
    let event = |l: &str| repeats::key(l, ci);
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
            seen.extend(event(l));
            i = j + 1;
            continue;
        }
        if text::strip(l).is_empty() || structural(l) || event(l).is_none_or(|k| seen.insert(k)) {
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

fn log_digest(lines: &[&str], numbers: &Numbers, budget: usize) -> (String, String) {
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
        let gap = |a: usize, z: usize| numbers.left_out(lines, a, z, (a..z).filter(|&i| prob[i]).count(), NOTE_CHARS);
        for &i in sel {
            out.extend(gap(next, i));
            out.push(numbers.line(i, &cut(lines[i], max_chars)));
            next = i + 1;
        }
        out.extend(gap(next, n));
        out.join("\n")
    };
    let mut by_count: Vec<(&str, (usize, usize, usize))> = kind_of.iter().map(|(k, v)| (*k, *v)).collect();
    by_count.sort_by_key(|&(_, (f, _, c))| (std::cmp::Reverse(c), f));
    let table = |k: usize| -> String {
        let mut out = vec![format!("[kinds of line ({} in all), most frequent first: count, first and last line, the line with ids and numbers as #; \
                                    ! = names a problem]", by_count.len())];
        for (t, (f, l, c)) in by_count.iter().take(k) {
            let at = numbers.of(*f).zip(numbers.of(*l)).map_or(String::new(), |(f, l)| format!(" lines {f}-{l}"));
            out.push(format!("{c:>5}x{at}{}: {}", if prob[*f] { " !" } else { "" }, cut(t, 240)));
        }
        if k < by_count.len() {
            let rest: usize = by_count[k..].iter().map(|(_, (_, _, c))| c).sum();
            out.push(format!(
                "[… {} ({}) NOT listed]",
                text::count(by_count.len() - k, "rarer kind"),
                text::count(rest, "line")
            ));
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
    let found = in_order_of_use(traces(lines));
    let with_traces = |sel: BTreeSet<usize>, view: String, max_chars: usize, share: usize| -> (String, String) {
        if found.is_empty() {
            return (view, String::new());
        }
        let room = budget.saturating_sub(ntok(&view) + 60) * share / 100;
        let more = fit_traces(&found, &sel, room, |i| ntok(&numbers.line(i, &cut(lines[i], max_chars))) + 1);
        let fuller = render(&more, max_chars);
        let (view, sel) = if ntok(&fuller) <= budget { (fuller, more) } else { (view, sel) };
        let hidden = found.iter().flat_map(|t| &t.lines).filter(|i| !sel.contains(i)).count();
        let kept = match hidden {
            0 => "; every different line of the stack traces".to_string(),
            1 => "; 1 line of the stack traces NOT shown".to_string(),
            n => format!("; {n} different lines of the stack traces NOT shown"),
        };
        (view, kept)
    };
    let t1 = render(&with(&both), LINE_CHARS);
    if ntok(&t1) <= budget {
        let (view, kept) = with_traces(with(&both), t1, LINE_CHARS, 100);
        return (view, format!("{head}, every line naming a problem (fail, error, warn, denied, timeout, ...), and the first line of every other kind of line{kept}"));
    }
    let (lines_part, kept) = with_traces(with(&problem_firsts), render(&with(&problem_firsts), 300), 300, 65);
    let t2 = format!("{lines_part}\n{}", table(by_count.len()));
    if ntok(&t2) <= budget {
        return (t2, format!("{head} and the first line of every kind of line naming a problem; then every kind of line with its count and lines{kept}"));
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
                         their counts and lines{kept}", by_count.len()));
    }
    let last = (0..n).rev().find(|&i| dec[i]).and_then(|i| kind_of.get(kinds[i].as_str())).map(|v| v.0);
    let (ranked, decisive_kinds) = errors_first(&problem_firsts, &dec, last);
    let fitp = |k: usize| render(&with(&ranked[..k]), 160);
    let room = if found.is_empty() { budget } else { budget * 2 / 3 };
    let (mut lo, mut hi) = (0, ranked.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&fitp(mid)) <= room {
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
    let (view, kept) = with_traces(with(&ranked[..lo]), fitp(lo), 160, 100);
    (
        view,
        format!(
            "{head} and the first line of {lo} of the {} kinds of line naming a problem{errors}{kept}",
            ranked.len()
        ),
    )
}

fn in_order_of_use(mut found: Vec<Trace>) -> Vec<Trace> {
    if found.len() > 2 {
        let last = found.remove(found.len() - 1);
        found.insert(1, last);
    }
    found
}

fn fit_traces(
    found: &[Trace],
    shown: &BTreeSet<usize>,
    mut room: usize,
    cost: impl Fn(usize) -> usize,
) -> BTreeSet<usize> {
    const GAP: usize = 16;
    let mut more = shown.clone();
    for t in found {
        let mut missing: Vec<usize> = t.lines.iter().copied().filter(|i| !more.contains(i)).collect();
        if t.innermost_last {
            missing.reverse();
        }
        let mut last: Option<usize> = None;
        let mut spent = 0;
        let mut within = Vec::new();
        for i in missing {
            spent += cost(i) + if last.is_none_or(|l| l.abs_diff(i) > 1) { GAP } else { 0 };
            last = Some(i);
            within.push((i, spent));
        }
        let limit = if spent <= room { room } else { room / 2 };
        let picked: Vec<_> = within.into_iter().take_while(|(_, spent)| *spent <= limit).collect();
        room -= picked.last().map_or(0, |(_, spent)| *spent);
        more.extend(picked.into_iter().map(|(i, _)| i));
    }
    more
}

const LINE_CHARS: usize = 400;

fn mostly_in_long_lines(lines: &[&str]) -> bool {
    let (all, beyond) = lines
        .iter()
        .map(|l| text::len(l))
        .fold((0, 0), |(all, beyond), n| (all + n, beyond + n.saturating_sub(LINE_CHARS)));
    beyond * 10 >= all * 9
}

fn cut_lines(digest: &str, lines: &[&str], numbers: &Numbers) -> String {
    let source: HashMap<usize, &str> =
        lines.iter().enumerate().filter_map(|(i, l)| Some((numbers.of(i)?, *l))).collect();
    let cut = |l: &&str| {
        let Some((n, shown)) = l.strip_suffix('…').and_then(|l| l.split_once(": ")) else { return false };
        let source = n.parse::<usize>().ok().and_then(|n| source.get(&n));
        source.and_then(|s| s.strip_prefix(shown)).is_some_and(|rest| !rest.is_empty() && rest != "…")
    };
    match digest.lines().filter(cut).count() {
        0 => String::new(),
        n => format!("; {} cut, marked with '…' at the end", text::count(n, "long line")),
    }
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
        let (view, how) = crate::detect::fields::digest(
            &all,
            &rows,
            &settings.numbers,
            settings.full_view_tokens.saturating_sub(250),
        );
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {} lines with the same fields; shown: {how}; the other lines are NOT shown \
                           here, do not guess them: fetch lines with --start LINE --lines COUNT]\n{view}\n[pithio: original {t_in} tokens: {}]",
                          text::line_count(&cleaned), more(&handle));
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
    let (out, lossy) = fold_repeats(&lines, settings.in_ci_log);
    let body = out.join("\n");
    let dl = if starts > 0 {
        format!("; {starts} 'Downloading from' lines removed (each has its 'Downloaded from' line)")
    } else {
        String::new()
    };
    let level = if lossy || starts > 0 { LEVEL2 } else { LEVEL1 };
    if ntok(&body) > settings.full_view_tokens {
        if mostly_in_long_lines(&all) {
            return Ok(same(text, t_in, "passthrough(a few very long lines)"));
        }
        let (digest, how) = log_digest(&all, &settings.numbers, settings.full_view_tokens.saturating_sub(270));
        let cut = cut_lines(&digest, &all, &settings.numbers);
        let handle = put(store, text)?;
        let out_text = format!("[pithio: NOTE level 3, focused: {}; shown with their line numbers: {how}{cut}; the rest is NOT shown \
                                here, do not guess it: fetch lines with --start LINE --lines COUNT]\n{digest}\n[pithio: original {t_in} tokens: {}]",
                               text::count(text::line_count(&cleaned), "line"), more(&handle));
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
