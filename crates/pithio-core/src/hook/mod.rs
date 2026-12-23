//! Claude Code `PostToolUse` hook (behaviour checked end to end in Claude Code):
//! rebuild each tool's native output shape and swap only the text field; read the whole file / the
//! persisted full output when Claude Code had cut it (never summarise a partial view); keep replacements under Claude
//! Code's own size limits; instructions go in the hook's `additionalContext`, the data keeps neutral markers.

pub mod rerun;
pub mod seen;

use crate::error::Error;
use crate::formats::json::{self, Val};
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::pipeline::{process, Settings};
use crate::store::Store;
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
    /// The contract level the view states (1 = nothing left out), 0 when it states none.
    pub level: usize,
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
    if ["http://", "https://", "curl", "wget", "invoke-webrequest", "iwr ", "lynx", "w3m"].iter().any(|w| c.contains(w))
    {
        return false;
    }
    c.split(['\n', ';', '&']).map(str::trim).filter(|p| !p.is_empty()).any(|cmd| {
        let part = cmd.split('|').next().unwrap_or("").trim();
        let mut words =
            part.trim_start_matches('(').split_whitespace().skip_while(|w| w.contains('=') && !w.starts_with('-'));
        let first = words.next().unwrap_or("");
        let first = first.trim_matches(['"', '\'']);
        let first = first.rsplit(['/', '\\']).next().unwrap_or(first).trim_end_matches(".exe");
        let searches = matches!(first, "grep" | "rg" | "ag");
        if searches && words.clone().any(lists_names) {
            return !cmd.split('|').skip(1).all(keeps_names);
        }
        let has_file =
            words.any(|w| !w.starts_with('-') && !w.starts_with('<') && !w.chars().all(|ch| ch.is_ascii_digit()));
        (has_file
            && matches!(
                first,
                "cat"
                    | "type"
                    | "head"
                    | "tail"
                    | "less"
                    | "more"
                    | "nl"
                    | "bat"
                    | "sed"
                    | "awk"
                    | "get-content"
                    | "gc"
                    | "grep"
                    | "rg"
                    | "ag"
                    | "findstr"
                    | "select-string"
                    | "sls"
            ))
            || (first == "git" && part.contains(" show ") && part.contains(':'))
    })
}

fn lists_names(flag: &str) -> bool {
    matches!(flag, "--files" | "--files-with-matches" | "--files-without-match" | "--files-without-matches")
        || flag.strip_prefix('-').is_some_and(|f| {
            !f.starts_with('-') && f.contains('l') && f.chars().all(|c| "rRnilEFwHshIzaPuS".contains(c))
        })
}

fn keeps_names(part: &str) -> bool {
    let first = part.split_whitespace().next().unwrap_or("");
    let plain = ["head", "tail", "sort", "uniq", "wc", "grep", "rg", "select-object", "sort-object", "measure-object"];
    plain.contains(&first)
}

/// Whether a command that prints a local file prints data (`.json`, `.csv`, `.log`, ... or a file under a `log`
/// folder): data is shortened as usual; any other local file (source, Markdown, YAML, config) the agent may edit, and
/// it passes whole.
pub fn names_data_file(command: &str) -> bool {
    let c = command.to_ascii_lowercase();
    DATA_EXT.iter().any(|e| c.contains(e)) || c.contains("/log") || c.contains("\\log") || c.contains(".log")
}

