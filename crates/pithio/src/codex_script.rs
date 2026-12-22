//! Newer Codex models run commands inside a JavaScript script, and a script can compute with an output instead of
//! showing it: split a file list, compare a line, build the next command. A shortened output would then change the
//! result without the model seeing a note. This module reads the running script from Codex's session file and allows
//! shortening only when every part of it is known to do no more than show outputs.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};

const TAIL: u64 = 8 << 20;
const HEAD: usize = 1000;
const RUNNING: &str = ":\"Script running with cell ID ";

const CALLS: &[&str] =
    &["text", "notify", "load", "exit", "yield_control", "String", "if", "for", "catch", "async", "return"];
const DENIED: &[&str] = &[
    "function",
    "new",
    "while",
    "do",
    "switch",
    "typeof",
    "in",
    "instanceof",
    "delete",
    "throw",
    "eval",
    "class",
    "void",
    "yield",
    "globalThis",
    "this",
    "arguments",
    "with",
    "import",
];
const RESERVED: &[&str] = &["text", "notify", "tools", "Promise", "JSON", "String", "store", "load", "output"];
const MEMBERS: &[&str] = &[
    "output",
    "value",
    "reason",
    "status",
    "exit_code",
    "session_id",
    "chunk_id",
    "wall_time_seconds",
    "original_token_count",
    "message",
    "allSettled",
    "all",
    "then",
    "catch",
    "forEach",
    "map",
    "entries",
    "raw",
    "stringify",
];
const COMPARED: &[&str] = &["status", "exit_code", "session_id"];
const PUNCT: &[&str] = &[
    "===", "!==", "...", "=>", "??", "?.", "==", "!=", "<=", ">=", "&&", "||", "++", "+=", "(", ")", "[", "]", "{",
    "}", ",", ";", ":", ".", "=", "+", "?", "!", "<", ">",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok<'a> {
    Word(&'a str),
    Num,
    Str,
    P(&'static str),
}
use Tok::{Num, Str, Word, P};

pub(crate) fn output_is_only_shown(event: &Value) -> bool {
    let from_script = event["tool_use_id"].as_str().is_some_and(|id| id.starts_with("exec-"));
    match event["transcript_path"].as_str().and_then(tail) {
        Some(session) => {
            let scripts = running(&session);
            (!from_script || !scripts.is_empty()) && scripts.iter().all(|s| only_shows(s))
        }
        None => !from_script,
    }
}

fn tail(path: &str) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn after<'a>(text: &'a str, mark: &str, end: char) -> Option<&'a str> {
    let rest = &text[text.find(mark)? + mark.len()..];
    rest.find(end).map(|e| &rest[..e])
}

fn running(session: &str) -> Vec<String> {
    let mut open: Vec<(String, String)> = Vec::new();
    let mut waits: HashMap<String, String> = HashMap::new();
    for line in session.lines() {
        let head = &line[..(0..=HEAD.min(line.len())).rev().find(|&i| line.is_char_boundary(i)).unwrap_or(0)];
        if head.contains("_call_output\"") {
            let Some(call) = after(head, "\"call_id\":\"", '"') else { continue };
            let id = waits.remove(call).unwrap_or_else(|| call.to_string());
            match after(head, RUNNING, '\\') {
                Some(cell) => open.iter_mut().filter(|(i, _)| *i == id).for_each(|(i, _)| *i = format!("cell {cell}")),
                None => open.retain(|(i, _)| *i != id),
            }
        } else if head.contains("\"custom_tool_call\"") || head.contains("\"function_call\"") {
            let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
            let p = &row["payload"];
            let (Some(name), Some(id)) = (p["name"].as_str(), p["call_id"].as_str()) else { continue };
            match (p["type"].as_str(), name) {
                (Some("custom_tool_call"), "exec") => {
                    open.push((id.to_string(), p["input"].as_str().unwrap_or("?").to_string()));
                }
                (Some("function_call"), "wait") => {
                    let args = p["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok());
                    if let Some(cell) = args.as_ref().and_then(|a| a["cell_id"].as_str()) {
                        waits.insert(id.to_string(), format!("cell {cell}"));
                    }
                }
                _ => {}
            }
        }
    }
    open.into_iter().map(|(_, script)| script).collect()
}

fn tokens<'a>(s: &'a str, out: &mut Vec<Tok<'a>>) -> Option<()> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            c if c.is_ascii_whitespace() => i += 1,
            b'/' if b.get(i + 1) == Some(&b'/') => i += s[i..].find('\n').unwrap_or(s.len() - i),
            b'/' if b.get(i + 1) == Some(&b'*') => i += s[i..].find("*/")? + 2,
            q @ (b'"' | b'\'') => {
                i += 1;
                while *b.get(i)? != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                out.push(Str);
            }
            b'`' => i = template(s, i + 1, out)?,
            c if c.is_ascii_digit() => {
                i += b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'.').count();
                out.push(Num);
            }
            c if c.is_ascii_alphabetic() || c == b'_' || c == b'$' => {
                let n = b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || b"_$".contains(c)).count();
                out.push(Word(&s[i..i + n]));
                i += n;
            }
            _ => {
                let p = PUNCT.iter().find(|p| b[i..].starts_with(p.as_bytes()))?;
                out.push(P(p));
                i += p.len();
            }
        }
    }
    Some(())
}

