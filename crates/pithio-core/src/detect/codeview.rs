//! Large source files the agent reads but does not edit here (fetched from a repository, an API or a URL): the
//! contract's level 3 outline. Every definition line (class, function, method, type, ...) with its line number and
//! its original indentation, in order; bodies are not shown, and the line numbers say where to fetch them. Never used
//! for a local file (the agent may edit it), a diff or search results.

use crate::formats::text;
use crate::formats::tokens::ntok;
use regex::Regex;
use std::sync::OnceLock;

struct Res {
    def: Regex,
    arrow: Regex,
    method: Regex,
    typed: Regex,
    control: Regex,
    import: Regex,
    decorator: Regex,
    diff: Regex,
    grep: Regex,
    numbered: Regex,
    page: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str| Regex::new(p).expect("valid regex");
        Res {
            def: r(concat!(r"^\s*(?:export\s+)?(?:default\s+)?(?:pub(?:\([^)]*\))?\s+)?",
                           r"(?:(?:async|static|abstract|final|override|virtual|inline|extern|unsafe|const|open|sealed|partial|",
                           r"private|protected|public|internal|suspend|data|declare)\s+)*",
                           r"(?:def|class|fn|func|function\*?|interface|struct|enum|impl|trait|type|module|namespace|object|record|",
                           r"union|protocol|extension|macro_rules!)(?:\s+[\w$<({\[]|[<({])")),
            arrow: r(concat!(r"^\s*(?:export\s+)?(?:const|let|var)\s+[\w$]+\s*(?::[^=]+)?=\s*(?:async\s+)?(?:\([^)]*\)|[\w$]+)\s*(?::[^=]+)?=>",
                             r"|^\s*(?:(?:const|let|var)\s+)?[\w$]+(?:\.[\w$]+)*\s*=\s*(?:async\s+)?function\b")),
            method: r(r"^\s+(?:(?:async|static|get|set|public|private|protected|readonly)\s+)*#?[\w$]+\s*\([^)]*\)\s*(?::\s*[^{;]+)?\{\s*$"),
            typed: r(r"^\s*(?:[\w<>\[\],.?*&]+(?:::[\w<>\[\],.?*&]+)*\s+)+[*&]*[\w:~]+\s*\([^;]*\)\s*(?:const\s*)?(?:noexcept\s*)?(?:throws\s+[\w., ]+)?\s*\{?\s*$"),
            control: r(r"^\s*(?:if|else|for|while|switch|catch|return|new|throw|case|do|try|await|yield|sizeof|elif|except|with|raise|assert|del|print|not|lambda|defer|go|delete|typeof|echo|unless|until|match|when|loop)\b"),
            import: r(r"^\s*(?:import\s|from\s+\S+\s+import\s|use\s|#include\s|using\s|require\(|package\s|extern crate\s|mod\s+\w+;)"),
            decorator: r(r"^\s*@[\w.]+"),
            diff: r(r"(?m)^(?:diff --git |@@ -\d)"),
            grep: r(r"^(?:\./)?[\w./\-]+\.\w{1,8}:\d+[:\-]"),
            numbered: r(r"^\s*\d+(?:\t|: )"),
            page: r(r"\]\(|https?://|^\s*(?:[*+-]|[0-9]+\.)\s|[\w.?!]\s+\([^)]*\)?\s*$"),
        }
    })
}

fn is_def(l: &str) -> bool {
    let r = res();
    !r.control.is_match(l)
        && !r.page.is_match(l)
        && (r.def.is_match(l) || r.arrow.is_match(l) || r.method.is_match(l) || r.typed.is_match(l))
}