/// Whether a shell command runs pithio's own recovery (`pithio more`, `q`, `grep` or `recall`, under any path):
/// its output is the part of the original the agent asked for, already sized, and is never shortened again.
pub fn is_recovery(command: Option<&str>) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r =
        R.get_or_init(|| Regex::new(r#"(?i)(^|[\s;&|("'/\\])pithio(\.exe)?["']?\s+(more|q|grep|recall)\b"#).unwrap());
    command.is_some_and(|c| r.is_match(c))
}

/// Ok(None) = leave unchanged; Err = the engine failed (the hook then prints nothing).
pub fn trim(text: &str, tool: &str, ctx: &mut Ctx) -> Result<Option<String>, Error> {
    trim_from(text, tool, None, ctx)
}

/// `trim`, knowing the shell command that produced the text (so a file read is told apart from a fetched page). On an
/// engine failure the notes say so (`Error::label`) in place of anything recorded for this text.
pub fn trim_from(text: &str, tool: &str, command: Option<&str>, ctx: &mut Ctx) -> Result<Option<String>, Error> {
    let mark = ctx.notes.len();
    let result = trim_text(text, tool, command, ctx);
    if let Err(e) = &result {
        ctx.notes.truncate(mark);
        ctx.notes.push(Note::unchanged(tool, ntok(text), &e.label()));
    }
    result
}

fn trim_text(text: &str, tool: &str, command: Option<&str>, ctx: &mut Ctx) -> Result<Option<String>, Error> {
    if text::strip(text).is_empty() {
        return Ok(None);
    }
    if is_recovery(command) {
        ctx.notes.push(Note::unchanged(tool, ntok(text), "passthrough(recovery)"));
        return Ok(None);
    }
    if text.lines().any(|l| l.starts_with("[pithio:")) {
        ctx.notes.push(Note::unchanged(tool, ntok(text), "passthrough(already shortened)"));
        return Ok(None);
    }
    if command.is_some_and(|c| reads_local_file(tool, Some(c)) && !names_data_file(c)) {
        ctx.notes.push(Note::unchanged(tool, ntok(text), "passthrough(local file)"));
        return Ok(None);
    }
    let local = Settings { source_file: reads_local_file(tool, command), ..ctx.settings.clone() };
    let settings = &local;
    let draft = ctx.store.draft();
    let mut r = process(text, &draft, settings, None)?;
    let huge = char_budget(tool).is_some_and(|b| text.len() > 40 * b && text::len(&r.text) > b);
    r = if huge {
        let (mi, pc, mr) = TIGHTER[TIGHTER.len() - 1];
        let budget = char_budget(tool).unwrap_or(usize::MAX);
        let s = Settings {
            max_items: settings.max_items.min(mi),
            preview_chars: settings.preview_chars.min(pc),
            max_rows: settings.max_rows.min(mr),
            full_view_tokens: settings.full_view_tokens.min(budget / 5),
            ..settings.clone()
        };
        process(text, &draft, &s, None)?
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
            let next = process(text, &draft, &s, None)?;
            let same = next.text == r.text;
            r = next;
            if same {
                break;
            }
        }
    }
    if let Some(budget) = char_budget(tool) {
        let (mi, pc, mr) = TIGHTER[TIGHTER.len() - 1];
        let mut view = settings.full_view_tokens.min(budget / 5);
        for _ in 0..3 {
            let n = text::len(&r.text);
            if n <= budget || !r.method.contains("prose-") {
                break;
            }
            view = (view * budget * 9 / (10 * n)).max(500);
            let s = Settings {
                max_items: settings.max_items.min(mi),
                preview_chars: settings.preview_chars.min(pc),
                max_rows: settings.max_rows.min(mr),
                full_view_tokens: view,
                ..settings.clone()
            };
            r = process(text, &draft, &s, None)?;
        }
    }
    if !settings.reader_can_recover && r.text != text && r.text.contains("NOTE level 3") {
        ctx.notes.push(Note::unchanged(tool, r.tokens_in, "passthrough(subagent without a shell)"));
        return Ok(None);
    }
    let over = char_budget(tool).is_some_and(|b| text::len(&r.text) > b);
    if r.text == text || over {
        ctx.notes.push(Note::unchanged(
            tool,
            r.tokens_in,
            if over { "passthrough(over the agent's limit)" } else { &r.method },
        ));
        return Ok(None);
    }
    let handle = more_re().captures(&r.text).map(|c| c[1].to_string());
    let out =
        more_re().replace_all(&r.text, |c: &regex::Captures| format!("kept locally as handle {}", &c[1])).into_owned();
    let t_out = ntok(&out);
    let records = handle.is_some() && (crate::detect::detect(text) == "records" || r.text.contains(" in total in '"));
    let query = if handle.is_some() { crate::query::frame::hint(text) } else { None };
    let note = Note {
        tool: tool.into(),
        tokens_in: r.tokens_in,
        tokens_out: t_out,
        method: r.method,
        handle,
        level: crate::audit::contract::stated_level(&out),
        whole_file: false,
        records,
        query,
    };
    let note_cost = ntok(&context_note(std::slice::from_ref(&note), "pithio more"));
    if t_out + note_cost >= ntok(text) {
        ctx.notes.push(Note::unchanged(tool, r.tokens_in, "passthrough(no gain)"));
        return Ok(None);
    }
    draft.keep_named(&out).map_err(Error::Store)?;
    if let Some(h) = &note.handle {
        ctx.store.put_shown(h, &out);
    }
    ctx.notes.push(note);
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
        Note {
            tool: tool.into(),
            tokens_in: tokens,
            tokens_out: tokens,
            method: why.into(),
            handle: None,
            level: 0,
            whole_file: false,
            records: false,
            query: None,
        }
    }

    pub fn shortened(&self) -> bool {
        self.tokens_out < self.tokens_in
    }
}

/// The hook's own message to the model (shown by Claude Code as coming from a hook, not from the tool output). It says
/// that parts are left out only when the view's own level says so.
pub fn context_note(notes: &[Note], more_cmd: &str) -> String {
    notes.iter().filter(|n| n.shortened()).map(|n| one_note(n, more_cmd)).collect::<Vec<_>>().join(" ")
}

const QUERY_FROM_ROWS: usize = 20;
const RERUN: &str = "rerun(identical)";