fn template<'a>(s: &'a str, mut i: usize, out: &mut Vec<Tok<'a>>) -> Option<usize> {
    let b = s.as_bytes();
    out.extend([P("("), Str]);
    loop {
        match *b.get(i)? {
            b'`' => {
                out.push(P(")"));
                return Some(i + 1);
            }
            b'\\' => i += 2,
            b'$' if b.get(i + 1) == Some(&b'{') => {
                let end = i + 2 + s.get(i + 2..)?.find('}')?;
                let inner = &s[i + 2..end];
                if inner.contains(['{', '`', '"', '\'', '/']) {
                    return None;
                }
                out.extend([P("+"), P("(")]);
                tokens(inner, out)?;
                out.push(P(")"));
                i = end + 1;
            }
            _ => i += 1,
        }
    }
}

struct Script<'a> {
    t: Vec<Tok<'a>>,
    pair: Vec<usize>,
}

impl<'a> Script<'a> {
    fn new(source: &'a str) -> Option<Script<'a>> {
        let mut t = Vec::new();
        tokens(source, &mut t)?;
        let mut pair = vec![usize::MAX; t.len()];
        let mut open = Vec::new();
        for i in 0..t.len() {
            match t[i] {
                P("(" | "[" | "{") => open.push(i),
                P(close @ (")" | "]" | "}")) => {
                    let o = open.pop()?;
                    if !matches!((t[o], close), (P("("), ")") | (P("["), "]") | (P("{"), "}")) {
                        return None;
                    }
                    (pair[o], pair[i]) = (i, o);
                }
                _ => {}
            }
        }
        open.is_empty().then_some(Script { t, pair })
    }

    fn at(&self, i: usize) -> Tok<'a> {
        self.t.get(i).copied().unwrap_or(P(";"))
    }