fn indent(l: &str) -> usize {
    l.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn cut(l: &str) -> String {
    let l = l.trim_end();
    if text::len(l) <= 160 {
        l.to_string()
    } else {
        format!("{}…", l.chars().take(160).collect::<String>())
    }
}

/// Source code by its own signals, whatever else it resembles (comment-heavy Go reads like logs, Javadoc like HTML,
/// docstring-heavy Python like prose): at least 3 definition lines, and at least 35 % of
/// lines shaped like code (a definition, a line ending in `{ } ; ) , : (`, a comment, a statement keyword). A document
/// with fenced code blocks is a document, not source.
pub fn looks_like_source(text: &str) -> bool {
    static SHAPED: OnceLock<Regex> = OnceLock::new();
    let shaped = SHAPED.get_or_init(|| Regex::new(concat!(
        r"[{};),:(\[]\s*$|^\s*(?://|#|/\*|\*|--|\x22\x22\x22|'''|@\w)|^\s*\}",
        r"|^\s*(?:return|if|for|while|import|from|let|const|var|self\.|this\.|end\b|elsif|else|try|catch|except|raise|throw)\b")).unwrap());
    if text.matches("\n```").count() >= 2 || crate::formats::patterns::run_output().is_match(text) {
        return false;
    }
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 20 {
        return false;
    }
    let defs = lines.iter().filter(|l| is_def(l)).count();
    let code = lines.iter().filter(|l| is_def(l) || shaped.is_match(l) && !res().page.is_match(l)).count();
    static LOGGY: OnceLock<Regex> = OnceLock::new();
    let loggy = LOGGY.get_or_init(|| Regex::new(concat!(
        r"^\s*\[?\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}|^\s*\[?\d{2}:\d{2}:\d{2}|^\s*(?:INFO|WARN|WARNING|ERROR|DEBUG|TRACE|FATAL)\b",
        r"|\b(?:PASSED|FAILED|XFAIL|XPASS|SKIPPED|ERROR)\b|\b\d+ (?:passed|failed|errors?)\b|^Traceback \(most recent call last\)",
        r"|^\S+\.(?:py|rs|go|js|ts|java|rb|c|cpp):\d+:|^E\s{2,}|^={3,} .* ={3,}$")).unwrap());
    if lines.iter().filter(|l| loggy.is_match(l)).count() * 10 >= lines.len() {
        return false;
    }
    let bullet =
        |l: &str| (l.starts_with("- ") || l.starts_with("* ") || l.starts_with("+ ")) && text::split_ws(l).len() >= 5;
    let margin_prose = lines
        .iter()
        .filter(|l| {
            bullet(l)
                || (!l.starts_with([' ', '\t']) && !shaped.is_match(l) && !is_def(l) && text::split_ws(l).len() >= 6)
        })
        .count();
    if margin_prose * 10 >= lines.len() {
        return false;
    }
    defs >= 3 && code * 100 >= lines.len() * 35
}

/// (outline, definitions listed, what it shows). None when the text is not source code with at least 3 definitions.
pub fn outline(src: &str, budget: usize) -> Option<(String, usize, &'static str)> {
    let r = res();
    let lines: Vec<&str> = src.split('\n').collect();
    let nonblank = lines.iter().filter(|l| !l.trim().is_empty()).count().max(1);
    if r.diff.is_match(src)
        || lines.iter().filter(|l| r.grep.is_match(l)).count() * 10 >= nonblank * 3
        || lines.iter().filter(|l| r.numbered.is_match(l)).count() * 10 >= nonblank * 6
    {
        return None;
    }
    let mut defs: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if is_def(l) {
            let mut k = i;
            while k > 0 && r.decorator.is_match(lines[k - 1]) {
                k -= 1;
            }
            defs.extend(k..=i);
        }
    }
    defs.dedup();
    let n_defs = defs.iter().filter(|&&i| is_def(lines[i])).count();
    if n_defs < 3 {
        return None;
    }
    let imports: Vec<usize> = (0..lines.len()).filter(|&i| r.import.is_match(lines[i])).collect();
    let head: Option<usize> = lines.iter().position(|l| !l.trim().is_empty()).filter(|&i| {
        let t = lines[i].trim_start();
        ["//", "/*", "#", "\"\"\"", "'''", "--", ";;"].iter().any(|p| t.starts_with(p)) && !r.import.is_match(lines[i])
    });
    let render = |picked: &[usize], import_lines: bool| -> String {
        let mut out: Vec<String> = Vec::new();
        if let Some(h) = head {
            out.push(format!("{:>5}: {}", h + 1, cut(lines[h])));
        }
        if !imports.is_empty() {
            if import_lines {
                out.extend(imports.iter().map(|&i| format!("{:>5}: {}", i + 1, cut(lines[i]))));
            } else {
                let (first, last) = (imports[0] + 1, imports[imports.len() - 1] + 1);
                out.push(match imports.len() {
                    1 => format!("[1 import line, line {first}]"),
                    n => format!("[{n} import lines, lines {first}-{last}]"),
                });
            }
        }
        out.extend(picked.iter().map(|&i| format!("{:>5}: {}", i + 1, cut(lines[i]))));
        out.join("\n")
    };
    let min_indent = defs.iter().map(|&i| indent(lines[i])).min().unwrap_or(0);
    let levels: Vec<usize> = {
        let mut v: Vec<usize> = defs.iter().map(|&i| indent(lines[i])).collect();
        v.sort();
        v.dedup();
        v
    };
    let second = levels.iter().copied().find(|&x| x > min_indent).unwrap_or(min_indent);
    let upto = |max: usize| -> Vec<usize> { defs.iter().copied().filter(|&i| indent(lines[i]) <= max).collect() };
    let tiers: [(Vec<usize>, bool, &'static str); 4] = [
        (defs.clone(), true, "every definition (functions, methods, classes, types) and import, with its line number"),
        (defs.clone(), false, "every definition (functions, methods, classes, types) with its line number; imports as a line range"),
        (upto(second), false, "top-level definitions and the ones directly inside them, with their line numbers; deeper ones are NOT listed"),
        (upto(min_indent), false, "top-level definitions with their line numbers; the ones inside them are NOT listed"),
    ];
    for (picked, imp, how) in &tiers {
        let body = render(picked, *imp);
        if ntok(&body) <= budget {
            return Some((body, picked.iter().filter(|&&i| is_def(lines[i])).count(), how));
        }
    }
    let top = upto(min_indent);
    let mut kept = Vec::new();
    for &i in &top {
        kept.push(i);
        if ntok(&render(&kept, false)) > budget {
            kept.pop();
            break;
        }
    }
    let after = kept.last().map(|&i| i + 2).unwrap_or(1);
    let body = format!(
        "{}\n[… {} more top-level definitions after line {}, NOT listed: fetch from line {after}]",
        render(&kept, false),
        top.len() - kept.len(),
        after - 1
    );
    Some((body, kept.len(), "the first top-level definitions with their line numbers"))
}
