//! Claude Code `PostToolUse` hook (behaviour checked end to end in Claude Code):
//! rebuild each tool's native output shape and swap only the text field; read the whole file / the
//! persisted full output when Claude Code had cut it (never summarise a partial view); keep replacements under Claude
//! Code's own size limits; instructions go in the hook's `additionalContext`, the data keeps neutral markers.

use crate::pipeline::{process, Settings};
use crate::json::{self, Val};
use crate::text;
use crate::store::Store;
use crate::tokens::ntok;
use indexmap::IndexMap;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

pub const DATA_EXT: &[&str] = &[".json", ".jsonl", ".ndjson", ".csv", ".tsv", ".log", ".html", ".htm", ".xml"];
pub const READ_MIN_TOKENS: usize = 2000;
const MAX_FILE_BYTES: u64 = 20_000_000;
fn char_budget(tool: &str) -> Option<usize> {
    match tool {
        "Bash" | "PowerShell" => Some(25_000),
        t if t.starts_with("mcp__") => Some(40_000),
        _ => None,
    }
}
const TIGHTER: [(usize, usize, usize); 3] = [(15, 400, 30), (10, 200, 20), (5, 120, 10)];

fn more_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"pithio_more\(handle='([0-9a-f]{16})'\)").unwrap())
}

/// One tool output the hook looked at, for the meter: shortened (`tokens_out < tokens_in`, with a hook note to the
/// model), or left unchanged (`tokens_out == tokens_in`, `method` says why; no note, never any text).
#[derive(Debug, Clone)]
pub struct Note {
    pub tool: String,
    pub tokens_in: usize,
    pub tokens_out: usize,
    pub method: String,
    pub handle: Option<String>,
    pub whole_file: bool,
    /// The original is a JSON record list, so `more --record` can fetch one record.
    pub records: bool,
    /// The original has a table form: its main table's rows and one example query that runs (`pithio q`).
    pub query: Option<(usize, String)>,
}

pub struct Ctx<'a> {
    pub store: &'a Store,
    pub settings: &'a Settings,
    pub notes: Vec<Note>,
}

/// Whether a tool result is a local file's contents: file-reading tools, or a shell command that prints a file and
/// fetches nothing from the web. Such HTML is source code, not a page (`Settings::source_file`).
pub fn reads_local_file(tool: &str, command: Option<&str>) -> bool {
    let t = tool.to_ascii_lowercase();
    if matches!(t.as_str(), "read" | "view" | "read_file" | "read_many_files" | "str_replace_editor") {
        return true;
    }
    let Some(cmd) = command else { return false };
    let c = cmd.trim().to_ascii_lowercase();
    if ["http://", "https://", "curl", "wget", "invoke-webrequest", "iwr ", "lynx", "w3m"].iter().any(|w| c.contains(w)) {
        return false;
    }
    c.split(['\n', ';', '&']).map(str::trim).filter(|p| !p.is_empty()).any(|cmd| {
        let part = cmd.split('|').next().unwrap_or("").trim();
        let mut words = part.trim_start_matches('(').split_whitespace().skip_while(|w| w.contains('=') && !w.starts_with('-'));
        let first = words.next().unwrap_or("");
        let first = first.trim_matches(['"', '\'']);
        let first = first.rsplit(['/', '\\']).next().unwrap_or(first).trim_end_matches(".exe");
        let has_file = words.any(|w| !w.starts_with('-') && !w.starts_with('<') && !w.chars().all(|ch| ch.is_ascii_digit()));
        (has_file && matches!(first, "cat" | "type" | "head" | "tail" | "less" | "more" | "nl" | "bat" | "sed" | "awk" | "get-content"
                              | "gc" | "grep" | "rg" | "ag" | "findstr" | "select-string" | "sls"))
            || (first == "git" && part.contains(" show ") && part.contains(':'))
    })
}

/// Whether a command that prints a local file prints data (`.json`, `.csv`, `.log`, ... or a file under a `log`
/// folder): data is shortened as usual; any other local file (source, Markdown, YAML, config) the agent may edit, and
/// it passes whole.
pub fn names_data_file(command: &str) -> bool {
    let c = command.to_ascii_lowercase();
    DATA_EXT.iter().any(|e| c.contains(e)) || c.contains("/log") || c.contains("\\log") || c.contains(".log")
}

