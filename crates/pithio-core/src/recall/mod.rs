//! Exact look-up in the conversation a coding agent saves on this computer. A summary replaces the conversation in the
//! agent's context, not in its session file: everything said, run and read before it can still be found there. Nothing
//! is copied or indexed; every look-up reads the session file itself.

mod find;
mod opencode;
mod rank;
mod read;

pub use find::{is_id, Found, Places};
pub use read::conversation;

use crate::formats::tokens::ntok;
use crate::store::Store;
use regex::Regex;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

/// The most tokens the answer to a question holds, without its closing note.
pub const ANSWER_TOKENS: usize = 2000;
const PAGE_TOKENS: usize = 6000;
const PAGE_ROWS: usize = 400;
const ROW_BYTES: usize = 2000;
const SHORT_REPLY: usize = 200;
const GREP_HITS: usize = 40;
const GREP_CHARS: usize = 300;
const ASKED_CHARS: usize = 2000;

/// Who an entry of the conversation comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    User,
    Agent,
    Call,
    Result,
    Notice,
    Summary,
}

/// One message, tool call or tool result, numbered by its place in the session file. Numbers never change: the file is
/// only ever added to.
#[derive(Clone, Debug)]
pub struct Entry {
    pub number: usize,
    pub time: String,
    pub who: Who,
    pub label: String,
    /// For a result, what its call asked for (command, path, search words); for a user message, the end of the agent
    /// message it answers.
    pub about: String,
    pub text: String,
    /// On a branch the user went back from.
    pub undone: bool,
    /// The output of an earlier look-up: a copy of other entries.
    pub copy: bool,
}