    fn before(&self, i: usize) -> Tok<'a> {
        i.checked_sub(1).map_or(P(";"), |j| self.t[j])
    }

    fn member(&self, i: usize) -> bool {
        matches!(self.before(i), P("." | "?."))
    }

    fn key(&self, i: usize) -> bool {
        self.at(i + 1) == P(":") && matches!(self.before(i), P("{" | ","))
    }

    fn end_of_expression(&self, mut i: usize) -> usize {
        while i < self.t.len() {
            match self.t[i] {
                P("(" | "[" | "{") => i = self.pair[i],
                P(";" | ")" | "]" | "}") | Word("const" | "let" | "var" | "for" | "if" | "return") => return i,
                _ => {}
            }
            i += 1;
        }
        i
    }

    fn start_of_receiver(&self, dot: usize) -> usize {
        let mut i = dot;
        while i > 0 {
            match self.t[i - 1] {
                P(")" | "]" | "}") => i = self.pair[i - 1],
                Word(_) | Str | P("." | "?.") => i -= 1,
                _ => break,
            }
        }
        i
    }

    fn names(&self, from: usize, to: usize) -> impl Iterator<Item = &'a str> + '_ {
        (from..to).filter(|&i| !self.member(i)).filter_map(|i| match self.t[i] {
            Word(w) => Some(w),
            _ => None,
        })
    }

    fn bindings(&self) -> Option<Vec<(&'a str, usize, usize)>> {
        let mut out = Vec::new();
        for i in 0..self.t.len() {
            match self.t[i] {
                Word("const" | "let" | "var") => {
                    let mut to = i + 1;
                    while !matches!(self.at(to), P("=" | ";") | Word("of")) {
                        to = if matches!(self.at(to), P("(" | "[" | "{")) { self.pair[to] } else { to } + 1;
                    }
                    let source = (to + 1, self.end_of_expression(to + 1));
                    out.extend(self.names(i + 1, to).map(|n| (n, source.0, source.1)));
                }
                P("=" | "+=") => match self.before(i) {
                    Word(n) if !self.member(i - 1) => out.push((n, i + 1, self.end_of_expression(i + 1))),
                    P("]" | "}") if matches!(self.before(self.pair[i - 1]), Word("const" | "let" | "var")) => {}
                    _ => return None,
                },
                P("=>") => {
                    let from = if self.before(i) == P(")") { self.pair[i - 1] } else { i.checked_sub(1)? };
                    let first = if self.before(from) == Word("async") { from - 1 } else { from };
                    let mut sources = Vec::new();
                    match (self.before(first), first.checked_sub(2).map(|j| self.t[j])) {
                        (P("("), Some(Word("map" | "forEach"))) if self.member(first - 2) => {
                            sources.push((self.start_of_receiver(first - 3), first - 3));
                        }
                        (P("="), Some(Word(f))) => {
                            for j in (0..self.t.len()).filter(|&j| self.t[j] == Word(f) && j != first - 2) {
                                if self.at(j + 1) != P("(") {
                                    sources.push((0, self.t.len()));
                                } else {
                                    sources.push((j + 2, self.pair[j + 1]));
                                }
                            }
                        }
                        _ => sources.push((0, self.t.len())),
                    }
                    for n in self.names(from, i) {
                        out.extend(sources.iter().map(|&(a, b)| (n, a, b)));
                    }
                }
                _ => {}
            }
        }
        Some(out)
    }

    fn only_shows(&self) -> Option<()> {
        let ok = |b: bool| b.then_some(());
        let bound = self.bindings()?;
        ok(bound.iter().all(|(n, _, _)| !RESERVED.contains(n) || *n == "output"))?;
        let mut results: HashSet<&str> = HashSet::from(["tools", "output"]);
        while let Some((n, _, _)) =
            bound.iter().find(|(n, a, b)| !results.contains(n) && self.names(*a, *b).any(|w| results.contains(w)))
        {
            results.insert(n);
        }
        for i in 0..self.t.len() {
            match self.t[i] {
                Word(w) if self.member(i) => {
                    let of_tools = i >= 2 && self.t[i - 2] == Word("tools");
                    let counts = w == "length" && self.loop_limit(i);
                    ok(of_tools || counts || MEMBERS.contains(&w))?;
                    if of_tools {
                        ok(self.at(i + 1) == P("("))?;
                        ok(self.arguments_are_free_of(&results, i + 1))?;
                    }
                    ok(w != "output" || self.at(i + 1) != P("["))?;
                }
                Word(w) if !self.key(i) => {
                    ok(!DENIED.contains(&w))?;
                    ok(w != "tools" || self.at(i + 1) == P("."))?;
                    let called = self.at(i + 1) == P("(");
                    ok(!called || CALLS.contains(&w) || w == "await" || w == "of" || bound.iter().any(|b| b.0 == w))?;
                }
                P("===" | "!==" | "==" | "!=") => {
                    let safe = matches!(self.before(i), Word(w) if COMPARED.contains(&w) && self.member(i - 1));
                    ok(safe && matches!(self.at(i + 1), Str | Num | Word("null" | "undefined")))?;
                }
                P("<") => ok(self.at(i + 2) == P(".") && self.loop_limit(i + 3))?,
                P(">" | "<=" | ">=") => return None,
                P("++") => ok(matches!(self.before(i), Word(w) if !results.contains(w)))?,
                P("+") => ok(match self.before(i) {
                    Word(w) => !["return", "await", "of"].contains(&w),
                    Str | Num | P(")" | "]") => true,
                    _ => false,
                })?,
                _ => {}
            }
        }
        Some(())
    }

    fn loop_limit(&self, i: usize) -> bool {
        self.at(i) == Word("length")
            && i >= 8
            && self.at(i + 1) == P(";")
            && matches!(self.t[i - 2], Word(_))
            && self.t[i - 3] == P("<")
            && self.t[i - 5] == P(";")
            && self.t[i - 7] == P("=")
            && matches!(self.at(i + 3), P("++"))
    }

    fn arguments_are_free_of(&self, results: &HashSet<&str>, open: usize) -> bool {
        (open + 1..self.pair[open]).all(|i| match self.t[i] {
            Word("await" | "output" | "text") => self.key(i),
            Word(w) => self.member(i) || self.key(i) || !results.contains(w),
            _ => true,
        })
    }
}