fn one_note(n: &Note, more_cmd: &str) -> String {
    let (tool, a, b) = (&n.tool, thousands(n.tokens_in), thousands(n.tokens_out));
    let mut out = format!(
        "pithio (a token-saving hook the user installed) shortened this {tool} result from {a} to {b} tokens; lines starting with '[pithio:' are its notes, not data."
    );
    if n.whole_file {
        out.push_str(" Claude Code had shown only part of this file; pithio read the whole file, so its counts and summary cover all of it (any 'PARTIAL view' notice refers to the original file, not to this summary).");
    }
    let Some(h) = &n.handle else {
        if n.level > 1 {
            out.push_str(" Parts may be left out of this view and no copy was kept: if what you need is not shown, get the output again before answering that it is absent or unknown.");
        }
        return out;
    };
    let read = format!("`{more_cmd} {h}`");
    if n.method == seen::METHOD {
        out.push_str(&format!(" The lines left out are the same as in a page you already fetched; each note says which lines of which result. If you cannot find them there, {read} reads the full page."));
        return out;
    }
    if n.method == RERUN {
        out.push_str(&format!(" {read} reads the full text."));
        return out;
    }
    let document = n.method.contains("prose-") && n.level != 2;
    if n.level == 1 {
        out.push_str(&format!(" Nothing is left out; {read} reads the original text."));
    } else if n.records {
        out.push_str(&format!(" The full original is stored on this machine: {read} reads it (add --start N to page, --grep TEXT for matching lines, --item N for item N of the list the view counts (1 = first), --record FIELD VALUE for one record, --field NAME for one field of it)."));
    } else if document {
        out.push_str(&format!(" The full original is stored on this machine. To get left-out parts, first run `{more_cmd} {h} --about \"WHAT YOU NEED\"`: it returns only the left-out paragraphs that best match (about 1,200 tokens); `--grep TEXT` gives matching lines, and {read} reads it all (add --start N to page)."));
    } else {
        out.push_str(&format!(" The full original is stored on this machine: {read} reads it (add --start N to page, --grep TEXT for matching lines)."));
    }
    if let Some((rows, example)) = n.query.as_ref().filter(|q| q.0 >= QUERY_FROM_ROWS && !document) {
        let q = more_cmd.strip_suffix(" more").map_or_else(|| format!("{more_cmd} q"), |b| format!("{b} q"));
        out.push_str(&format!(" For exact counts, sums, filters or lookups over its {} rows, query it instead of reading: `{q} {h} \"{}\"` (SQL, or `count <condition>`, `find <column> = <value>`, `grep <text>`; with no query it lists the columns).",
                              thousands(*rows), example.replace('"', "\\\"")));
    }
    if n.level != 1 {
        out.push_str(" Parts may be left out of this view: if what you need is not shown, check the original before answering that it is absent or unknown.");
    }
    out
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
pub fn rewrite(payload: &Val, ctx: &mut Ctx) -> Result<Option<Val>, Error> {
    let asked = if ctx.settings.question.is_none() && worth_trying(payload, ctx.settings.prose_min_tokens) {
        question(payload)
    } else {
        None
    };
    let Some(q) = asked else { return rewrite_inner(payload, ctx) };
    let s = Settings { question: Some(q), ..ctx.settings.clone() };
    let mut inner = Ctx { store: ctx.store, settings: &s, notes: std::mem::take(&mut ctx.notes) };
    let r = rewrite_inner(payload, &mut inner);
    ctx.notes = inner.notes;
    r
}

fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

fn user_query(t: &str) -> &str {
    match (t.find("<user_query>"), t.rfind("</user_query>")) {
        (Some(a), Some(b)) if a + 12 <= b => t[a + 12..b].trim(),
        _ => t,
    }
}

fn texts_of(content: Option<&serde_json::Value>, skip_tags: bool) -> Option<String> {
    let keep = |t: &str| !t.trim().is_empty() && !(skip_tags && t.trim_start().starts_with('<'));
    match content? {
        serde_json::Value::String(t) if keep(user_query(t)) => Some(user_query(t).to_string()),
        serde_json::Value::Array(items) => {
            let parts: Vec<&str> = items
                .iter()
                .filter(|b| {
                    matches!(b.get("type").and_then(|t| t.as_str()), Some("text" | "input_text" | "output_text"))
                })
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .map(user_query)
                .filter(|t| keep(t))
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }
}

fn turn_from_transcript(path: &str) -> (Option<String>, Option<String>) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return (None, None) };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut found = (None, None);
    for window in [512u64 << 10, 2 << 20, 8 << 20, 32 << 20] {
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(len.saturating_sub(window))).is_err() || f.read_to_end(&mut buf).is_err() {
            return (None, None);
        }
        found = last_turn(&buf);
        if found.1.is_some() || window >= len {
            break;
        }
    }
    found
}

fn last_turn(buf: &[u8]) -> (Option<String>, Option<String>) {
    let text = String::from_utf8_lossy(buf);
    let mut agent = None;
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let (kind, content) = match v.get("type").and_then(|t| t.as_str()) {
            Some("response_item") if v.pointer("/payload/type").and_then(|t| t.as_str()) == Some("message") => {
                (v.pointer("/payload/role").and_then(|r| r.as_str()), v.pointer("/payload/content"))
            }
            kind => (kind.or_else(|| v.get("role").and_then(|r| r.as_str())), v.pointer("/message/content")),
        };
        match kind {
            Some("assistant") if agent.is_none() => agent = texts_of(content, false),
            Some("user") => {
                if let Some(u) = texts_of(content, true) {
                    return (agent, Some(u));
                }
            }
            _ => {}
        }
    }
    (agent, None)
}

