use regex::Regex;
use std::sync::OnceLock;

pub(crate) fn ci_re() -> &'static Regex {
    static GH: OnceLock<Regex> = OnceLock::new();
    GH.get_or_init(|| {
        Regex::new(r"^(?:([^\t\n]+)\t([^\t\n]+)\t)?(?:\x{FEFF}?(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(?:\.\d+)?Z ?)?(.*)$")
            .unwrap()
    })
}

pub(super) fn caps<'a>(gh: &Regex, l: &'a str) -> Option<regex::Captures<'a>> {
    gh.captures(l).filter(|c| c.get(1).is_some() || c.get(3).is_some())
}

/// A GitHub Actions log: at least 20 non-blank lines, 80 % of them with the job / step / timestamp prefix. A log whose
/// lines carry only a timestamp counts only with GitHub's own `##[group]` / `##[error]`-style markers, so an
/// application log with ISO timestamps is not mistaken for one (its timestamps cut and safe mode relaxed).
pub fn ci_detect(text: &str) -> bool {
    let gh = ci_re();
    let (mut nonblank, mut hits, mut tabbed) = (0usize, 0usize, 0usize);
    for l in text.split('\n') {
        if !l.trim().is_empty() {
            nonblank += 1;
            if let Some(c) = caps(gh, l) {
                hits += 1;
                tabbed += (c.get(1).is_some() && c.get(3).is_some()) as usize;
            }
        }
    }
    let shape = nonblank >= 20 && hits as f64 >= 0.8 * nonblank as f64;
    shape
        && (tabbed as f64 >= 0.8 * nonblank as f64
            || text.contains("##[group]")
            || text.contains("##[endgroup]")
            || text.contains("##[error]"))
}

pub fn ci_log(text: &str) -> Option<(String, String, Vec<usize>)> {
    if !ci_detect(text) {
        return None;
    }
    let gh = ci_re();
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut from): (Vec<String>, Vec<usize>) = (Vec::new(), Vec::new());
    let mut cur: Option<(String, String)> = None;
    let (mut head_at, mut last_time, mut groups) = (0usize, String::new(), 0usize);
    let close = |out: &mut Vec<String>, at: usize, last: &str| {
        if let Some(h) = out.get_mut(at) {
            *h = h.replacen("{END}", last, 1);
        }
    };
    for (i, l) in lines.iter().enumerate() {
        let Some(c) = caps(gh, l) else {
            out.push(l.to_string());
            from.push(i + 1);
            continue;
        };
        let key = (c.get(1).map_or("", |m| m.as_str()).to_string(), c.get(2).map_or("", |m| m.as_str()).to_string());
        let time = c.get(4).map_or(last_time.clone(), |m| m.as_str().to_string());
        let date = c.get(3).map_or("", |m| m.as_str());
        if cur.as_ref() != Some(&key) {
            if cur.is_some() {
                close(&mut out, head_at, &last_time);
            }
            let label = match (key.0.is_empty(), key.1.is_empty()) {
                (true, _) => String::new(),
                (false, true) => format!("{} | ", key.0),
                (false, false) => format!("{} | {} | ", key.0, key.1),
            };
            head_at = out.len();
            from.push(0);
            out.push(if date.is_empty() {
                format!("== {label}(no timestamp) ==")
            } else {
                format!("== {label}{date} {time}-{{END}} UTC ==")
            });
            groups += 1;
            cur = Some(key);
        }
        last_time = time;
        out.push(c.get(5).unwrap().as_str().to_string());
        from.push(i + 1);
    }
    close(&mut out, head_at, &last_time);
    static CARET: OnceLock<Regex> = OnceLock::new();
    let caret = CARET.get_or_init(|| Regex::new(r"\^\[\[[0-9;?]*[A-Za-z]").unwrap());
    let mut body = out.join("\n");
    let colours = caret.find_iter(&body).count();
    if colours > 0 {
        body = caret.replace_all(&body, "").into_owned();
    }
    let (body, from, folded, folded_lines) = fold_quiet(&body, &from);
    let note = format!("CI log: the job / step / timestamp prefix of each line replaced by {groups} step header{} (first and last time of each kept){}{}",
                       if groups == 1 { "" } else { "s" },
                       if colours > 0 { format!("; {colours} colour codes printed as text ('^[[1m') removed") } else { String::new() },
                       if folded > 0 {
                           format!("; {folded} quiet section{} ({folded_lines} lines) folded to their title: no error, failure, \
warning, stack frame or file:line line in them (search the original for any of their lines)", if folded == 1 { "" } else { "s" })
                       } else { String::new() });
    Some((body, note, from))
}