pub(crate) fn only_shows(script: &str) -> bool {
    Script::new(script).and_then(|s| s.only_shows()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHOWS: &[&str] = &[
        r#"text(await tools.exec_command({cmd:"git log"}))"#,
        r#"text((await tools.exec_command({cmd:"git log",max_output_tokens:3000})).output)"#,
        "const r = await tools.exec_command({cmd:'git log'});\ntext(r.output);\ntext(r)",
        "// @exec: {\"yield_time_ms\": 1000}\nconst r=await tools.exec_command({cmd:`rg \\`x\\` src`});text(`exit ${r.exit_code}: ${r.output}`)",
        r#"const rs=await Promise.allSettled([tools.exec_command({cmd:"a"}),tools.exec_command({cmd:"b"})]);for(const r of rs)text(r.value?.output??r.reason)"#,
        r#"const rs=await Promise.all([tools.exec_command({cmd:"a"})]);rs.forEach((r,i)=>text("== "+i+"\n"+r.output))"#,
        r#"await Promise.allSettled([tools.exec_command({cmd:"a"})]).then(text)"#,
        r#"const cmds=["a","b"];for(const cmd of cmds){const r=await tools.exec_command({cmd,workdir:"x"});text(r.output)}"#,
        r#"await Promise.all(["a","b"].map(async cmd=>text((await tools.exec_command({cmd})).output)))"#,
        r#"const rs=await Promise.all([["n","a"]].map(([n,c])=>tools.exec_command({cmd:c})));for(let i=0;i<rs.length;i++)text(rs[i].output)"#,
        r#"const run=async(c)=>text((await tools.exec_command({cmd:c})).output);await run("a");await run("b")"#,
        r#"const r=await tools.exec_command({cmd:"a"});if(r.exit_code===0){text(r.output||"nothing")}else text(JSON.stringify(r))"#,
        r#"text(load("earlier"));text(await tools.exec_command({cmd:"cargo test"}))"#,
        r#"const patch="*** Begin";text(await tools.apply_patch(patch));text(await tools.exec_command({cmd:"cargo test"}))"#,
        r#"const rs=await Promise.allSettled([tools.exec_command({cmd:"a"})]);rs.forEach(r=>text(r.status==="fulfilled"?r.value.output:r.reason))"#,
    ];

    const COMPUTES: &[&str] = &[
        r#"const r=await tools.exec_command({cmd:"rg --files"});text(r.output.split("\n").length)"#,
        r#"const r=await tools.exec_command({cmd:"rg --files"});text(r.output.length)"#,
        r#"const o=(await tools.exec_command({cmd:"a"})).output;for(const l of o.split("\n"))text(l)"#,
        r#"const r=await tools.exec_command({cmd:"cat a.json"});text(JSON.parse(r.output).version)"#,
        r#"const r=await tools.exec_command({cmd:"a"});if(r.output==="clean")text("ok")"#,
        r#"const r=await tools.exec_command({cmd:"a"});if("clean"==r.output)text("ok")"#,
        r#"const r=await tools.exec_command({cmd:"wc -l a"});text(+r.output+1)"#,
        r#"const f=async()=>{const r=await tools.exec_command({cmd:"wc -l a"});return +r.output};text(await f())"#,
        r#"let n=(await tools.exec_command({cmd:"wc -l a"})).output;n++;text(n)"#,
        r#"const r=await tools.exec_command({cmd:"a"});if(r.output>5)text("many")"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(r.output.slice(0,4000))"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(r.output[0])"#,
        r#"const r=await tools.exec_command({cmd:"a"});store("a",r.output);text("saved")"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(/error/.test(r.output))"#,
        r#"const f=await tools.exec_command({cmd:"git rev-parse HEAD"});text(await tools.exec_command({cmd:`git show ${f.output}`}))"#,
        r#"const f=(await tools.exec_command({cmd:"a"})).output;const c="cat "+f;text(await tools.exec_command({cmd:c}))"#,
        r#"const {output:f}=await tools.exec_command({cmd:"a"});text(await tools.exec_command({cmd:"cat "+f}))"#,
        r#"const {output="",f=output}=await tools.exec_command({cmd:"a"});text(await tools.exec_command({cmd:f}))"#,
        r#"const run=c=>tools.exec_command({cmd:c});const a=await run("a");text(await run(a.output))"#,
        r#"const run=c=>tools.exec_command({cmd:c});const a=await tools.exec_command({cmd:"a"});text(await Promise.all([a.output].map(run)))"#,
        r#"let c="a";for(const x of ["1"]){const r=await tools.exec_command({cmd:c});c=r.output;text(c)}"#,
        r#"const t=text;const r=await tools.exec_command({cmd:"a"});const s={};s.x=r.output;t(s)"#,
        r#"const text=o=>o;text(await tools.exec_command({cmd:"a"}))"#,
        r#"const x=tools;const r=await x.exec_command({cmd:"a"});text(r)"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(new Set(r.output))"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(eval(r.output))"#,
        r#"const r=await tools.exec_command({cmd:"a"});text(r.output"#,
        r#"const r=await tools.exec_command({cmd:"a});text(r.output)"#,
    ];

    #[test]
    fn a_script_that_only_shows_its_outputs_is_told_from_one_that_computes() {
        for s in SHOWS {
            assert!(only_shows(s), "{s}");
        }
        for s in COMPUTES {
            assert!(!only_shows(s), "{s}");
        }
    }

    fn call(id: &str, script: &str) -> String {
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":id,"name":"exec","input":script}})
            .to_string()
    }

    fn done(id: &str, kind: &str, text: &str) -> String {
        format!(
            r#"{{"timestamp":"t","type":"response_item","payload":{{"type":"{kind}","call_id":"{id}","output":[{{"type":"input_text","text":{}}}]}}}}"#,
            json!(text)
        )
    }

    fn wait(id: &str, cell: &str) -> String {
        json!({"type":"response_item","payload":{"type":"function_call","call_id":id,"name":"wait",
            "arguments":json!({"cell_id":cell}).to_string()}})
        .to_string()
    }

    #[test]
    fn a_script_runs_until_its_result_or_the_result_of_the_last_wait_for_it() {
        let (out, waited) = ("custom_tool_call_output", "function_call_output");
        let mut log = vec![call("c1", "one"), done("c1", out, "Script completed\nOutput:\nx"), call("c2", "two")];
        assert_eq!(running(&log.join("\n")), ["two"]);
        log.push(done("c2", out, "Script running with cell ID g1:7\nWall time 30 seconds"));
        log.push(call("c3", "three"));
        assert_eq!(running(&log.join("\n")), ["two", "three"]);
        log.push(done("c3", out, "Script completed\nOutput:\nScript running with cell ID g1:9\n"));
        log.extend([wait("w1", "g1:7"), done("w1", waited, "Script running with cell ID g1:7\nWall time 9 seconds")]);
        assert_eq!(running(&log.join("\n")), ["two"]);
        log.extend([wait("w2", "g1:7"), done("w2", waited, "Script completed\nOutput:\ny")]);
        assert!(running(&log.join("\n")).is_empty());
    }

    #[test]
    fn a_command_from_a_script_that_cannot_be_read_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let event = |id: &str, path: Option<&std::path::Path>| json!({"tool_use_id": id, "transcript_path": path});
        for (script, shown) in [(SHOWS[0], true), (COMPUTES[0], false)] {
            std::fs::write(&path, call("c1", script)).unwrap();
            assert_eq!(output_is_only_shown(&event("exec-1", Some(&path))), shown);
        }
        std::fs::write(&path, "").unwrap();
        assert!(!output_is_only_shown(&event("exec-1", Some(&path))));
        assert!(!output_is_only_shown(&event("exec-1", None)));
        assert!(output_is_only_shown(&event("call_1", Some(&path))));
        assert!(output_is_only_shown(&event("call_1", None)));
    }
}