/// Whether a shell command runs pithio's own recovery (`pithio more`, under any path): its output is the original
/// the agent asked for and is never shortened again.
pub fn is_recovery(command: Option<&str>) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r#"(?i)(^|[\s;&|("'/\\])pithio(\.exe)?["']?\s+more\b"#).unwrap());
    command.is_some_and(|c| r.is_match(c))
}

/// Ok(None) = leave unchanged; Err = the engine failed (the hook then prints nothing).
#[allow(clippy::result_unit_err)]
pub fn trim(text: &str, tool: &str, ctx: &mut Ctx) -> Result<Option<String>, ()> {
    trim_from(text, tool, None, ctx)
}

/// `trim`, knowing the shell command that produced the text (so a file read is told apart from a fetched page).
#[allow(clippy::result_unit_err)]
pub fn trim_from(text: &str, tool: &str, command: Option<&str>, ctx: &mut Ctx) -> Result<Option<String>, ()> {
    if text::strip(text).is_empty() {
        return Ok(None);
    }
    if is_recovery(command) {
        ctx.notes.push(Note::unchanged(tool, ntok(text), "passthrough(recovery)"));
        return Ok(None);
    }
    if command.is_some_and(|c| reads_local_file(tool, Some(c)) && !names_data_file(c)) {
        ctx.notes.push(Note::unchanged(tool, ntok(text), "passthrough(local file)"));
        return Ok(None);
    }
    let local = Settings { source_file: reads_local_file(tool, command), ..ctx.settings.clone() };
    let settings = &local;
    let mut r = process(text, ctx.store, settings, None).map_err(|_| ())?;
    let huge = char_budget(tool).is_some_and(|b| text.len() > 40 * b && text::len(&r.text) > b);
    r = if huge {
        let (mi, pc, mr) = TIGHTER[TIGHTER.len() - 1];
        let budget = char_budget(tool).unwrap_or(usize::MAX);
        let s = Settings { max_items: settings.max_items.min(mi), preview_chars: settings.preview_chars.min(pc),
                           max_rows: settings.max_rows.min(mr), full_view_tokens: settings.full_view_tokens.min(budget / 5),
                           ..settings.clone() };
        process(text, ctx.store, &s, None).map_err(|_| ())?
    } else {
        r
    };
    if let Some(budget) = char_budget(tool).filter(|_| !huge) {
        for (mi, pc, mr) in TIGHTER {
            if text::len(&r.text) <= budget {
                break;
            }
            let mut s = settings.clone();
            s.max_items = s.max_items.min(mi);
            s.preview_chars = s.preview_chars.min(pc);
            s.max_rows = s.max_rows.min(mr);
            s.full_view_tokens = s.full_view_tokens.min(budget / 5);
            r = process(text, ctx.store, &s, None).map_err(|_| ())?;
        }
    }
    let over = char_budget(tool).is_some_and(|b| text::len(&r.text) > b);
    if r.text == text || over {
        ctx.notes.push(Note::unchanged(tool, r.tokens_in, if over { "passthrough(over the agent's limit)" } else { &r.method }));
        return Ok(None);
    }
    let handle = more_re().captures(&r.text).map(|c| c[1].to_string());
    let out = more_re().replace_all(&r.text, |c: &regex::Captures| format!("kept locally as handle {}", &c[1])).into_owned();
    let t_out = ntok(&out);
    if t_out >= ntok(text) {
        ctx.notes.push(Note::unchanged(tool, r.tokens_in, "passthrough(no gain)"));
        return Ok(None);
    }
    let records = handle.is_some() && crate::detect::detect(text) == "records";
    if let Some(h) = &handle {
        ctx.store.put_shown(h, &out);
    }
    let query = if handle.is_some() { crate::frame::hint(text) } else { None };
    ctx.notes.push(Note { tool: tool.into(), tokens_in: r.tokens_in, tokens_out: t_out, method: r.method, handle, whole_file: false, records, query });
    Ok(Some(out))
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Note {
    pub fn unchanged(tool: &str, tokens: usize, why: &str) -> Note {
        Note { tool: tool.into(), tokens_in: tokens, tokens_out: tokens, method: why.into(), handle: None, whole_file: false, records: false, query: None }
    }

    pub fn shortened(&self) -> bool {
        self.tokens_out < self.tokens_in
    }
}

/// The hook's own message to the model (shown by Claude Code as coming from a hook, not from the tool output).
pub fn context_note(notes: &[Note], more_cmd: &str) -> String {
    notes.iter().filter(|n| n.shortened()).map(|n| {
        let how = match &n.handle {
            Some(h) if n.records => format!(" The full original is stored on this machine: `{more_cmd} {h}` reads it (add --start N to page, --grep TEXT for matching lines, --item N for item N of the list (1 = first), --record FIELD VALUE for one record, --field NAME for one field of it)."),
            Some(h) => format!(" The full original is stored on this machine: `{more_cmd} {h}` reads it (add --start N to page, --grep TEXT for matching lines)."),
            None => String::new(),
        };
        let ask = match (&n.handle, &n.query) {
            (Some(h), Some((rows, example))) => {
                let q_cmd = more_cmd.strip_suffix(" more").map_or_else(|| format!("{more_cmd} q"), |b| format!("{b} q"));
                format!(" For exact counts, sums, filters or lookups over its {} rows, query it instead of reading: `{q_cmd} {h} \"{}\"` (SQL, FROM optional; the query can also be `count <condition>`, `find <column> = <value>` or `grep <text>`, as in `{q_cmd} {h} \"grep timeout\"`; `{q_cmd} {h}` lists the columns).",
                        thousands(*rows), example.replace('"', "\\\""))
            }
            _ => String::new(),
        };
        let absent = if n.handle.is_some() {
            " Parts may be left out of this view: if what you need is not shown, check the original before answering that it is absent or unknown."
        } else { "" };
        let ask = ask + absent;
        let whole = if n.whole_file {
            " Claude Code had shown only part of this file; pithio read the whole file, so its counts and summary cover all of it (any 'PARTIAL view' notice refers to the original file, not to this summary)."
        } else { "" };
        format!("pithio (a token-saving hook the user installed) shortened this {} result from {} to {} tokens; lines starting with '[pithio:' are its notes, not data.{whole}{how}",
                n.tool, thousands(n.tokens_in), thousands(n.tokens_out)) + &ask
    }).collect::<Vec<_>>().join(" ")
}

fn read_full(path: &str) -> Option<String> {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    String::from_utf8(std::fs::read(p).ok()?).ok()
}

fn suffix(p: &str) -> String {
    let name = p.rsplit(['/', '\\']).next().unwrap_or("");
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => name[i..].to_lowercase(),
        _ => String::new(),
    }
}

