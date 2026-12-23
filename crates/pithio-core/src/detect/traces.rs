//! Stack traces in a program's output: which lines belong to one, and which of them say something new, so that a view
//! shows every different frame once or says that it does not.

use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

const LONGEST: usize = 400;

#[derive(Debug, PartialEq)]
pub struct Trace {
    /// The lines of the trace that no earlier line of a trace repeats, in order: a Python frame counts with the source
    /// line under it. Of a pytest failure only the failing line, the `E` lines and the places.
    pub lines: Vec<usize>,
    /// The frame where the error was raised comes last (Python), not first (Java, JavaScript, Go, Rust).
    pub innermost_last: bool,
}

struct Res {
    python: Regex,
    python_frame: Regex,
    at: Regex,
    at_more: Regex,
    go: Regex,
    rust_frame: Regex,
    pytest_header: Regex,
    pytest_end: Regex,
    pytest_line: Regex,
    frame: Regex,
    address: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str| Regex::new(p).expect("valid regex");
        Res {
            python: r(r"^(.*?)Traceback \(most recent call last\):\s*$"),
            python_frame: r(r#"^\s+File "[^"]+", line [0-9]+, in "#),
            at: r(r"^\s+at \S.*(?:\(|:[0-9]+)"),
            at_more: r(r"^\s+at \S|^\s*\.\.\. [0-9]+ |^\s*(?:Caused by|Suppressed): |^\s*--- End of "),
            go: r(r"^goroutine [0-9]+ \["),
            rust_frame: r(r"^\s+(?:[0-9]+: |at )\S"),
            pytest_header: r(r"^_{3,} \S.* _{3,}\s*$"),
            pytest_end: r(r"^={3,} .* ={3,}\s*$"),
            pytest_line: r(r"^E\s|^>\s|^[^\s:]+\.\w{1,4}:[0-9]+: ?(?:in \S+|\w+)?\s*$"),
            frame: r(r#"^\s*File ".+", line [0-9]|^\s+at \S|^\s+[0-9]+: \S|^\S+\.go:[0-9]|^\s+\S+\.go:[0-9]|^>\s|^[^\s:]+\.\w{1,4}:[0-9]+:"#),
            address: r(r"0x[0-9a-f]+|^goroutine [0-9]+"),
        }
    })
}

fn python(lines: &[&str], start: usize, before: &str) -> Vec<usize> {
    let margin = if before.trim().is_empty() { before } else { "" };
    let mut found = vec![start];
    for (i, line) in lines.iter().enumerate().skip(start + 1).take(LONGEST) {
        let Some(rest) = line.strip_prefix(margin).filter(|l| !l.trim().is_empty()) else { break };
        found.push(i);
        if !rest.starts_with([' ', '\t']) {
            break;
        }
    }
    found
}

fn run(lines: &[&str], start: usize, belongs: impl Fn(&str) -> bool) -> Vec<usize> {
    let more = lines[start + 1..].iter().take(LONGEST).take_while(|l| belongs(l)).count();
    (start..=start + more).collect()
}

