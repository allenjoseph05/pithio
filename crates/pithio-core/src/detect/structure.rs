//! Config, markup and build files (YAML, TOML, INI, XML, Makefiles): recognised by their own syntax, before the rules
//! they resemble (repeated line starts look like logs, `key: value` like code). Whole when they fit; otherwise the
//! contract's level 3 outline: every line down to the indentation depth that fits, exactly and with its line number,
//! each collapsed part marked with its lines.

use crate::detect::gaps::{Numbers, NOTE_CHARS};
use crate::formats::text;
use crate::formats::tokens::ntok;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

struct Res {
    yaml: Regex,
    yaml_key: Regex,
    toml_kv: Regex,
    section: Regex,
    xml_open: Regex,
    log_level: Regex,
    make_target: Regex,
    heading: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| Res {
        yaml: Regex::new(r#"^\s*(?:-\s+|-$|[\w"'.\-/$@{}\[\]<>]+:(?:\s|$)|-\s*[\w"'.\-/]+:(?:\s|$)|#|---$|\.\.\.$)"#)
            .unwrap(),
        yaml_key: Regex::new(r#"^\s*(?:-\s+)?(?:[A-Za-z_][\w.\-/]*|"[^"]+"|'[^']+'):(?:\s|$)"#).unwrap(),
        toml_kv: Regex::new(r#"^\s*[\w"'.\-]+\s*=\s*\S"#).unwrap(),
        section: Regex::new(r"^\s*\[{1,2}[^\]=]+\]{1,2}\s*$").unwrap(),
        log_level: Regex::new(r"^\s*\[(INFO|WARN|WARNING|ERROR|DEBUG|TRACE|FATAL|NOTICE)\]").unwrap(),
        xml_open: Regex::new(r"^\s*</?[A-Za-z][\w:.\-]*(?:\s[^<>]*)?/?>").unwrap(),
        make_target: Regex::new(r"^[\w.$()%/ +\-]+::?(?:[^=]|$)").unwrap(),
        heading: Regex::new(r"^#{1,6} \S").unwrap(),
    })
}

/// "yaml" | "toml" | "xml" | "makefile" | "markdown", or None.
pub fn kind(text: &str) -> Option<&'static str> {
    let r = res();
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 8 || crate::formats::patterns::run_output().is_match(text) {
        return None;
    }
    let n = lines.len();
    let share = |f: &dyn Fn(&str) -> bool| lines.iter().filter(|l| f(l)).count() * 100 / n;
    let levels = lines.iter().filter(|l| r.log_level.is_match(l)).count();
    if levels >= 5 && levels * 100 / n >= 3 {
        return None;
    }
    let head = text.trim_start();
    if head.starts_with("<?xml")
        || (head.starts_with('<')
            && (text.contains("</") || text.contains("/>"))
            && share(&|l| r.xml_open.is_match(l) || l.trim().starts_with("<!--")) >= 60)
    {
        return Some("xml");
    }
    let sections = lines.iter().filter(|l| r.section.is_match(l)).count();
    if sections >= 1
        && share(&|l| {
            r.toml_kv.is_match(l)
                || r.section.is_match(l)
                || l.trim_start().starts_with('#')
                || l.trim_start().starts_with(';')
                || l.trim_start().starts_with(['"', '\'', ']', '}'])
                || l.trim_end().ends_with([',', '[', '{'])
        }) >= 75
    {
        return Some("toml");
    }
    let recipes = lines.iter().filter(|l| l.starts_with('\t')).count();
    let targets = lines.iter().filter(|l| r.make_target.is_match(l) && !l.starts_with('\t')).count();
    if targets >= 3
        && recipes * 100 / n >= 15
        && (targets
            + recipes
            + lines
                .iter()
                .filter(|l| {
                    l.contains(" = ")
                        || l.contains(":=")
                        || l.trim_start().starts_with('#')
                        || l.trim_end().ends_with('\\')
                })
                .count())
            * 100
            / n
            >= 60
    {
        return Some("makefile");
    }
    let content: Vec<&&str> = lines.iter().filter(|l| !l.trim_start().starts_with('#')).collect();
    let keys = content.iter().filter(|l| r.yaml_key.is_match(l)).count();
    if share(&|l| r.yaml.is_match(l)) >= 70
        && content.len() >= 5
        && keys * 100 / content.len() >= 50
        && !repeats_a_key(&lines)
    {
        return Some("yaml");
    }
    if lines.iter().filter(|l| r.heading.is_match(l)).count() >= 2 && share(&|l| text::split_ws(l).len() >= 8) >= 20 {
        return Some("markdown");
    }
    None
}

fn repeats_a_key(lines: &[&str]) -> bool {
    let documents = 1 + lines.iter().filter(|l| l.starts_with("---")).count();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for l in lines.iter().filter(|l| !l.starts_with([' ', '\t', '-', '#'])) {
        if let Some((key, _)) = l.split_once(':') {
            *seen.entry(key).or_insert(0) += 1;
        }
    }
    seen.values().any(|&n| n >= 5 && n > documents)
}

fn indent(l: &str) -> usize {
    l.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// The structure outline within `budget` tokens: (view, deepest indentation shown, or None when even the top level
/// does not fit and only its first lines are shown).
pub fn outline(text: &str, budget: usize) -> (String, Option<usize>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    let blank: Vec<bool> = lines.iter().map(|l| l.trim().is_empty()).collect();
    let mut depths: Vec<usize> = lines.iter().zip(&blank).filter(|(_, b)| !**b).map(|(l, _)| indent(l)).collect();
    depths.sort_unstable();
    depths.dedup();
    let cut = |l: &str| {
        if text::len(l) > 300 {
            format!("{}…", l.chars().take(300).collect::<String>())
        } else {
            l.to_string()
        }
    };
    let render = |keep: &dyn Fn(usize) -> bool, limit: Option<usize>| -> String {
        let mut out: Vec<String> = Vec::new();
        let mut next = 0;
        let mut shown = 0;
        let gap = |a: usize, z: usize| Numbers::default().left_out(&lines, a, z, 0, NOTE_CHARS);
        for i in 0..n {
            if blank[i] || !keep(i) {
                continue;
            }
            if limit.is_some_and(|m| shown >= m) {
                break;
            }
            out.extend(gap(next, i));
            out.push(format!("{}: {}", i + 1, cut(lines[i])));
            shown += 1;
            next = i + 1;
        }
        out.extend(gap(next, n));
        out.join("\n")
    };
    let mut best: Option<(String, usize)> = None;
    for &d in &depths {
        let v = render(&|i| indent(lines[i]) <= d, None);
        if ntok(&v) > budget {
            break;
        }
        best = Some((v, d));
    }
    if let Some((v, d)) = best {
        return (v, Some(d));
    }
    let top = depths.first().copied().unwrap_or(0);
    let (mut lo, mut hi) = (1usize, n);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&render(&|i| indent(lines[i]) <= top, Some(mid))) <= budget {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    (render(&|i| indent(lines[i]) <= top, Some(lo)), None)
}

/// The names in the lines an outline leaves out, each with its line number, within `max_chars`: YAML and TOML keys
/// (with short values), XML elements with their text (`artifactId=jackson-core`) or their name / id attribute,
/// Makefile targets. Returns the index line, or None when there is nothing to name.
pub fn hidden_names(
    text: &str,
    kind: &str,
    shown: &std::collections::BTreeSet<usize>,
    max_chars: usize,
) -> Option<String> {
    static XML_VAL: OnceLock<Regex> = OnceLock::new();
    static XML_ATTR: OnceLock<Regex> = OnceLock::new();
    static KEY: OnceLock<Regex> = OnceLock::new();
    let xml_val = XML_VAL.get_or_init(|| Regex::new(r"^\s*<([A-Za-z][\w:.\-]*)[^>]*>([^<]{1,60})</").unwrap());
    let xml_attr = XML_ATTR
        .get_or_init(|| Regex::new(r#"^\s*<([A-Za-z][\w:.\-]*)\s[^>]*?\b(?:name|id|key)="([^"]{1,60})""#).unwrap());
    let key =
        KEY.get_or_init(|| Regex::new(r#"^\s*(?:-\s+)?([A-Za-z_][\w.\-/]*)\s*(?::|=)\s*([^#{}\[\]]{0,40})"#).unwrap());
    static XML_OPEN: OnceLock<Regex> = OnceLock::new();
    let xml_open = XML_OPEN.get_or_init(|| Regex::new(r"^\s*<([A-Za-z][\w:.\-]*)[\s>]").unwrap());
    let mut containers: std::collections::HashSet<String> = std::collections::HashSet::new();
    let r = res();
    let mut items: Vec<String> = Vec::new();
    for (i, l) in text.split('\n').enumerate() {
        if shown.contains(&i) || l.trim().is_empty() || l.trim_start().starts_with('#') {
            continue;
        }
        let name = match kind {
            "xml" => xml_val
                .captures(l)
                .map(|c| format!("{}={}", &c[1], c[2].trim()))
                .or_else(|| xml_attr.captures(l).map(|c| format!("{} {}", &c[1], &c[2])))
                .or_else(|| xml_open.captures(l).map(|c| c[1].to_string()).filter(|t| containers.insert(t.clone()))),
            "makefile" => (r.make_target.is_match(l) && !l.starts_with('\t'))
                .then(|| l.split(':').next().unwrap_or("").trim().to_string()),
            _ => key.captures(l).map(|c| {
                let v = c[2].trim().trim_matches(['"', '\'']);
                if v.is_empty() {
                    c[1].to_string()
                } else {
                    format!("{}={}", &c[1], v)
                }
            }),
        };
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            items.push(format!("{n} ({})", i + 1));
        }
    }
    if items.is_empty() {
        return None;
    }
    let (mut list, mut listed) = (String::new(), 0);
    for it in &items {
        if text::len(&list) + text::len(it) + 2 > max_chars {
            break;
        }
        if !list.is_empty() {
            list.push_str(", ");
        }
        list.push_str(it);
        listed += 1;
    }
    let more = if listed < items.len() { format!(", and {} more", items.len() - listed) } else { String::new() };
    Some(format!("[names in the lines NOT shown, with their line numbers: {list}{more}]"))
}