fn s(x: &str) -> Val {
    Val::Str(x.into())
}

fn dict_with(d: &IndexMap<String, Val>, k: &str, v: Val) -> Val {
    let mut n = d.clone();
    n.insert(k.into(), v);
    Val::Dict(n)
}

macro_rules! opt {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return Ok(None),
        }
    };
}

/// The replacement `tool_response` in the tool's own shape; Ok(None) = leave the output alone; Err = an input
/// the hook cannot handle (it then prints nothing and the output passes unchanged).
#[allow(clippy::result_unit_err)]
pub fn rewrite(payload: &Val, ctx: &mut Ctx) -> Result<Option<Val>, ()> {
    let p = opt!(payload.as_dict());
    if p.get("hook_event_name").and_then(Val::as_str).unwrap_or("PostToolUse") != "PostToolUse" {
        return Ok(None);
    }
    let tool = p.get("tool_name").and_then(Val::as_str).unwrap_or("").to_string();
    let empty = IndexMap::new();
    let args = p.get("tool_input").and_then(Val::as_dict).unwrap_or(&empty);
    let resp = opt!(p.get("tool_response"));
    if matches!(resp, Val::Null) || (matches!(resp, Val::Str(_)) && !tool.starts_with("mcp__")) {
        return Ok(None);
    }
    if tool == "Bash" || tool == "PowerShell" {
        let r = opt!(resp.as_dict());
        let Some(Val::Str(stdout)) = r.get("stdout") else { return Ok(None) };
        if r.get("isImage").is_some_and(crate::value::truthy) {
            return Ok(None);
        }
        let text = match r.get("persistedOutputPath") {
            Some(pp) if crate::value::truthy(pp) => opt!(pp.as_str().and_then(read_full)),
            _ => stdout.clone(),
        };
        let command = args.get("command").and_then(Val::as_str);
        let session = p.get("session_id").and_then(Val::as_str).unwrap_or("");
        let transcript = p.get("transcript_path").and_then(Val::as_str);
        let rerun = command.and_then(|c| crate::rerun::identical(ctx.store, session, transcript, c, &text));
        if let Some(c) = command {
            crate::rerun::record(ctx.store, session, c, &text);
        }
        let out = match rerun {
            Some((note, handle)) => {
                let shown = more_re().replace_all(&note, |c: &regex::Captures| format!("kept locally as handle {}", &c[1])).into_owned();
                ctx.notes.push(Note { tool: tool.clone(), tokens_in: ntok(&text), tokens_out: ntok(&shown), method: "rerun(identical)".into(),
                                      handle: Some(handle), whole_file: false, records: false, query: None });
                shown
            }
            None => opt!(trim_from(&text, &tool, command, ctx)?),
        };
        let mut n: IndexMap<String, Val> = r.iter()
            .filter(|(k, _)| k.as_str() != "persistedOutputPath" && k.as_str() != "persistedOutputSize")
            .map(|(k, v)| (k.clone(), v.clone())).collect();
        n.insert("stdout".into(), s(&out));
        return Ok(Some(Val::Dict(n)));
    }
    if tool == "Read" {
        let r = opt!(resp.as_dict());
        if !r.get("type").is_some_and(|t| crate::value::is_str(t, "text")) {
            return Ok(None);
        }
        let f = opt!(r.get("file").and_then(Val::as_dict));
        let fp = f.get("filePath").map(crate::value::to_text).unwrap_or_default();
        if args.contains_key("offset") || args.contains_key("limit") || !DATA_EXT.contains(&suffix(&fp).as_str()) {
            return Ok(None);
        }
        let num = |k: &str| match f.get(k) { Some(Val::Int(x)) => x.parse::<i64>().ok(), _ => None };
        let partial = f.get("truncatedByTokenCap").is_some_and(crate::value::truthy)
            || matches!((num("numLines"), num("totalLines")), (Some(a), Some(b)) if a < b);
        let content = if partial {
            opt!(read_full(&fp))
        } else {
            opt!(f.get("content").and_then(Val::as_str)).to_string()
        };
        if content.chars().count() < READ_MIN_TOKENS || ntok(&content) < READ_MIN_TOKENS {
            return Ok(None);
        }
        let out = opt!(trim(&content, &tool, ctx)?);
        if partial {
            if let Some(last) = ctx.notes.last_mut() {
                last.whole_file = true;
            }
        }
        let n = out.matches('\n').count() + 1;
        let mut nf = f.clone();
        nf.insert("content".into(), s(&out));
        nf.insert("numLines".into(), Val::Int(n.to_string()));
        nf.insert("startLine".into(), Val::Int("1".into()));
        nf.insert("totalLines".into(), Val::Int(n.to_string()));
        if nf.contains_key("truncatedByTokenCap") {
            nf.insert("truncatedByTokenCap".into(), Val::Bool(false));
        }
        return Ok(Some(dict_with(r, "file", Val::Dict(nf))));
    }
    if tool == "Grep" {
        let r = opt!(resp.as_dict());
        if !r.get("mode").is_some_and(|m| crate::value::is_str(m, "content")) {
            return Ok(None);
        }
        let c = opt!(r.get("content").and_then(Val::as_str)).to_string();
        let out = opt!(trim(&c, &tool, ctx)?);
        return Ok(Some(dict_with(r, "content", s(&out))));
    }
    if tool == "WebFetch" {
        let r = opt!(resp.as_dict());
        let c = opt!(r.get("result").and_then(Val::as_str)).to_string();
        let out = opt!(trim(&c, &tool, ctx)?);
        return Ok(Some(dict_with(r, "result", s(&out))));
    }
    if tool.starts_with("mcp__") {
        if tool.starts_with("mcp__pithio__") {
            return Ok(None);
        }
        return mcp_blocks(resp, &tool, ctx);
    }
    Ok(None)
}