/// The traces of `lines` that hold at least one new frame, in order.
pub fn traces(lines: &[&str]) -> Vec<Trace> {
    let r = res();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |found: Vec<usize>, innermost_last: bool| {
        let mut frame = String::new();
        let mut new = |i: usize| {
            let line = r.address.replace_all(lines[i].trim(), "#").into_owned();
            if line.starts_with("File \"") {
                frame = line.clone();
            }
            seen.insert(if frame.is_empty() { line } else { format!("{frame}\n{line}") })
        };
        let kept: Vec<usize> = found.iter().copied().filter(|&i| new(i)).collect();
        if kept.iter().any(|&i| r.frame.is_match(lines[i])) {
            out.push(Trace { lines: kept, innermost_last });
        }
    };
    let mut after = 0;
    for (i, line) in lines.iter().enumerate() {
        if r.pytest_header.is_match(line) {
            let end = |l: &&str| r.pytest_header.is_match(l) || r.pytest_end.is_match(l);
            let to = lines[i + 1..].iter().position(end).map_or(lines.len(), |n| i + 1 + n);
            let found = (i + 1..to).filter(|&k| r.pytest_line.is_match(lines[k])).take(LONGEST);
            add(std::iter::once(i).chain(found).collect(), true);
            continue;
        }
        if i < after {
            continue;
        }
        let (found, innermost_last) = if let Some(c) = r.python.captures(line) {
            (python(lines, i, c.get(1).map_or("", |m| m.as_str())), true)
        } else if r.python_frame.is_match(line) {
            (python(lines, i, ""), true)
        } else if r.at.is_match(line) {
            (run(lines, i, |l| r.at_more.is_match(l)), false)
        } else if r.go.is_match(line) {
            (run(lines, i, |l| !l.trim().is_empty()), false)
        } else if line.trim() == "stack backtrace:" {
            (run(lines, i, |l| r.rust_frame.is_match(l)), false)
        } else {
            continue;
        };
        after = found.last().map_or(i, |l| l + 1);
        let head = (i > 0 && !innermost_last && r.at.is_match(line) && !lines[i - 1].trim().is_empty()).then(|| i - 1);
        add(head.into_iter().chain(found).collect(), innermost_last);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(usize, usize, bool)> {
        let lines: Vec<&str> = text.split('\n').collect();
        traces(&lines).iter().map(|t| (t.lines[0] + 1, t.lines[t.lines.len() - 1] + 1, t.innermost_last)).collect()
    }

    #[test]
    fn a_python_trace_runs_to_its_message_and_a_repeat_counts_once() {
        let trace = "Traceback (most recent call last):\n  File \"a.py\", line 3, in <module>\n    main()\n  File \"b.py\", line 9, in main\n    raise ValueError(x)\n";
        let text = format!("start\n{trace}ValueError: 1\nretry\n{trace}ValueError: 2\ndone");
        assert_eq!(found(&text), [(2, 7, true)]);
        let indented =
            format!("log:\n{}ValueError: 1\nnext", trace.replace("\n", "\n    ").replacen("Trace", "    Trace", 1));
        assert_eq!(found(&indented), [(2, 7, true)]);
        assert_eq!(found("Traceback (most recent call last):"), []);
        let cut_off = "[output cut]\n  File \"b.py\", line 9, in main\n    raise ValueError(x)\nValueError: 1\nnext";
        assert_eq!(found(cut_off), [(2, 4, true)]);
    }

    #[test]
    fn a_later_trace_gives_only_its_new_frames_and_recursion_counts_once() {
        let frame = |n: usize| format!("  File \"a.py\", line {n}, in f{n}\n    f(x)\n");
        let head = "Traceback (most recent call last):\n";
        let text = format!(
            "{head}{}{}ValueError: 1\n\n{head}{}{}KeyError: 2",
            frame(1),
            frame(2).repeat(5),
            frame(1),
            frame(3)
        );
        let lines: Vec<&str> = text.split('\n').collect();
        let found: Vec<Vec<usize>> = traces(&lines).into_iter().map(|t| t.lines).collect();
        assert_eq!(found, [vec![0, 1, 2, 3, 4, 13], vec![18, 19, 20]]);
    }

    #[test]
    fn traces_of_other_languages_start_with_their_message() {
        let java = "INFO up\njava.lang.IllegalStateException: closed\n\tat com.acme.Pool.get(Pool.java:41)\n\tat com.acme.Main.main(Main.java:9)\nCaused by: java.io.IOException: reset\n\tat com.acme.Net.read(Net.java:7)\n\t... 2 more\nINFO down";
        assert_eq!(found(java), [(2, 7, false)]);
        let node = "TypeError: x is not a function\n    at run (/app/a.js:3:9)\n    at /app/b.js:10:1\n\nnpm notice";
        assert_eq!(found(node), [(1, 3, false)]);
        let go = "panic: boom\n\ngoroutine 1 [running]:\nmain.load(0xc000012345)\n\t/app/main.go:12 +0x1d\n\ngoroutine 7 [running]:\nmain.load(0xc00009999)\n\t/app/main.go:12 +0x1d\n";
        assert_eq!(found(go).len(), 1);
        let rust = "stack backtrace:\n   0: core::panicking::panic\n             at /rustc/lib.rs:5:1\n   1: app::main\nnote: some details";
        assert_eq!(found(rust), [(1, 4, false)]);
        assert_eq!(found("we meet\n  at noon\n  at the office"), []);
    }

    #[test]
    fn a_pytest_failure_gives_its_failing_line_messages_and_places() {
        let text = "====== FAILURES ======\n____ test_total ____\n\n    def test_total():\n>       assert total([1, 2]) == 4\nE       assert 3 == 4\nE        +  where 3 = total([1, 2])\n\ntests/test_a.py:12: AssertionError\n==== 1 failed in 0.1s ====";
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(traces(&lines), [Trace { lines: vec![1, 4, 5, 6, 8], innermost_last: true }]);
    }
}