fn question(payload: &Val) -> Option<String> {
    let p = payload.as_dict()?;
    let args: Vec<String> = p
        .get("tool_input")
        .and_then(Val::as_dict)
        .map(|a| a.values().filter_map(Val::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    question_for(p.get("transcript_path").and_then(Val::as_str), &args.join(" "))
}

/// The question a tool output is shortened for: the agent's last words, the tool call's arguments and the user's last
/// request, read from the agent's session file (Claude Code's or Codex's format).
pub fn question_for(transcript: Option<&str>, args: &str) -> Option<String> {
    let (agent, user) = transcript.map(turn_from_transcript).unwrap_or((None, None));
    let parts: Vec<String> = [agent.map(|a| clip(&a, 800)), Some(clip(args, 1000)), user.map(|u| clip(&u, 1000))]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn rewrite_inner(payload: &Val, ctx: &mut Ctx) -> Result<Option<Val>, Error> {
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
    match tool.as_str() {
        "Bash" | "PowerShell" => shell_output(p, args, resp, &tool, ctx),
        "Read" => file_read(args, resp, &tool, ctx),
        "Grep" => {
            let r = opt!(resp.as_dict());
            if !r.get("mode").is_some_and(|m| crate::formats::value::is_str(m, "content")) {
                return Ok(None);
            }
            let c = opt!(r.get("content").and_then(Val::as_str)).to_string();
            let out = opt!(trim(&c, &tool, ctx)?);
            Ok(Some(dict_with(r, "content", s(&out))))
        }
        "WebFetch" => {
            let r = opt!(resp.as_dict());
            let c = opt!(r.get("result").and_then(Val::as_str)).to_string();
            let out = opt!(web_page(p, args, &c, &tool, ctx)?);
            Ok(Some(dict_with(r, "result", s(&out))))
        }
        t if t.starts_with("mcp__pithio__") => Ok(None),
        t if t.starts_with("mcp__") => mcp_blocks(resp, &tool, ctx),
        _ => Ok(None),
    }
}

fn web_page(
    p: &IndexMap<String, Val>,
    args: &IndexMap<String, Val>,
    text: &str,
    tool: &str,
    ctx: &mut Ctx,
) -> Result<Option<String>, Error> {
    let mark = ctx.notes.len();
    let view = trim(text, tool, ctx)?;
    let Some((out, note)) = without_seen(p, args, text, tool).filter(|_| ctx.store.keeps()) else { return Ok(view) };
    if view.is_some() && ctx.notes.last().is_some_and(|n| n.tokens_out <= note.tokens_out) {
        return Ok(view);
    }
    if let Some(h) = &note.handle {
        if ctx.store.put(text).is_err() {
            return Ok(view);
        }
        ctx.store.put_shown(h, &out);
    }
    ctx.notes.truncate(mark);
    ctx.notes.push(note);
    Ok(Some(out))
}

fn without_seen(
    p: &IndexMap<String, Val>,
    args: &IndexMap<String, Val>,
    text: &str,
    tool: &str,
) -> Option<(String, Note)> {
    let get = |k: &str| p.get(k).and_then(Val::as_str);
    let transcript = seen::transcript_of(get("transcript_path")?, get("agent_id"))?;
    let url = args.get("url").and_then(Val::as_str)?;
    if text.lines().any(|l| l.starts_with("[pithio:")) || crate::pipeline::safety::sensitive(text).is_some() {
        return None;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let body = seen::hide(text, url, &seen::pages(&transcript, now))?;
    let tokens_in = ntok(text);
    let handle = Store::handle(text);
    let out = format!(
        "{body}\n[pithio: level 2, repeats only: this page in full, except lines you already have from other pages; original {tokens_in} tokens: kept locally as handle {handle}]"
    );
    let note = Note {
        tool: tool.into(),
        tokens_in,
        tokens_out: ntok(&out),
        method: seen::METHOD.into(),
        handle: Some(handle),
        level: 2,
        whole_file: false,
        records: false,
        query: None,
    };
    let hook_note = context_note(std::slice::from_ref(&note), "pithio more");
    let smaller = note.tokens_out + ntok(&hook_note) < tokens_in && out.len() + hook_note.len() < text.len();
    smaller.then_some((out, note))
}

fn shell_output(
    p: &IndexMap<String, Val>,
    args: &IndexMap<String, Val>,
    resp: &Val,
    tool: &str,
    ctx: &mut Ctx,
) -> Result<Option<Val>, Error> {
    let r = opt!(resp.as_dict());
    let Some(Val::Str(stdout)) = r.get("stdout") else { return Ok(None) };
    if r.get("isImage").is_some_and(crate::formats::value::truthy) {
        return Ok(None);
    }
    let text = match r.get("persistedOutputPath") {
        Some(pp) if crate::formats::value::truthy(pp) => opt!(pp.as_str().and_then(read_full)),
        _ => stdout.clone(),
    };
    let command = args.get("command").and_then(Val::as_str);
    let session = p.get("session_id").and_then(Val::as_str).unwrap_or("");
    let transcript = p.get("transcript_path").and_then(Val::as_str);
    let rerun = command.and_then(|c| crate::hook::rerun::identical(ctx.store, session, transcript, c, &text));
    if let Some(c) = command {
        crate::hook::rerun::record(ctx.store, session, c, &text);
    }
    let out = match rerun {
        Some((note, handle)) => {
            let shown = more_re()
                .replace_all(&note, |c: &regex::Captures| format!("kept locally as handle {}", &c[1]))
                .into_owned();
            ctx.notes.push(Note {
                tool: tool.to_string(),
                tokens_in: ntok(&text),
                tokens_out: ntok(&shown),
                method: RERUN.into(),
                handle: Some(handle),
                level: 0,
                whole_file: false,
                records: false,
                query: None,
            });
            shown
        }
        None => opt!(trim_from(&text, tool, command, ctx)?),
    };
    let mut n: IndexMap<String, Val> = r
        .iter()
        .filter(|(k, _)| k.as_str() != "persistedOutputPath" && k.as_str() != "persistedOutputSize")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    n.insert("stdout".into(), s(&out));
    Ok(Some(Val::Dict(n)))
}

fn file_read(args: &IndexMap<String, Val>, resp: &Val, tool: &str, ctx: &mut Ctx) -> Result<Option<Val>, Error> {
    let r = opt!(resp.as_dict());
    if !r.get("type").is_some_and(|t| crate::formats::value::is_str(t, "text")) {
        return Ok(None);
    }
    let f = opt!(r.get("file").and_then(Val::as_dict));
    let fp = f.get("filePath").map(crate::formats::value::to_text).unwrap_or_default();
    if args.contains_key("offset") || args.contains_key("limit") || !DATA_EXT.contains(&suffix(&fp).as_str()) {
        return Ok(None);
    }
    let num = |k: &str| match f.get(k) {
        Some(Val::Int(x)) => x.parse::<i64>().ok(),
        _ => None,
    };
    let partial = f.get("truncatedByTokenCap").is_some_and(crate::formats::value::truthy)
        || matches!((num("numLines"), num("totalLines")), (Some(a), Some(b)) if a < b);
    let content = if partial { opt!(read_full(&fp)) } else { opt!(f.get("content").and_then(Val::as_str)).to_string() };
    if content.chars().count() < READ_MIN_TOKENS || ntok(&content) < READ_MIN_TOKENS {
        return Ok(None);
    }
    let out = opt!(trim(&content, tool, ctx)?);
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
    Ok(Some(dict_with(r, "file", Val::Dict(nf))))
}

fn mcp_blocks(resp: &Val, tool: &str, ctx: &mut Ctx) -> Result<Option<Val>, Error> {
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
            if bd.get("type").is_some_and(|t| crate::formats::value::is_str(t, "text")) {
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
                if let Some(Val::Str(x)) = r.get(k) {
                    texts.push(x);
                }
            }
            if let Some(Val::Dict(f)) = r.get("file") {
                if let Some(Val::Str(x)) = f.get("content") {
                    texts.push(x);
                }
            }
            r.get("content")
        }
        other => Some(other),
    };
    if let Val::Str(x) = resp {
        texts.push(x);
    }
    if let Some(Val::List(bl)) = blocks {
        for b in bl {
            if let Some(Val::Str(x)) = b.as_dict().and_then(|d| d.get("text")) {
                texts.push(x);
            }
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
    let new = match rewrite(&payload, &mut ctx) {
        Ok(Some(new)) => new,
        outcome => {
            for n in ctx.notes.iter_mut().filter(|n| n.shortened()) {
                *n = Note::unchanged(&n.tool, n.tokens_in, "passthrough(another part failed)");
            }
            if ctx.notes.is_empty() {
                let why = match &outcome {
                    Err(e) => e.label(),
                    _ => "passthrough(not shortened)".to_string(),
                };
                ctx.notes.push(seen_unchanged(&payload, &why));
            }
            return (None, ctx.notes);
        }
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
    fn a_subagent_gets_a_page_without_the_menu_it_already_has() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(&dir.path().join("home")).unwrap();
        let menu: String = (0..150).map(|i| format!("  * [Guide {i}](https://docs.example.com/guide/{i})\n")).collect();
        let (a, b) = ("https://docs.example.com/a", "https://docs.example.com/b");
        let page = |name: &str| {
            format!(
                "Fetched.\n<fetched-web-content>\n{menu}\n# {name}\nError E{name}: see here.\n</fetched-web-content>"
            )
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let at = rerun::utc_iso(now - 5);
        let rows = [
            serde_json::json!({"type": "assistant", "timestamp": at, "message": {"usage": {"input_tokens": 900}, "content": [
                {"type": "tool_use", "id": "t1", "name": "WebFetch", "input": {"url": a}}]}}),
            serde_json::json!({"type": "user", "timestamp": at, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": page("A")}]}}),
        ];
        let sub = dir.path().join("s1").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-a1.jsonl"), format!("{}\n{}\n", rows[0], rows[1])).unwrap();
        let event = |agent: Option<&str>| {
            let mut e = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "WebFetch",
                "transcript_path": dir.path().join("s1.jsonl"), "tool_input": {"url": b, "prompt": "What is B?"},
                "tool_response": {"result": page("B"), "code": 200}});
            if let Some(id) = agent {
                e["agent_id"] = id.into();
            }
            e.to_string()
        };
        for reader_can_recover in [true, false] {
            let settings = Settings { reader_can_recover, prose: true, ..Settings::default() };
            let (reply, notes) = run(&event(Some("a1")), &store, &settings, "pithio more");
            assert_eq!((notes.len(), notes[0].method.as_str()), (1, seen::METHOD));
            let reply: serde_json::Value = serde_json::from_str(&reply.unwrap()).unwrap();
            let view = reply["hookSpecificOutput"]["updatedToolOutput"]["result"].as_str().unwrap();
            assert!(view.contains("\n# B\nError EB: see here.\n</fetched-web-content>\n[pithio: level 2, "), "{view}");
            assert!(view.contains(&format!("of your result for {a}]")) && !view.contains("Guide 7]"), "{view}");
            let report =
                crate::audit::audit(&store, notes[0].handle.as_ref().unwrap(), seen::METHOD, &settings).unwrap();
            assert!(report.passed(), "{report:?}");
            let (_, main) = run(&event(None), &store, &settings, "pithio more");
            assert!(main.iter().all(|n| n.method != seen::METHOD), "{main:?}");
        }
    }

    #[test]
    fn the_question_is_read_from_a_cursor_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            serde_json::json!({"role": "user", "message": {"content": [{"type": "text",
                "text": "<timestamp>Sunday</timestamp>
<user_query>
why does login fail on Safari
</user_query>"}]}}),
            serde_json::json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Checking the auth logs."},
                {"type": "tool_use", "name": "Shell", "input": {"command": "rg auth"}}]}}),
        ];
        std::fs::write(
            &path,
            lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(
                "
",
            ),
        )
        .unwrap();
        let q = question_for(path.to_str(), "rg auth").unwrap();
        assert!(q.contains("why does login fail on Safari") && q.contains("Checking the auth logs."), "{q}");
        assert!(!q.contains("user_query") && !q.contains("timestamp"));
    }

    #[test]
    fn the_question_is_read_from_a_codex_session_far_back_in_a_long_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let user = |text: &str| {
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user",
            "content": [{"type": "input_text", "text": text}]}})
            .to_string()
        };
        let mut lines = vec![
            user("<environment_context>\n  <cwd>/work</cwd>\n</environment_context>"),
            user("find why the checkout test fails"),
            user("<turn_aborted> interrupted </turn_aborted>"),
        ];
        let filler = serde_json::json!({"type": "response_item", "payload": {"type": "function_call_output",
            "call_id": "c", "output": "x".repeat(100_000)}})
        .to_string();
        lines.extend(std::iter::repeat_n(filler, 12));
        lines.push(
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "Running the test suite now."}]}})
            .to_string(),
        );
        std::fs::write(&path, lines.join("\n")).unwrap();
        let q = question_for(path.to_str(), "npm test").unwrap();
        assert!(q.contains("find why the checkout test fails"), "{q}");
        assert!(q.contains("Running the test suite now.") && q.contains("npm test"));
        assert!(!q.contains("environment_context") && !q.contains("turn_aborted"));
    }

    fn fetched(doc: &str, transcript: Option<&Path>) -> String {
        let mut p = IndexMap::new();
        p.insert("hook_event_name".to_string(), s("PostToolUse"));
        p.insert("tool_name".to_string(), s("WebFetch"));
        let mut a = IndexMap::new();
        a.insert("url".to_string(), s("https://docs.example.com/guide"));
        p.insert("tool_input".to_string(), Val::Dict(a));
        let mut r = IndexMap::new();
        r.insert("result".to_string(), s(doc));
        p.insert("tool_response".to_string(), Val::Dict(r));
        if let Some(t) = transcript {
            p.insert("transcript_path".to_string(), s(&t.to_string_lossy()));
        }
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let settings = crate::pipeline::Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        let out = rewrite(&Val::Dict(p), &mut ctx).unwrap().unwrap();
        out.as_dict().unwrap().get("result").and_then(Val::as_str).unwrap().to_string()
    }

    #[test]
    fn a_long_fetched_document_keeps_what_the_agent_asked_about() {
        let topics = ["installation", "logging", "caching", "plugins", "testing", "deployment", "metrics", "backups"];
        let mut doc = String::from("# Service guide\n\n");
        for (k, t) in topics.iter().cycle().take(64).enumerate() {
            doc.push_str(&format!("## Part {k}: {t}\n\nThis part explains {t} in detail. It covers the usual {t} settings, \
                the defaults chosen for {t}, and common mistakes people make with {t} when they start. Read the notes on {t} \
                before changing anything, and keep a copy of the old {t} configuration. {}\n\n",
                "More background follows in the appendix and in the reference tables. ".repeat(6)));
            if k == 41 {
                doc.push_str(
                    "To route requests through a corporate proxy, set HTTPS_PROXY to the proxy address before \
                    starting the service; the client reads it once at start-up.\n\n",
                );
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("session.jsonl");
        std::fs::write(&t, concat!(
            r#"{"type":"user","message":{"role":"user","content":"Our service cannot reach the internet from the office network"}}"#, "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Let me check the guide for how to configure a proxy."}]}}"#, "\n",
        )).unwrap();
        let with = fetched(&doc, Some(&t));
        assert!(with.contains("HTTPS_PROXY to the proxy address"), "{}", &with[..with.len().min(600)]);
        assert!(with.contains("most relevant to the focus"), "{}", &with[..300]);
        let without = fetched(&doc, None);
        assert!(
            without.starts_with("[pithio: NOTE level 3, focused")
                || without.starts_with("[pithio: NOTE level 3, outline")
        );
        assert_eq!(with, fetched(&doc, Some(&t)), "same input, same bytes");
    }

    #[test]
    fn a_fetched_document_far_over_the_agents_limit_is_shortened_to_fit() {
        let mut doc = String::from("# Field notes\n\n");
        let words = [
            "river", "morning", "survey", "heron", "willow", "gravel", "lantern", "harbour", "meadow", "copper",
            "orchard", "thunder", "quiet", "northern", "season", "ledger", "window", "valley", "signal", "garden",
        ];
        let mut seed = 7u64;
        for k in 0..1400 {
            if k % 40 == 0 {
                doc.push_str(&format!("## Day {}\n\n", k / 40));
            }
            let n = 18 + (k % 23);
            let mut para = String::new();
            for j in 0..n {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                para.push_str(words[(seed >> 33) as usize % words.len()]);
                para.push_str(if j % 9 == 8 { ".\n" } else { " " });
            }
            doc.push_str(&format!("The team wrote that {para}near the {} camp.\n\n", words[k % words.len()]));
        }
        doc.push_str("The proxy for the field laptops is set with HTTPS_PROXY before the sync starts.\n\n");
        assert!(doc.len() > 250_000);
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let settings = crate::pipeline::Settings {
            question: Some("how is the proxy set for the laptops".into()),
            ..crate::pipeline::Settings::default()
        };
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        let out =
            trim_from(&doc, "Bash", Some("curl -s https://example.com/notes"), &mut ctx).unwrap().expect("shortened");
        assert!(out.chars().count() <= 25_000, "{}", out.chars().count());
        assert!(out.contains("HTTPS_PROXY"), "{}", &out[..300]);
    }

    #[test]
    fn the_hint_says_parts_are_left_out_only_when_the_view_leaves_parts_out() {
        let paths: String = (0..120).map(|i| format!("src/features/orders/components/part_{i}.tsx\n")).collect();
        let log: String =
            (0..900).map(|i| format!("step {i}: {} finished\n", ["copy", "link", "scan"][i % 3])).collect();
        for (text, complete) in [(paths, true), (log, false)] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let settings = Settings::default();
            let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
            trim_from(&text, "Bash", Some("make list"), &mut ctx).unwrap().expect("shortened");
            let hint = context_note(&ctx.notes, "pithio more");
            assert_eq!(hint.contains("Nothing is left out"), complete, "{hint}");
            assert_eq!(hint.contains("Parts may be left out"), !complete, "{hint}");
            assert!(hint.contains(&format!("`pithio more {}`", Store::handle(&text))), "{hint}");
        }
    }

    #[test]
    fn a_query_is_offered_only_over_enough_rows_and_never_over_paragraphs() {
        let n = |method: &str, rows: usize| Note {
            tool: "Bash".into(),
            tokens_in: 9000,
            tokens_out: 4000,
            method: method.into(),
            handle: Some("0123456789abcdef".into()),
            level: 3,
            whole_file: false,
            records: false,
            query: Some((rows, "SELECT status, COUNT(*) GROUP BY status".into())),
        };
        let hint = |method: &str, rows: usize| context_note(&[n(method, rows)], "pithio more");
        let unstored = |level: usize| context_note(&[Note { handle: None, level, ..n("m", 0) }], "pithio more");
        assert!(unstored(3).contains("no copy was kept") && !unstored(1).contains("no copy was kept"));
        assert!(hint("table-capped", 400)
            .contains("`pithio q 0123456789abcdef \"SELECT status, COUNT(*) GROUP BY status\"`"));
        assert!(!hint("table-capped", 5).contains("pithio q"));
        assert!(!hint("prose-selected(bm25+static)", 400).contains("pithio q"));
    }

    #[test]
    fn a_shortened_document_points_the_agent_to_about_first() {
        let n = |method: &str| Note {
            tool: "Bash".into(),
            tokens_in: 9000,
            tokens_out: 4000,
            method: method.into(),
            handle: Some("0123456789abcdef".into()),
            level: 3,
            whole_file: false,
            records: false,
            query: None,
        };
        let doc = context_note(&[n("prose-selected(bm25+static)")], "pithio more");
        assert!(doc.contains("pithio more 0123456789abcdef --about \"WHAT YOU NEED\""), "{doc}");
        let log = context_note(&[n("log-lines")], "pithio more");
        assert!(!log.contains("--about"), "{log}");
    }

    #[test]
    fn a_question_does_not_change_json_output() {
        let rows: Vec<String> = (0..400)
            .map(|i| format!(r#"{{"id":{i},"name":"user {i}","proxy":"{}"}}"#, if i == 377 { "yes" } else { "no" }))
            .collect();
        let json = format!("[{}]", rows.join(","));
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("session.jsonl");
        std::fs::write(&t, r#"{"type":"user","message":{"role":"user","content":"which user has the proxy enabled"}}"#)
            .unwrap();
        assert_eq!(fetched(&json, Some(&t)), fetched(&json, None));
    }

    #[test]
    fn file_reads_are_told_apart_from_fetched_pages() {
        for (tool, cmd) in [
            ("Read", None),
            ("view", None),
            ("read_file", None),
            ("Bash", Some("cat templates/index.html")),
            ("Bash", Some("sed -n '1,80p' src/page.html")),
            ("PowerShell", Some(r"Get-Content .\site\a.html")),
            ("Bash", Some("git show HEAD:docs/index.html")),
            ("Bash", Some("head -50 /usr/bin/../x.htm")),
        ] {
            assert!(reads_local_file(tool, cmd), "{tool} {cmd:?}");
        }
        for (tool, cmd) in [
            ("WebFetch", None),
            ("Bash", Some("curl -s https://example.com")),
            ("Bash", Some("wget -qO- x")),
            ("PowerShell", Some("Invoke-WebRequest https://x | Select -Expand Content")),
            ("Bash", Some("cat <(curl https://x)")),
            ("mcp__fetch__fetch", None),
            ("Bash", Some("npm test")),
        ] {
            assert!(!reads_local_file(tool, cmd), "{tool} {cmd:?}");
        }
    }

    #[test]
    fn a_printed_local_file_that_is_not_data_passes_whole_and_piped_output_is_not_a_file() {
        for cmd in [
            "cd app && sed -n 1,200p deploy/values.yaml",
            "cat README.md; echo; cat CHANGES.md",
            "cd x; ls docs; head -n 400 docs/guide.md",
        ] {
            assert!(reads_local_file("Bash", Some(cmd)) && !names_data_file(cmd), "{cmd}");
        }
        for cmd in [
            "cd web && pnpm test 2>&1 | tail -40",
            "npx vitest run | grep -E 'FAIL|Error' | head -50",
            "ls -la | head -20",
        ] {
            assert!(!reads_local_file("Bash", Some(cmd)), "{cmd}: a pipeline stage reads its input, not a file");
        }
        for cmd in ["tail -n 2000 server.log", "cat data/export.csv", "tail -500 /var/log/syslog"] {
            assert!(reads_local_file("Bash", Some(cmd)) && names_data_file(cmd), "{cmd}");
        }
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let settings = crate::pipeline::Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        let yaml: String = (0..400)
            .map(|i| {
                format!("  - name: worker-{i}\n    image: registry.local/app:{}\n    replicas: {}\n", i % 7, i % 3)
            })
            .collect();
        assert_eq!(trim_from(&yaml, "Bash", Some("sed -n 1,1200p deploy/values.yaml"), &mut ctx).unwrap(), None);
    }

    #[test]
    fn a_search_that_prints_only_file_names_is_not_a_file_read() {
        for cmd in [
            "rg --files -g '!uv.lock' | sort",
            "cd app; grep -rl TODO src | head -40",
            "rg -il timeout crates | rg -v tests | wc -l",
            "grep -rnl --include=*.py main .",
        ] {
            assert!(!reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
        for cmd in [
            "grep -rl TODO src | xargs cat",
            "rg --files src | xargs sed -n 1,20p",
            "rg -l 'a|b' src",
            "rg --files | ForEach-Object { Get-Content $_ }",
            "rg --files; cat README.md",
            "grep -rn --color=always url src",
            "grep -i level src/log.rs",
        ] {
            assert!(reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
    }

    #[test]
    fn compound_reads_count_as_local_and_recovery_is_never_shortened() {
        for cmd in [
            r#"cd "/c/x/repo" && sed -n 276,300p src/page.html; grep -n "x" src/page.html | head -30"#,
            "cd site; cat index.html | head -80",
            "LANG=C grep -rn div templates/",
            "(cd web && rg -n nav)",
        ] {
            assert!(reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
        for cmd in ["cd x && curl -s https://example.com", "python fetch.py", "ls -la", "cd x && npm test"] {
            assert!(!reads_local_file("Bash", Some(cmd)), "{cmd}");
        }
        for cmd in [
            "pithio more 0123456789abcdef",
            "cd /c/x && pithio more 0123456789abcdef --grep err",
            r#""C:\Users\a b\.cargo\bin\pithio.exe" more 0123456789abcdef"#,
            "& 'C:/bin/pithio.exe' more abc | head",
            r#"pithio q 0123456789abcdef "count status = 500""#,
            "pithio grep 0123456789abcdef timeout",
            r#"cd x && "C:\bin\pithio.exe" q 0123456789abcdef"#,
        ] {
            assert!(is_recovery(Some(cmd)), "{cmd}");
        }
        for cmd in [
            "pithio stats",
            "echo pithiomore",
            "cat more.txt",
            "git commit -m 'pithio: more tests'",
            "grep pithio src",
            "rg -n pithio crates",
            "pithio quiet",
            "pithio grepx",
        ] {
            assert!(!is_recovery(Some(cmd)), "{cmd}");
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: vec![] };
        let rows: Vec<String> =
            (0..600).map(|i| format!("{{\"id\": {i}, \"name\": \"item {i}\", \"status\": \"ok\"}}")).collect();
        let big = format!("[{}]", rows.join(",\n"));
        assert!(trim_from(&big, "Bash", Some("pithio more 0123456789abcdef"), &mut ctx).unwrap().is_none());
        assert!(trim_from(&big, "Bash", Some("pithio q 0123456789abcdef \"grep item\""), &mut ctx).unwrap().is_none());
        assert!(
            trim_from(&big, "Bash", Some("cat items.json"), &mut ctx).unwrap().is_some(),
            "an ordinary large read is still shortened"
        );
    }

    #[test]
    fn a_saving_smaller_than_the_note_leaves_the_output_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: vec![] };
        let text = small_gain_log();
        let engine = process(&text, &store, &settings, None).unwrap();
        assert!(engine.tokens_out < engine.tokens_in, "the engine alone shortens it a little: {}", engine.method);
        assert_eq!(trim_from(&text, "Bash", Some("make all"), &mut ctx).unwrap(), None);
        assert_eq!(ctx.notes.last().unwrap().method, "passthrough(no gain)");
    }

    #[test]
    fn an_output_pithio_already_shortened_is_not_shortened_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: vec![] };
        let log: Vec<String> = (0..2000)
            .map(|i| {
                format!("2026-12-04T10:00:{:02} INFO worker-{} request id={} status=200", i % 60, i % 12, 10000 + i)
            })
            .collect();
        let once = trim_from(&log.join("\n"), "Bash", Some("kubectl logs api"), &mut ctx)
            .unwrap()
            .expect("shortened the first time");
        assert_eq!(trim_from(&once, "Bash", Some("kubectl logs api"), &mut ctx).unwrap(), None);
        assert_eq!(ctx.notes.last().unwrap().method, "passthrough(already shortened)");
    }

    #[test]
    fn an_engine_failure_passes_the_output_whole_and_the_meter_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        std::fs::remove_dir_all(dir.path().join("originals")).unwrap();
        let log: Vec<String> = (0..2000)
            .map(|i| format!("2026-12-04T10:00:{:02} INFO worker-{} id={}", i % 60, i % 12, 10000 + i))
            .collect();
        let block = |t: &str| serde_json::json!({"type": "text", "text": t});
        let event = serde_json::json!({"hook_event_name": "PostToolUse", "tool_name": "mcp__logs__tail",
            "tool_response": {"content": [block(&log.join("\n")), block(&log[..1500].join("\n"))]}})
        .to_string();
        let (reply, notes) = run(&event, &store, &Settings::default(), "pithio more");
        assert!(reply.is_none());
        assert!(!notes.is_empty() && notes.iter().all(|n| !n.shortened()), "{notes:?}");
        assert_eq!(notes[0].method, "error(store: NotFound)");
        let label = Error::Input("Expecting value at 1234: \"secret text\"".into()).label();
        assert_eq!(label, "error(input: Expecting value at ####:)");
    }

    #[test]
    fn a_secret_in_a_shell_output_reaches_no_stored_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let secret = "AWS_SECRET_ACCESS_KEY=q8Tz1Lw9VbN3xYp0Rk7sFj2HcD5mGa4EuW6iO1tZ";
        let log: Vec<String> = (0..2000)
            .map(|i| {
                format!("2026-12-04T10:00:{:02} INFO worker-{} request id={} status=200", i % 60, i % 12, 10000 + i)
            })
            .collect();
        let stdout = format!("{secret}\n{}", log.join("\n"));
        let event = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "Bash",
            "tool_input": {"command": "kubectl logs api"}, "tool_response": {"stdout": stdout, "stderr": ""}})
        .to_string();
        let (reply, notes) = run(&event, &store, &Settings::default(), "pithio more");
        assert!(reply.is_some() && notes.iter().any(Note::shortened));
        let mut files = Vec::new();
        let mut dirs = vec![dir.path().to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path())
                } else {
                    files.push(e.path())
                }
            }
        }
        assert!(!files.is_empty());
        for f in files {
            assert!(!std::fs::read_to_string(&f).unwrap_or_default().contains("q8Tz1Lw9VbN3"), "{}", f.display());
        }
    }

    fn small_gain_log() -> String {
        let services = ["auth", "billing", "search", "upload", "export", "mail", "cron"];
        let actions = ["login", "invoice", "query", "file", "report", "digest", "job", "token", "refund", "index"];
        let mut lines: Vec<String> = (0..70)
            .map(|i| {
                format!("2026-12-04 10:{:02}:{:02} INFO {} handled {}", i / 60, i % 60, services[i % 7], actions[i / 7])
            })
            .collect();
        for _ in 0..6 {
            lines.push("2026-12-04 10:01:10 WARN cache miss for key session".into());
        }
        lines.join("\n") + "\n"
    }

    #[test]
    fn html_source_files_pass_through_and_pages_are_extracted() {
        let page = format!(
            "<html><head><title>Docs</title></head><body><nav>menu</nav><main><h1>Guide</h1>{}</main>\
                            <footer>footer</footer></body></html>",
            "<p>Some paragraph of documentation text here.</p>".repeat(80)
        );
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let settings = Settings::default();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        assert!(
            trim_from(&page, "Bash", Some("cat site/index.html"), &mut ctx).unwrap().is_none(),
            "a file read stays as is"
        );
        let fetched = trim_from(&page, "Bash", Some("curl -s https://example.com/docs"), &mut ctx).unwrap();
        assert!(fetched.is_some_and(|t| t.contains("Guide") && !t.contains("<footer>")), "a fetched page is extracted");
    }
}