fn mcp_blocks(resp: &Val, tool: &str, ctx: &mut Ctx) -> Result<Option<Val>, ()> {
    if let Val::Str(t) = resp {
        return Ok(trim(t, tool, ctx)?.map(|o| s(&o)));
    }
    let blocks = match resp {
        Val::Dict(d) => opt!(d.get("content").and_then(Val::as_list)),
        Val::List(l) => l,
        _ => return Ok(None),
    };
    let mut changed = false;
    let mut nb = Vec::with_capacity(blocks.len());
    for b in blocks {
        if let Val::Dict(bd) = b {
            if bd.get("type").is_some_and(|t| crate::value::is_str(t, "text")) {
                if let Some(Val::Str(t)) = bd.get("text") {
                    if let Some(o) = trim(t, tool, ctx)? {
                        nb.push(dict_with(bd, "text", s(&o)));
                        changed = true;
                        continue;
                    }
                }
            }
        }
        nb.push(b.clone());
    }
    if !changed {
        return Ok(None);
    }
    Ok(Some(match resp {
        Val::Dict(d) => dict_with(d, "content", Val::List(nb)),
        _ => Val::List(nb),
    }))
}

/// The text fields the hook could trim (fast path, no tokenizer).
pub fn worth_trying(payload: &Val, min_tokens: usize) -> bool {
    response_texts(payload).iter().any(|t| t.len() >= min_tokens && t.chars().count() >= min_tokens)
}