fn ci_signal(line: &str) -> bool {
    static SIG: OnceLock<Regex> = OnceLock::new();
    let sig = SIG.get_or_init(|| {
        Regex::new(concat!(
        r"(?i)\b(fail(ed|ure|ures|s|ing)?|errors?|exception|traceback|panic(ked)?|fatal|denied|refused|timed? ?out|",
        r"warn(ing|ings)?|abort(ed)?|killed|segmentation|cannot|could not|unable to|not found|missing|invalid|",
        r"deprecat\w*|exit (code|status) [1-9]|unauthori[sz]ed|forbidden|critical|severe|illegal)\b",
        r"|[a-z](Error|Exception)\b",
        r"|\bassert|##\[(error|warning)\]|^\s*--> \S|^\s*File .[^ ]+., line [0-9]+|^\s+at \S|^\s+[0-9]+: \S",
        r"|\bnot ok\b|[✗✘×]|[^\s:\x22'()<>]{1,200}\.[A-Za-z]{1,5}[:(][0-9]+")).unwrap()
    });
    sig.is_match(line)
}

const FOLD_MIN_LINES: usize = 6;

fn fold_quiet(body: &str, from: &[usize]) -> (String, Vec<usize>, usize, usize) {
    let lines: Vec<&str> = body.split('\n').collect();
    let is_step = |l: &str| l.starts_with("== ") && l.ends_with(" ==");
    let starts: Vec<usize> =
        (0..lines.len()).filter(|&i| i == 0 || is_step(lines[i]) || lines[i].starts_with("##[group]")).collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut kept: Vec<usize> = Vec::with_capacity(lines.len());
    let (mut folded, mut folded_lines) = (0usize, 0usize);
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(lines.len());
        let sec = &lines[s..e];
        let last_of_step = starts.get(k + 1).is_none_or(|&n| is_step(lines[n]));
        let quiet = sec[0].starts_with("##[group]")
            && !last_of_step
            && sec.len() >= FOLD_MIN_LINES
            && !sec.iter().any(|l| ci_signal(l));
        if quiet {
            out.push(sec[0].to_string());
            out.push(format!("[pithio: {} quiet lines folded]", sec.len() - 1));
            kept.extend([from[s], 0]);
            folded += 1;
            folded_lines += sec.len() - 1;
        } else {
            out.extend(sec.iter().map(|l| l.to_string()));
            kept.extend(&from[s..e]);
        }
    }
    (out.join("\n"), kept, folded, folded_lines)
}

/// Each line as a terminal shows it after its carriage returns (later text overwrites from column 0, longer earlier
/// text stays visible past it). None when no line has a carriage return other than a CRLF line ending.
pub fn render_cr(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if !lines.iter().any(|l| l.trim_end_matches('\r').contains('\r')) {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for l in lines {
        let (body, crlf) = match l.strip_suffix('\r') {
            Some(b) => (b, true),
            None => (l, false),
        };
        let mut screen: Vec<char> = Vec::new();
        for seg in body.split('\r') {
            for (i, c) in seg.chars().enumerate() {
                if i < screen.len() {
                    screen[i] = c
                } else {
                    screen.push(c)
                }
            }
        }
        let mut s: String = screen.into_iter().collect();
        if crlf {
            s.push('\r');
        }
        out.push(s);
    }
    Some(out.join("\n"))
}