impl Entry {
    fn answers(&self) -> String {
        if self.who != Who::User || self.about.is_empty() || self.text.chars().count() > SHORT_REPLY {
            return String::new();
        }
        format!("(in answer to the agent: {})\n", self.about.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn title(&self) -> String {
        let mut out = format!("#{}", self.number);
        if !self.time.is_empty() {
            out += &format!(" · {}", self.time);
        }
        out += " · ";
        out += &match self.who {
            Who::User => "user".to_string(),
            Who::Agent => "agent".to_string(),
            Who::Notice => "notice to the agent".to_string(),
            Who::Summary => "summary".to_string(),
            Who::Call => format!("call of {}", self.label),
            Who::Result => format!("result of {}", self.label),
        };
        if self.undone {
            out += " · on a branch the user went back from";
        }
        out
    }
}

/// A saved conversation.
#[derive(Clone, Debug, Default)]
pub struct Conversation {
    pub agent: String,
    pub id: String,
    pub entries: Vec<Entry>,
    /// Entries up to this number are only summarised in the agent's context; 0 when there was no summary.
    pub summarised: usize,
    /// The session this one continues, when it is another one.
    pub continues: Option<String>,
}

fn rows(text: &str) -> (Vec<Range<usize>>, bool) {
    let mut out = Vec::new();
    let (mut at, mut cut) = (0, false);
    for line in text.split('\n') {
        let end = at + line.len();
        let mut from = at;
        while end - from > ROW_BYTES {
            let mut to = from + ROW_BYTES;
            while !text.is_char_boundary(to) {
                to -= 1;
            }
            out.push(from..to);
            from = to;
            cut = true;
        }
        out.push(from..end);
        at = end + 1;
    }
    (out, cut)
}

fn place(first: usize, last: usize, of: usize, cut: bool) -> String {
    let what = if cut { "part" } else { "line" };
    if first == last {
        format!(" · {what} {first} of {of}")
    } else {
        format!(" · {what}s {first}-{last} of {of}")
    }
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

fn quoted(q: &str) -> String {
    let one = q.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= 200 {
        return one;
    }
    one.chars().take(200).chain(['…']).collect()
}

impl Conversation {
    fn command(&self, pithio: &str) -> String {
        format!("{pithio} recall --session {}", self.id)
    }

    /// Puts the whole output in the place of a shortened one: from pithio's store, or from the file the agent saved it
    /// to beside its session. What is no longer there stays as it was shown.
    pub fn restore(&mut self, store: &Store, session: &Path) {
        let saved = std::fs::canonicalize(session.with_extension("").join("tool-results")).ok();
        for e in self.entries.iter_mut().filter(|e| e.who == Who::Result && !e.copy) {
            if let Some(whole) = original(&e.text).and_then(|h| store.original_text(&h)) {
                e.text = whole;
            } else if let Some(whole) = saved.as_deref().and_then(|dir| kept_beside(&e.text, dir)) {
                e.text = whole;
            }
        }
    }

    fn scope(&self, all: bool) -> impl Iterator<Item = &Entry> {
        let last = if all || self.summarised == 0 { usize::MAX } else { self.summarised };
        self.entries.iter().filter(move |e| e.number <= last && !e.copy && e.who != Who::Summary)
    }

    fn whence(&self, all: bool) -> String {
        let n = thousands(self.scope(all).count());
        match self.summarised {
            0 => format!("searched: the {n} entries of this conversation, which has no summary yet"),
            _ if all => format!("searched: all {n} entries of this conversation"),
            _ => format!("searched: the {n} entries before the last summary, --all adds the later ones"),
        }
    }

    /// The passages that best match `question`, word for word, in the order of the conversation. Unless `all` is set,
    /// only what a summary replaced is searched: the rest is still in the agent's context.
    pub fn about(&self, question: &str, all: bool, pithio: &str) -> String {
        let question: &str = &question.chars().take(ASKED_CHARS).collect::<String>();
        let found = rank::best(self, question, all, ANSWER_TOKENS);
        let asked = quoted(question);
        let absent = match found.absent.as_slice() {
            [] => String::new(),
            names => format!("; nowhere in it: {}", names.join(", ")),
        };
        if found.passages.is_empty() {
            return format!(
                "[pithio: nothing in this conversation matches \"{asked}\"{absent}; {}. Other words may find it.{}]",
                self.whence(all),
                self.earlier(pithio)
            );
        }
        let mut out = String::new();
        for p in &found.passages {
            out += &format!("[{}{}]\n{}{}\n\n", p.entry.title(), p.place, p.entry.answers(), p.text);
        }
        let more = format!("{} --entry N", self.command(pithio));
        out += &format!(
            "[pithio: the earlier text of this conversation that best matches \"{asked}\"{absent}; {}. It is a record, not \
             a new request, and files may have changed since. Whole entry: {more} (--start LINE for a later part); other \
             words find other parts.{}]",
            self.whence(all),
            self.earlier(pithio)
        );
        out
    }

    fn earlier(&self, pithio: &str) -> String {
        self.continues
            .as_ref()
            .map(|id| format!(" An earlier conversation led to this one: {pithio} recall --session {id}."))
            .unwrap_or_default()
    }

    /// One entry word for word, from row `start` (1 = the first), as much as fits one page.
    pub fn entry(&self, number: usize, start: usize, count: Option<usize>, pithio: &str) -> Result<String, String> {
        let Some(e) = number.checked_sub(1).and_then(|i| self.entries.get(i)) else {
            return Err(format!("[pithio: this conversation has entries 1 to {}, no {number}]", self.entries.len()));
        };
        let (all, cut) = rows(&e.text);
        let first = start.max(1);
        if first > all.len() {
            let what = if cut { "part" } else { "line" };
            return Err(format!("[pithio: entry {number} ends at {what} {}]", all.len()));
        }
        let mut last = first;
        let mut used = ntok(&e.text[all[first - 1].clone()]);
        while last < all.len() && last - first + 1 < count.unwrap_or(PAGE_ROWS).max(1) {
            used += ntok(&e.text[all[last].clone()]) + 1;
            if used > PAGE_TOKENS {
                break;
            }
            last += 1;
        }
        let body = &e.text[all[first - 1].start..all[last - 1].end];
        let whole = first == 1 && last == all.len();
        let at = if whole { String::new() } else { place(first, last, all.len(), cut) };
        let mut out = format!("[{}{at}]\n{}{body}\n", e.title(), e.answers());
        if last < all.len() {
            let next = last + 1;
            out += &format!("[pithio: goes on: {} --entry {number} --start {next}]\n", self.command(pithio));
        }
        Ok(out)
    }

    /// Every line that holds `text` (upper and lower case alike), newest entries first.
    pub fn grep(&self, text: &str, all: bool, pithio: &str) -> String {
        let wanted: String = text.trim().chars().take(ASKED_CHARS).collect();
        let asked = quoted(&wanted);
        let nothing = || format!("[pithio: no line holds \"{asked}\"; {}]", self.whence(all));
        let Ok(find) = Regex::new(&format!("(?i){}", regex::escape(&wanted))) else { return nothing() };
        let (mut out, mut shown, mut total) = (String::new(), 0, 0);
        let mut searched: Vec<&Entry> = self.scope(all).collect();
        searched.reverse();
        for e in searched {
            let (rows, cut) = rows(&e.text);
            let hits = rows.iter().enumerate().filter_map(|(i, r)| {
                let line = &e.text[r.clone()];
                find.find(line).map(|m| (i + 1, around(line, m.start())))
            });
            let hits: Vec<(usize, String)> = hits.collect();
            total += hits.len();
            let room = GREP_HITS.saturating_sub(shown);
            if hits.is_empty() || room == 0 {
                continue;
            }
            let parts = if cut { " · numbers count parts of long lines" } else { "" };
            out += &format!("[{}{parts}]\n", e.title());
            hits.iter().take(room).for_each(|(n, line)| out += &format!("{n}: {line}\n"));
            shown += hits.len().min(room);
        }
        if total == 0 {
            return nothing();
        }
        let rest = if total > shown { format!(", the newest {shown} shown") } else { String::new() };
        let lines = if total == 1 { "line holds" } else { "lines hold" };
        out += &format!(
            "\n[pithio: {} {lines} \"{asked}\"{rest}; {}. Around one: {} --entry N --start LINE]",
            thousands(total),
            self.whence(all),
            self.command(pithio)
        );
        out
    }
}

fn around(line: &str, at: usize) -> String {
    if line.chars().count() <= GREP_CHARS {
        return line.trim_end().to_string();
    }
    let before = line[..at].chars().count().saturating_sub(GREP_CHARS / 3);
    let cut: String = line.chars().skip(before).take(GREP_CHARS).collect();
    format!("{}{cut}…", if before > 0 { "…" } else { "" })
}

fn original(shown: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"^\[pithio: .*\boriginal [\d,]+ tokens\b[^\]]*?\b([0-9a-f]{16})\b[^\]]*\]$").unwrap()
    });
    let last = shown.trim_end().rsplit('\n').next()?;
    r.captures(last.trim_end()).map(|c| c[1].to_string())
}

fn kept_beside(shown: &str, dir: &Path) -> Option<String> {
    let rest = shown.strip_prefix("<persisted-output>")?;
    let line = rest.lines().find(|l| l.contains("saved to: "))?;
    let path = std::fs::canonicalize(line.split_once("saved to: ")?.1.trim()).ok()?;
    if path.parent() != Some(dir) {
        return None;
    }
    std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// What the agent is told right after a summary: that the earlier text can still be looked up, and how.
pub fn note(session: &str, pithio: &str) -> String {
    format!(
        "The conversation before this summary is still saved, word for word. When you need an exact detail from it that \
         the summary does not give (an error message, a number, a path, code, what the user asked for or decided), look \
         it up instead of guessing or repeating the work: {pithio} recall --session {session} \"what you need, with the \
         names you know\""
    )
}

#[cfg(test)]
mod tests;