fn response_texts(payload: &Val) -> Vec<&str> {
    let Some(resp) = payload.as_dict().and_then(|p| p.get("tool_response")) else { return Vec::new() };
    let mut texts: Vec<&str> = Vec::new();
    let blocks = match resp {
        Val::Dict(r) => {
            for k in ["stdout", "content", "result"] {
                if let Some(Val::Str(x)) = r.get(k) { texts.push(x); }
            }
            if let Some(Val::Dict(f)) = r.get("file") {
                if let Some(Val::Str(x)) = f.get("content") { texts.push(x); }
            }
            r.get("content")
        }
        other => Some(other),
    };
    if let Val::Str(x) = resp { texts.push(x); }
    if let Some(Val::List(bl)) = blocks {
        for b in bl {
            if let Some(Val::Str(x)) = b.as_dict().and_then(|d| d.get("text")) { texts.push(x); }
        }
    }
    texts
}

fn seen_unchanged(payload: &Val, why: &str) -> Note {
    let tool = payload.as_dict().and_then(|p| p.get("tool_name")).and_then(Val::as_str).unwrap_or("?");
    let texts = response_texts(payload);
    let chars: usize = texts.iter().map(|t| t.len()).sum();
    let tokens = if chars <= 200_000 { texts.iter().map(|t| ntok(t)).sum() } else { chars / 4 };
    Note::unchanged(tool, tokens, why)
}

/// Full hook: raw event JSON → reply JSON (None = print nothing). Never panics on bad input.
pub fn run(raw: &str, store: &Store, settings: &Settings, more_cmd: &str) -> (Option<String>, Vec<Note>) {
    let Ok(payload) = json::loads(raw) else { return (None, vec![]) };
    if !worth_trying(&payload, settings.min_tokens) {
        return (None, vec![seen_unchanged(&payload, "passthrough(short)")]);
    }
    let mut ctx = Ctx { store, settings, notes: Vec::new() };
    let Ok(Some(new)) = rewrite(&payload, &mut ctx) else {
        if ctx.notes.is_empty() {
            ctx.notes.push(seen_unchanged(&payload, "passthrough(not shortened)"));
        }
        return (None, ctx.notes);
    };
    let mut hso: IndexMap<String, Val> = IndexMap::new();
    hso.insert("hookEventName".into(), s("PostToolUse"));
    hso.insert("updatedToolOutput".into(), new);
    if ctx.notes.iter().any(Note::shortened) {
        hso.insert("additionalContext".into(), s(&context_note(&ctx.notes, more_cmd)));
    }
    let mut top: IndexMap<String, Val> = IndexMap::new();
    top.insert("hookSpecificOutput".into(), Val::Dict(hso));
    (Some(json::dumps(&Val::Dict(top), false)), ctx.notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_reads_are_told_apart_from_fetched_pages() {
        for (tool, cmd) in [("Read", None), ("view", None), ("read_file", None), ("Bash", Some("cat templates/index.html")),
                            ("Bash", Some("sed -n '1,80p' src/page.html")), ("PowerShell", Some(r"Get-Content .\site\a.html")),
                            ("Bash", Some("git show HEAD:docs/index.html")), ("Bash", Some("head -50 /usr/bin/../x.htm"))] {
            assert!(reads_local_file(tool, cmd), "{tool} {cmd:?}");
        }
        for (tool, cmd) in [("WebFetch", None), ("Bash", Some("curl -s https://example.com")), ("Bash", Some("wget -qO- x")),
                            ("PowerShell", Some("Invoke-WebRequest https://x | Select -Expand Content")),
                            ("Bash", Some("cat <(curl https://x)")), ("mcp__fetch__fetch", None), ("Bash", Some("npm test"))] {
            assert!(!reads_local_file(tool, cmd), "{tool} {cmd:?}");
        }
    }

    #[test]
    fn a_printed_local_file_that_is_not_data_passes_whole_and_piped_output_is_not_a_file() {
        for cmd in ["cd app && sed -n 1,200p deploy/values.yaml", "cat README.md; echo; cat CHANGES.md", "cd x; ls docs; head -n 400 docs/guide.md"] {
            assert!(reads_local_file("Bash", Some(cmd)) && !names_data_file(cmd), "{cmd}");
        }
        for cmd in ["cd web && pnpm test 2>&1 | tail -40", "npx vitest run | grep -E 'FAIL|Error' | head -50", "ls -la | head -20"] {
            assert!(!reads_local_file("Bash", Some(cmd)), "{cmd}: a pipeline stage reads its input, not a file");
        }
        for cmd in ["tail -n 2000 server.log", "cat data/export.csv", "tail -500 /var/log/syslog"] {
            assert!(reads_local_file("Bash", Some(cmd)) && names_data_file(cmd), "{cmd}");
        }
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let settings = crate::pipeline::Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        let yaml: String = (0..400).map(|i| format!("  - name: worker-{i}\n    image: registry.local/app:{}\n    replicas: {}\n", i % 7, i % 3)).collect();
        assert_eq!(trim_from(&yaml, "Bash", Some("sed -n 1,1200p deploy/values.yaml"), &mut ctx).unwrap(), None);
    }

    #[test]
    fn compound_reads_count_as_local_and_recovery_is_never_shortened() {
        for cmd in [r#"cd "/c/x/repo" && sed -n 276,300p src/page.html; grep -n "x" src/page.html | head -30"#,
                    "cd site; cat index.html | head -80", "LANG=C grep -rn div templates/", "(cd web && rg -n nav)"] {
            assert!(reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
        for cmd in ["cd x && curl -s https://example.com", "python fetch.py", "ls -la", "cd x && npm test"] {
            assert!(!reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
        for cmd in ["pithio more 0123456789abcdef", "cd /c/x && pithio more 0123456789abcdef --grep err",
                    r#""C:\Users\a b\.cargo\bin\pithio.exe" more 0123456789abcdef"#, "& 'C:/bin/pithio.exe' more abc | head"] {
            assert!(is_recovery(Some(cmd)), "{cmd}");
        }
        for cmd in ["pithio stats", "echo pithiomore", "cat more.txt", "git commit -m 'pithio: more tests'"] {
            assert!(!is_recovery(Some(cmd)), "{cmd}");
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: vec![] };
        let rows: Vec<String> = (0..600).map(|i| format!("{{\"id\": {i}, \"name\": \"item {i}\", \"status\": \"ok\"}}")).collect();
        let big = format!("[{}]", rows.join(",\n"));
        assert!(trim_from(&big, "Bash", Some("pithio more 0123456789abcdef"), &mut ctx).unwrap().is_none());
        assert!(trim_from(&big, "Bash", Some("cat items.json"), &mut ctx).unwrap().is_some(), "an ordinary large read is still shortened");
    }

    #[test]
    fn html_source_files_pass_through_and_pages_are_extracted() {
        let page = format!("<html><head><title>Docs</title></head><body><nav>menu</nav><main><h1>Guide</h1>{}</main>\
                            <footer>footer</footer></body></html>", "<p>Some paragraph of documentation text here.</p>".repeat(80));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        assert!(trim_from(&page, "Bash", Some("cat site/index.html"), &mut ctx).unwrap().is_none(), "a file read stays as is");
        let fetched = trim_from(&page, "Bash", Some("curl -s https://example.com/docs"), &mut ctx).unwrap();
        assert!(fetched.is_some_and(|t| t.contains("Guide") && !t.contains("<footer>")), "a fetched page is extracted");
    }
}
