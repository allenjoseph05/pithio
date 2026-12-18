//! Local store of original (uncompressed) tool outputs, addressed by content hash: `originals/<handle>.txt`, the
//! handle being the first 16 hex digits of the text's SHA-256.

use crate::formats::json::{self, Val};
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// The folder under the pithio home where a process that cannot write the home (an agent's sandbox) keeps its
/// originals and log. Nothing in it is read as settings, so an agent may be allowed to write it alone.
pub const SANDBOX: &str = "sandbox";

pub struct Store {
    pub dir: PathBuf,
    also: Option<PathBuf>,
    pub retention_secs: f64,
    /// Above this many bytes the hourly cleanup deletes the originals closest to expiry first.
    pub max_bytes: u64,
    keep: bool,
}

impl Store {
    pub fn home() -> PathBuf {
        if let Ok(h) = std::env::var("PITHIO_HOME") {
            return PathBuf::from(h);
        }
        let base = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into());
        PathBuf::from(base).join(".pithio")
    }

    pub fn new(root: &Path) -> std::io::Result<Store> {
        Store::open(root, writable)
    }

    fn open(root: &Path, can_write: impl Fn(&Path) -> bool) -> std::io::Result<Store> {
        let main = root.join("originals");
        let side = root.join(SANDBOX).join("originals");
        let (dir, also) = match std::fs::create_dir_all(&main) {
            Ok(()) if can_write(&main) => (main, Some(side).filter(|d| d.is_dir())),
            first => {
                if std::fs::create_dir_all(&side).is_ok() && can_write(&side) {
                    (side, Some(main).filter(|d| d.is_dir()))
                } else {
                    first?;
                    (main, None)
                }
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let store = Store {
            dir,
            also,
            retention_secs: retention_days(root) as f64 * 86400.0,
            max_bytes: store_max_mb(root) * 1_000_000,
            keep: true,
        };
        store.cleanup_if_due();
        Ok(store)
    }

    /// When the stored original `handle` is deleted (unix seconds): fixed when it was stored, so a later change of the
    /// retention setting applies to new outputs only.
    pub fn expires(&self, handle: &str) -> Option<u64> {
        if !valid_handle(handle) {
            return None;
        }
        if let Some(t) =
            std::fs::read_to_string(self.find(&format!("{handle}.exp"))).ok().and_then(|s| s.trim().parse().ok())
        {
            return Some(t);
        }
        let m = std::fs::metadata(self.find(&format!("{handle}.txt"))).and_then(|m| m.modified()).ok()?;
        Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() + 86400)
    }

    /// `cleanup`, unless it ran in the last hour (the mtime of `originals/.cleanup` says when).
    pub fn cleanup_if_due(&self) -> usize {
        let stamp = self.dir.join(".cleanup");
        let fresh = std::fs::metadata(&stamp)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(3600));
        if fresh || std::fs::write(&stamp, b"").is_err() {
            return 0;
        }
        self.cleanup()
    }

    /// Stands in for the store when an output looks like it holds a secret: `put` writes nothing.
    pub fn unstored() -> Store {
        Store { dir: PathBuf::new(), also: None, retention_secs: 0.0, max_bytes: 0, keep: false }
    }

    fn find(&self, name: &str) -> PathBuf {
        let here = self.dir.join(name);
        match &self.also {
            Some(other) if !here.exists() && other.join(name).exists() => other.join(name),
            _ => here,
        }
    }

    pub fn keeps(&self) -> bool {
        self.keep
    }

    /// Delete every stored original now (`pithio forget`), with the shortened text kept next to it; returns how many
    /// originals were removed.
    pub fn forget(&self) -> usize {
        std::iter::once(&self.dir)
            .chain(&self.also)
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|e| {
                e.path().extension().is_some_and(|x| x == "txt" || x == "exp") && std::fs::remove_file(e.path()).is_ok()
            })
            .filter(|e| is_original(&e.path()))
            .count()
    }

    /// Delete one stored original and its shortened text; false if there was none.
    pub fn forget_one(&self, handle: &str) -> bool {
        if !valid_handle(handle) {
            return false;
        }
        let mut removed = false;
        for dir in std::iter::once(&self.dir).chain(&self.also) {
            let _ = std::fs::remove_file(dir.join(format!("{handle}.shown.txt")));
            let _ = std::fs::remove_file(dir.join(format!("{handle}.exp")));
            removed |= std::fs::remove_file(dir.join(format!("{handle}.txt"))).is_ok();
        }
        removed
    }

    /// Keep the text the agent was given in place of the original `handle` (`<handle>.shown.txt`, removed with it),
    /// so `pithio show` and `pithio audit` can put the two side by side. The latest shortening of an original wins. A
    /// shortened text that looks like it holds a secret (a view that kept its secret lines) is not kept.
    pub fn put_shown(&self, handle: &str, shown: &str) {
        if !self.keep
            || !valid_handle(handle)
            || !self.find(&format!("{handle}.txt")).exists()
            || crate::pipeline::safety::sensitive(shown).is_some()
        {
            return;
        }
        if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&self.dir) {
            if tmp.write_all(shown.as_bytes()).is_ok() {
                let _ = tmp.persist(self.dir.join(format!("{handle}.shown.txt")));
            }
        }
    }

    /// The shortened text kept for `handle`, if any.
    pub fn shown(&self, handle: &str) -> Option<String> {
        if !valid_handle(handle) {
            return None;
        }
        std::fs::read_to_string(self.find(&format!("{handle}.shown.txt"))).ok()
    }

    /// An answer computed over the stored original's tables: `sql` empty gives the map (tables, columns,
    /// example queries). Err with the reason (no such output, no table form, a query error that lists the columns).
    pub fn query(&self, handle: &str, sql: &str) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| self.absent(handle))?;
        let frames = crate::query::frame::frames_for(&text)?;
        if sql.trim().is_empty() {
            return Ok(crate::query::frame::describe(&frames, handle, RECOVERY_CHARS));
        }
        let a = crate::query::run(&frames, sql)?;
        Ok(crate::query::render(&frames, &a, RECOVERY_CHARS))
    }

    /// The stored original for `handle`, whole.
    pub fn original_text(&self, handle: &str) -> Option<String> {
        self.original(handle)
    }

    /// Every stored original: handle, size in bytes, last change.
    pub fn originals(&self) -> Vec<(String, u64, std::time::SystemTime)> {
        let mut out: Vec<_> = std::iter::once(&self.dir)
            .chain(&self.also)
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|e| is_original(&e.path()))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                let handle = e.path().file_stem()?.to_string_lossy().into_owned();
                Some((handle, m.len(), m.modified().ok()?))
            })
            .collect();
        out.sort_by_key(|o| std::cmp::Reverse(o.2));
        out
    }

    /// `sha256(text.encode("utf-8")).hexdigest()[:16]`.
    pub fn handle(text: &str) -> String {
        let d = Sha256::digest(text.as_bytes());
        d.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    pub fn put(&self, text: &str) -> std::io::Result<String> {
        if !self.keep {
            return Ok("unstored".into());
        }
        let h = Store::handle(text);
        let p = self.dir.join(format!("{h}.txt"));
        if !p.exists() {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
            tmp.write_all(text.as_bytes())?;
            match tmp.persist_noclobber(&p) {
                Ok(_) => {}
                Err(err) if err.error.kind() != ErrorKind::AlreadyExists => return Err(err.error),
                Err(_) => {}
            }
        }
        self.renew(&h);
        Ok(h)
    }

    /// Push the expiry of a stored original to a full retention period from now (never earlier than it was), so a
    /// handle given to the agent again lasts as long as a new one.
    pub fn renew(&self, handle: &str) {
        if !self.keep || !valid_handle(handle) {
            return;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let until = now + self.retention_secs as u64;
        if self.expires(handle).is_some_and(|t| t >= until) {
            return;
        }
        let _ = std::fs::write(self.dir.join(format!("{handle}.exp")), until.to_string());
    }

    /// What to tell an agent whose handle finds nothing: why that happens and what to do instead.
    pub fn absent(&self, handle: &str) -> String {
        let days = (self.retention_secs / 86400.0).round() as u64;
        format!(
            "pithio: nothing is stored under handle {handle:?} on this machine. Stored outputs are kept {days} day{} \
(then deleted), `pithio forget` deletes them, and a handle from another machine or a mistyped handle finds nothing. \
Run the command or fetch the page again to see its output.",
            if days == 1 { "" } else { "s" }
        )
    }

    fn original(&self, handle: &str) -> Option<String> {
        if !valid_handle(handle) {
            return None;
        }
        std::fs::read_to_string(self.find(&format!("{handle}.txt"))).ok()
    }

    /// Search lists within JSON envelopes. Stop at each list so an embedded
    /// reference in a record cannot accidentally answer for another record.
    pub fn lookup(&self, handle: &str, key: &str, value: &str, field: &[&str]) -> Result<String, String> {
        self.lookup_in(handle, None, key, value, field)
    }

    /// As `lookup`, but only in the list at `path` (`$.items[2].captions`) when one is given: records inside a list
    /// that is itself inside a record are not searched otherwise.
    pub fn lookup_in(
        &self,
        handle: &str,
        path: Option<&str>,
        key: &str,
        value: &str,
        field: &[&str],
    ) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| self.absent(handle))?;
        let root = crate::pipeline::json_root(&text).ok_or("record lookup needs JSON or JSON Lines in the original")?;
        let scoped;
        let start = match path {
            Some(p) => {
                scoped = Val::List(list_at(&root, p).ok_or("no list at that path")?.clone());
                &scoped
            }
            None => &root,
        };
        let mut pending = vec![start];
        let mut found = Vec::new();
        while let Some(node) = pending.pop() {
            match node {
                Val::Dict(envelope) => pending.extend(envelope.values()),
                Val::List(rows) => {
                    for row in rows {
                        let id = row.as_dict().and_then(|r| r.get(key));
                        if matches!(id, Some(Val::Str(s) | Val::Int(s)) if s == value) {
                            found.push(row);
                        }
                    }
                }
                _ => {}
            }
        }
        if found.len() > 1 {
            return Err(format!(
                "{} records have {key} = {value:?}, so --record cannot pick one: `--grep {value}` lists the lines that \
hold it, and --item N fetches one item of the list by its number",
                found.len()
            ));
        }
        let mut selected = *found.first().ok_or_else(|| {
            format!("no record has {key} = {value:?} (field names and values must match exactly; --grep finds text)")
        })?;
        for part in field {
            selected = match selected {
                Val::List(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
                other => other.as_dict().and_then(|d| d.get(*part)),
            }
            .ok_or("field missing from matching record")?;
        }
        let answer = json::dumps(selected, true);
        if answer.chars().count() <= RECOVERY_CHARS {
            return Ok(answer);
        }
        match shortened(selected) {
            Some(text) => Ok(format!(
                "{text}\n[pithio: long values shortened to fit {RECOVERY_CHARS} characters; \
add --field NAME (repeatable, list positions as numbers) for one value in full]"
            )),
            None => Err("field exceeds 8192 characters; select a smaller field or use line recovery".into()),
        }
    }

    /// Item number `k` (1 = the first) of the original's main list: the list (or map of entries, each returned as
    /// `{key: value}`) that a shortened view counts and caps, found by the same rule. `field` selects one value inside
    /// it, as in `lookup`.
    pub fn item(&self, handle: &str, k: usize, field: &[&str]) -> Result<String, String> {
        self.item_in(handle, None, k, field)
    }

    /// As `item`, in the list at `path` (`$.result.results[0].tags`) instead of the main list when one is given.
    pub fn item_in(&self, handle: &str, list: Option<&str>, k: usize, field: &[&str]) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| self.absent(handle))?;
        let root = crate::pipeline::json_root(&text).ok_or("item lookup needs JSON or JSON Lines in the original")?;
        let (path, rows) = match list {
            Some(p) => (p.to_string(), list_at(&root, p).ok_or("no list at that path")?.clone()),
            None => crate::pipeline::view_list(&root).ok_or("no list of records in this original")?,
        };
        if k == 0 || k > rows.len() {
            return Err(format!("no item {k}: the list {path} has {} items (1 = the first)", rows.len()));
        }
        let mut selected = &rows[k - 1];
        for part in field {
            selected = match selected {
                Val::List(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
                other => other.as_dict().and_then(|d| d.get(*part)),
            }
            .ok_or("field missing from that item")?;
        }
        let head = format!("[item {k} of {} in {path}]", rows.len());
        let body = json::dumps(selected, true);
        if body.chars().count() <= RECOVERY_CHARS {
            return Ok(format!("{head}\n{body}"));
        }
        let short = fit(selected, RECOVERY_CHARS).ok_or("item exceeds 8192 characters; add --field NAME")?;
        Ok(format!(
            "{head}\n{short}\n[pithio: long values shortened to fit {RECOVERY_CHARS} characters; add --field NAME \
(repeatable, list positions as numbers) for one value in full]"
        ))
    }

    /// Lines containing `query` (case-insensitive), numbered; a table's header line comes first.
    pub fn search(&self, handle: &str, query: &str) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| self.absent(handle))?;
        if crate::formats::text::strip(query).is_empty() {
            return Err("search text is empty".into());
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<&str> = text.split('\n').collect();
        let q = query.to_lowercase();
        let (hits, needles, how) = find_hits(&lines, &q);
        if hits.is_empty() {
            if crate::detect::detect(&text) == "html" {
                if let Some(md) = crate::formats::html::main_content_markdown(&text, true) {
                    let page: Vec<&str> = md.lines().collect();
                    let found: Vec<String> = page
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| l.to_lowercase().contains(&q))
                        .take(SEARCH_LIMIT)
                        .map(|(i, l)| format!("{}: {}", i + 1, excerpt(l, &q)))
                        .collect();
                    if !found.is_empty() {
                        let n = found.len();
                        return Ok(format!(
                            "{}\n[{n} line{} of the page text match \"{query}\" (line numbers of the page \
text, not of the stored HTML)]",
                            found.join("\n"),
                            if n == 1 { "" } else { "s" }
                        ));
                    }
                }
            }
            return Ok(format!(
                "[no line of {} matches \"{query}\" (case ignored; also tried with runs of spaces as one and as \
separate words). Try a shorter or different text, alternatives as \"a|b\", or --about \"what you need\" to match by \
meaning]",
                lines.len()
            ));
        }
        if hits.iter().any(|&i| lines[i].chars().count() > SEARCH_CHARS) {
            if let Ok(root) = json::loads(&text) {
                if let Some(found) = matching_records(&root, &q) {
                    return Ok(found);
                }
            }
        }
        let mut out = Vec::new();
        if hits[0] != 0 && crate::detect::detect(&text) == "table" {
            out.push(format!("1: {}", lines[0]));
        }
        let around = hits.len() <= SEARCH_AROUND_HITS;
        let (rows, shown) = render_hits(&lines, &hits, &needles, &q, around);
        out.extend(rows);
        let context = if around { "; 'N-' lines are the lines around each match" } else { "" };
        let mut tail = format!("[{} of {} lines match \"{query}\"{how}{context}", hits.len(), lines.len());
        tail += &if shown == hits.len() {
            "]".to_string()
        } else {
            format!("; showing the first {shown}; search for something more specific]")
        };
        out.push(tail);
        Ok(out.join("\n"))
    }

    /// Delete the originals whose time is up, with their shortened text and expiry; returns how many were removed.
    pub fn cleanup(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return 0 };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut n = 0;
        for e in entries.flatten() {
            let p = e.path();
            if !is_original(&p) {
                continue;
            }
            let Some(h) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            if self.expires(h).is_some_and(|t| t <= now) && self.forget_one(h) {
                n += 1;
            }
        }
        n + self.trim_to_size(now)
    }

    /// Bytes the store holds now: every original with its shortened view.
    pub fn size(&self) -> u64 {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return 0 };
        entries.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
    }

    fn trim_to_size(&self, now: u64) -> usize {
        let mut total = self.size();
        if total <= self.max_bytes {
            return 0;
        }
        let recent = now + (self.retention_secs as u64).saturating_sub(3600);
        let mut by_expiry: Vec<(u64, String)> = self
            .originals()
            .into_iter()
            .filter_map(|(h, _, _)| self.expires(&h).map(|t| (t, h)))
            .filter(|(t, _)| *t < recent)
            .collect();
        by_expiry.sort();
        let mut n = 0;
        for (_, h) in by_expiry {
            if total <= self.max_bytes {
                break;
            }
            let bytes: u64 = ["txt", "shown.txt", "exp"]
                .iter()
                .filter_map(|x| std::fs::metadata(self.dir.join(format!("{h}.{x}"))).ok())
                .map(|m| m.len())
                .sum();
            if self.forget_one(&h) {
                total = total.saturating_sub(bytes);
                n += 1;
            }
        }
        n
    }

    pub fn about(&self, handle: &str, focus: &str) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| self.absent(handle))?;
        if crate::formats::text::strip(focus).is_empty() {
            return Err("the --about text is empty".into());
        }
        let text = if crate::detect::detect(&text) == "html" {
            crate::formats::html::main_content_markdown(&text, true).unwrap_or(text)
        } else {
            text
        };
        Ok(crate::select::prose::matching(&text, focus, &self.shown(handle).unwrap_or_default(), ABOUT_TOKENS))
    }

    /// Lines `start_line..start_line+max_lines`, at most `PAGE_CHARS` characters, with a trailer
    /// (`[lines a-b of n; next: ...]`). A single line longer than a page shows its first `PAGE_CHARS` characters and
    /// says how to reach the rest (search, one item or record, a query).
    pub fn get(&self, handle: &str, start_line: usize, max_lines: usize) -> Option<String> {
        let text = self.original(handle)?;
        let text = if text.contains("\r\n") { text.replace("\r\n", "\n") } else { text };
        let lines: Vec<&str> = text.split(['\r', '\n']).collect();
        let start = start_line.max(1);
        let lo = (start - 1).min(lines.len());
        let limit = lo.saturating_add(max_lines).min(lines.len());
        let (mut hi, mut size) = (lo, 0usize);
        while hi < limit {
            let n = lines[hi].chars().count() + 1;
            if hi > lo && size + n > PAGE_CHARS {
                break;
            }
            size += n;
            hi += 1;
        }
        let chunk = &lines[lo..hi];
        let end = (start - 1) + chunk.len();
        let next = if end < lines.len() {
            format!("; next: pithio_more(handle='{handle}', start_line={})", end + 1)
        } else {
            String::new()
        };
        if chunk.len() == 1 && size > PAGE_CHARS + 1 {
            let head: String = chunk[0].chars().take(PAGE_CHARS).collect();
            return Some(format!(
                "{head}\n[line {start} of {} is {} characters; the first {PAGE_CHARS} are shown. For the rest, \
search it, fetch one item or record, or query it{next}]",
                lines.len(),
                size - 1
            ));
        }
        Some(format!("{}\n[lines {start}-{end} of {}{next}]", chunk.join("\n"), lines.len()))
    }
}

/// Days an original is kept when `config.json` sets no valid `retention_days`.
pub const DEFAULT_RETENTION_DAYS: u64 = 7;

const SEARCH_LIMIT: usize = 50;
const SEARCH_AROUND_HITS: usize = 10;
const SEARCH_CHARS: usize = 8000;

fn find_hits(lines: &[&str], q: &str) -> (Vec<usize>, Vec<String>, &'static str) {
    let matching = |pred: &dyn Fn(&str) -> bool| (0..lines.len()).filter(|&i| pred(&lines[i].to_lowercase())).collect();
    let hits: Vec<usize> = matching(&|l| l.contains(q));
    if !hits.is_empty() {
        return (hits, vec![q.to_string()], "");
    }
    let parts: Vec<String> = q.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 {
        return (matching(&|l| parts.iter().any(|p| l.contains(p.as_str()))), parts, "");
    }
    let squeezed = q.split_whitespace().collect::<Vec<_>>().join(" ");
    if squeezed != q && !squeezed.is_empty() {
        let hits: Vec<usize> = matching(&|l| l.split_whitespace().collect::<Vec<_>>().join(" ").contains(&squeezed));
        if !hits.is_empty() {
            return (hits, vec![squeezed], "; matched with runs of spaces counted as one");
        }
    }
    let words: Vec<String> = squeezed.split(' ').filter(|w| w.chars().count() >= 3).map(str::to_string).collect();
    if words.len() >= 2 && !q.contains('|') {
        let hits = matching(&|l| words.iter().all(|w| l.contains(w.as_str())));
        return (hits, words, "; no line holds the text as typed: these lines hold every word of it");
    }
    (Vec::new(), vec![q.to_string()], "")
}

fn render_hits(lines: &[&str], hits: &[usize], needles: &[String], q: &str, around: bool) -> (Vec<String>, usize) {
    let is_hit: std::collections::HashSet<usize> = hits.iter().copied().collect();
    let hit_row = |j: usize| {
        let low = lines[j].to_lowercase();
        let needle = needles.iter().find(|n| low.contains(n.as_str())).map_or(q, String::as_str);
        format!("{}: {}", j + 1, excerpt(lines[j], needle))
    };
    let (mut out, mut size, mut shown, mut last) = (Vec::new(), 0usize, 0usize, None::<usize>);
    for &i in hits {
        let mut rows = Vec::new();
        let (lo, hi) = if around { (i.saturating_sub(2), (i + 3).min(lines.len() - 1)) } else { (i, i) };
        for (j, line) in lines.iter().enumerate().take(hi + 1).skip(lo) {
            if last.is_some_and(|l| j <= l) {
                continue;
            }
            if around && last.is_some_and(|l| j > l + 1) {
                rows.push("--".to_string());
            }
            rows.push(if is_hit.contains(&j) {
                hit_row(j)
            } else {
                format!("{}- {}", j + 1, line.chars().take(300).collect::<String>())
            });
            last = Some(j);
        }
        let n: usize = rows.iter().map(|r| r.chars().count() + 1).sum();
        if shown >= SEARCH_LIMIT || (shown > 0 && size + n > SEARCH_CHARS) {
            break;
        }
        out.extend(rows);
        size += n;
        shown += 1;
    }
    (out, shown)
}

/// The retention setting (`settings.retention_days` in `config.json` next to the store: 1, 7 or 30 days; 7 otherwise).
pub fn retention_days(root: &Path) -> u64 {
    setting(root, "retention_days").filter(|d| [1, 7, 30].contains(d)).unwrap_or(DEFAULT_RETENTION_DAYS)
}

/// Megabytes the store may hold when `config.json` sets no valid `store_max_mb`.
pub const DEFAULT_STORE_MAX_MB: u64 = 500;

/// The size limit (`settings.store_max_mb` in `config.json` next to the store: at least 10; 500 otherwise).
pub fn store_max_mb(root: &Path) -> u64 {
    setting(root, "store_max_mb").filter(|m| *m >= 10).unwrap_or(DEFAULT_STORE_MAX_MB)
}

fn setting(root: &Path, key: &str) -> Option<u64> {
    std::fs::read_to_string(root.join("config.json"))
        .ok()
        .and_then(|t| crate::formats::json::loads(&t).ok())
        .and_then(|v| v.as_dict().and_then(|d| d.get("settings").cloned()))
        .and_then(|s| s.as_dict().and_then(|d| d.get(key).cloned()))
        .and_then(|d| match &d {
            crate::formats::json::Val::Int(n) => n.parse::<u64>().ok(),
            _ => None,
        })
}

fn writable(dir: &Path) -> bool {
    tempfile::NamedTempFile::new_in(dir).is_ok()
}

fn valid_handle(handle: &str) -> bool {
    !handle.is_empty() && handle.chars().all(char::is_alphanumeric)
}

fn is_original(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "txt") && p.file_stem().and_then(|s| s.to_str()).is_some_and(valid_handle)
}

/// The most a recovery answer returns in one call (characters).
pub const RECOVERY_CHARS: usize = 8192;
/// The most one page of a stored original returns (characters): under the agents' own tool-output limits.
pub const PAGE_CHARS: usize = 20_000;
pub const ABOUT_TOKENS: usize = 1200;
const SHORTEN_DEPTH: usize = 12;

fn compact(v: &Val, s_max: usize, l_max: usize, depth: usize) -> Val {
    match v {
        Val::Str(s) if s.chars().count() > s_max => {
            let n = s.chars().count();
            Val::Str(format!("{}...[+{} chars]", s.chars().take(s_max).collect::<String>(), n - s_max))
        }
        Val::List(_) | Val::Dict(_) if depth >= SHORTEN_DEPTH => {
            let n = match v {
                Val::List(i) => i.len(),
                Val::Dict(d) => d.len(),
                _ => 0,
            };
            Val::Str(format!("...[nested value with {n} entries removed]"))
        }
        Val::List(items) => {
            let mut out: Vec<Val> = items.iter().take(l_max).map(|x| compact(x, s_max, l_max, depth + 1)).collect();
            if items.len() > l_max {
                out.push(Val::Str(format!("...[+{} more items]", items.len() - l_max)));
            }
            Val::List(out)
        }
        Val::Dict(d) => {
            let keep = if depth == 0 { d.len() } else { 2 * l_max };
            let mut out: indexmap::IndexMap<String, Val> =
                d.iter().take(keep).map(|(k, x)| (k.clone(), compact(x, s_max, l_max, depth + 1))).collect();
            if d.len() > keep {
                out.insert("...".into(), Val::Str(format!("[+{} more keys]", d.len() - keep)));
            }
            Val::Dict(out)
        }
        other => other.clone(),
    }
}

fn shortened(v: &Val) -> Option<String> {
    fit(v, RECOVERY_CHARS)
}

fn containers(v: &Val, path: &mut Vec<String>, out: &mut Vec<(usize, Vec<String>)>) {
    let children: Vec<(String, &Val)> = match v {
        Val::List(items) => items.iter().enumerate().map(|(i, x)| (i.to_string(), x)).collect(),
        Val::Dict(d) => d.iter().map(|(k, x)| (k.clone(), x)).collect(),
        _ => return,
    };
    for (k, child) in children {
        if matches!(child, Val::List(_) | Val::Dict(_)) {
            path.push(k);
            out.push((json::dumps(child, false).chars().count(), path.clone()));
            if path.len() < SHORTEN_DEPTH {
                containers(child, path, out);
            }
            path.pop();
        }
    }
}

fn replace_at(v: &mut Val, path: &[String], with: Val) {
    let Some((first, rest)) = path.split_first() else {
        *v = with;
        return;
    };
    let child = match v {
        Val::List(items) => first.parse::<usize>().ok().and_then(|i| items.get_mut(i)),
        Val::Dict(d) => d.get_mut(first),
        _ => None,
    };
    if let Some(c) = child {
        replace_at(c, rest, with);
    }
}

fn fit(v: &Val, budget: usize) -> Option<String> {
    let mut cur = compact(v, 200, 20, 0);
    for _ in 0..400 {
        let text = json::dumps(&cur, true);
        if text.chars().count() <= budget {
            return Some(text);
        }
        let mut all = Vec::new();
        containers(&cur, &mut Vec::new(), &mut all);
        let (size, path) =
            all.into_iter().filter(|(s, _)| *s > 40).max_by_key(|(s, p)| (*s, std::cmp::Reverse(p.len())))?;
        replace_at(&mut cur, &path, Val::Str(format!("...[removed: {size} characters]")));
    }
    None
}

fn contains(v: &Val, q: &str) -> bool {
    let mut stack = vec![v];
    while let Some(x) = stack.pop() {
        match x {
            Val::Str(s) | Val::Int(s) if s.to_lowercase().contains(q) => return true,
            Val::Float(f) if f.to_string().contains(q) => return true,
            Val::List(items) => stack.extend(items.iter()),
            Val::Dict(d) => {
                if d.keys().any(|k| k.to_lowercase().contains(q)) {
                    return true;
                }
                stack.extend(d.values());
            }
            _ => {}
        }
    }
    false
}

fn matching_records(root: &Val, q: &str) -> Option<String> {
    const SHOW: usize = 3;
    let mut found: Vec<(String, &Val)> = Vec::new();
    let mut total = 0usize;
    let mut stack: Vec<(String, &Val)> = vec![(String::new(), root)];
    while let Some((path, node)) = stack.pop() {
        match node {
            Val::Dict(d) => {
                for (k, v) in d.iter().rev() {
                    stack.push((if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, v));
                }
            }
            Val::List(items) => {
                for (i, item) in items.iter().enumerate().rev() {
                    let at = format!("{}[{i}]", if path.is_empty() { "(top level)" } else { &path });
                    if matches!(item, Val::Dict(_)) {
                        if contains(item, q) {
                            total += 1;
                            found.push((at, item));
                        }
                    } else {
                        stack.push((at, item));
                    }
                }
            }
            _ => {}
        }
    }
    if found.is_empty() {
        return None;
    }
    found.reverse();
    let budget = RECOVERY_CHARS / found.len().clamp(1, SHOW);
    let mut out = Vec::new();
    for (at, rec) in found.iter().take(SHOW) {
        let full = json::dumps(rec, true);
        let text = if full.chars().count() <= budget {
            full
        } else {
            fit(rec, budget).unwrap_or_else(|| json::dumps(&compact(rec, 20, 2, SHORTEN_DEPTH - 2), true))
        };
        out.push(format!("{at}:\n{text}"));
    }
    let shown = found.len().min(SHOW);
    out.push(format!(
        "[{total} record{} match; showing {shown}{}; long values shortened, `--record KEY VALUE` returns one \
record]",
        if total == 1 { "" } else { "s" },
        if shown < total { ", search for something more specific" } else { "" }
    ));
    Some(out.join("\n"))
}

fn excerpt(line: &str, q: &str) -> String {
    const WINDOW: usize = 300;
    let n = line.chars().count();
    if n <= 2 * WINDOW + 100 {
        return line.to_string();
    }
    let low = line.to_lowercase();
    let at = low.find(q).map(|b| low[..b].chars().count()).unwrap_or(0);
    let start = at.saturating_sub(WINDOW);
    let end = (at + q.chars().count() + WINDOW).min(n);
    let body: String = line.chars().skip(start).take(end - start).collect();
    format!(
        "{}{body}{} [line of {n} characters; window around the match]",
        if start > 0 { "..." } else { "" },
        if end < n { "..." } else { "" }
    )
}

fn list_at<'a>(root: &'a Val, path: &str) -> Option<&'a Vec<Val>> {
    let mut rest = path.trim().strip_prefix('$')?;
    let mut node = root;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            node = node.as_dict()?.get(&r[..end])?;
            rest = &r[end..];
        } else {
            let r = rest.strip_prefix('[')?;
            let end = r.find(']')?;
            let i: usize = r[..end].trim().parse().ok()?;
            node = node.as_list()?.get(i)?;
            rest = &r[end + 1..];
        }
    }
    match node {
        Val::List(l) => Some(l),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big_records() -> String {
        let rows: Vec<String> = (0..6).map(|i| {
            let index: Vec<String> = (0..900).map(|w| format!("\"word{w}\": [{w}, {}]", w + 1)).collect();
            format!("{{\"id\": \"W{i}\", \"title\": \"Paper {i}\", \"primary_location\": {{\"is_oa\": true, \"source\": {{\"name\": \"arXiv\"}}, \"license\": null, \"version\": \"v1\", \"pdf\": null, \"doi\": \"https://doi.org/10.1/{i}\"}}, \"abstract_inverted_index\": {{{}}}, \"authors\": [{}]}}",
                    index.join(", "), (0..50).map(|a| format!("{{\"name\": \"Author {a}\"}}")).collect::<Vec<_>>().join(", "))
        }).collect();
        format!("{{\"results\": [{}]}}", rows.join(","))
    }

    #[test]
    fn opening_the_store_removes_expired_originals_at_most_once_an_hour() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let old = store.put("an old original").unwrap();
        let new = store.put("a recent original").unwrap();
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400);
        let past = day_ago.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        std::fs::write(dir.path().join("originals").join(format!("{old}.exp")), past.to_string()).unwrap();
        let _ = Store::new(dir.path()).unwrap();
        assert!(store.get(&old, 1, 10).is_some());
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("originals").join(".cleanup"))
            .unwrap()
            .set_modified(day_ago)
            .unwrap();
        let _ = Store::new(dir.path()).unwrap();
        assert!(store.get(&old, 1, 10).is_none() && store.get(&new, 1, 10).is_some());
    }

    #[test]
    fn a_page_stays_under_the_page_size_and_says_how_to_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let wide: Vec<String> = (0..200).map(|i| format!("{i:04} {}", "x".repeat(300))).collect();
        let h = store.put(&wide.join("\n")).unwrap();
        let page = store.get(&h, 1, 200).unwrap();
        assert!(page.chars().count() <= PAGE_CHARS + 200, "{}", page.len());
        let next: usize = page.rsplit("start_line=").next().unwrap().trim_end_matches(")]").parse().unwrap();
        assert!(
            next > 1
                && next < 200
                && page.contains(&format!("{:04} ", next - 2))
                && !page.contains(&format!("{:04} ", next - 1))
        );
        assert!(store.get(&h, next, 200).unwrap().starts_with(&format!("{:04} ", next - 1)));
        let h2 = store.put(&big_records().replace('\n', "")).unwrap();
        let one = store.get(&h2, 1, 200).unwrap();
        assert!(
            one.chars().count() <= PAGE_CHARS + 300
                && one.contains("the first 20000 are shown")
                && one.contains("query it"),
            "{}",
            &one[one.len() - 300..]
        );
    }

    #[test]
    fn oversized_records_come_back_shortened_with_short_fields_intact() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let h = store.put(&big_records()).unwrap();
        let r = store.lookup(&h, "id", "W3", &[]).unwrap();
        assert!(r.chars().count() <= RECOVERY_CHARS + 200, "{}", r.len());
        assert!(r.contains("https://doi.org/10.1/3") && r.contains("Paper 3") && r.contains("more keys"), "{r}");
        assert!(r.contains("--field NAME"));
        assert_eq!(store.lookup(&h, "id", "W3", &["authors", "7", "name"]).unwrap(), "\"Author 7\"");
    }

    #[test]
    fn item_and_record_reach_a_list_inside_a_record_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let tags: Vec<String> =
            (1..=9).map(|i| format!("{{\"name\":\"t{i}\",\"display_name\":\"Tag {i}\"}}")).collect();
        let rows: Vec<String> = (0..20).map(|i| format!("{{\"id\":\"r{i}\",\"title\":\"Row {i}\"}}")).collect();
        let text = format!(
            "{{\"result\":{{\"results\":[{{\"id\":\"d0\",\"tags\":[{}]}}],\"all\":[{}]}}}}",
            tags.join(","),
            rows.join(",")
        );
        let h = store.put(&text).unwrap();
        assert!(store.item(&h, 7, &["title"]).unwrap().contains("Row 6"), "without a path: the main list");
        let r = store.item_in(&h, Some("$.result.results[0].tags"), 7, &["display_name"]).unwrap();
        assert!(r.contains("\"Tag 7\"") && r.starts_with("[item 7 of 9 in $.result.results[0].tags]"), "{r}");
        assert_eq!(
            store.lookup_in(&h, Some("$.result.results[0].tags"), "name", "t3", &["display_name"]).unwrap(),
            "\"Tag 3\""
        );
        assert!(store.lookup(&h, "name", "t3", &[]).is_err(), "a nested list is only searched with a path");
        assert!(store.item_in(&h, Some("$.result.missing"), 1, &[]).is_err());
        assert!(store.item_in(&h, Some("$.result.results[5]"), 1, &[]).is_err());
    }

    #[test]
    fn search_with_alternatives_matches_any_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let h = store.put("the beach was empty\nnothing here\nthe shore was rocky\na | b column\n").unwrap();
        let r = store.search(&h, "beach|shore").unwrap();
        assert!(r.contains("1: the beach") && r.contains("3: the shore") && r.contains("2 of"), "{r}");
        assert!(store.search(&h, "a | b").unwrap().contains("4: a | b column"));
    }

    #[test]
    fn search_shows_the_lines_around_few_matches_and_retries_by_words() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let mut log: Vec<String> = (1..=40).map(|i| format!("step {i} ok")).collect();
        log[19] = "ERROR connection refused to db-2".into();
        log[20] = "  caused by: timeout after 30s".into();
        log[22] = "ERROR connection refused to db-7".into();
        let h = store.put(&log.join("\n")).unwrap();
        let r = store.search(&h, "connection refused").unwrap();
        for want in [
            "18- step 18 ok",
            "20: ERROR connection refused to db-2",
            "21-   caused by: timeout",
            "23: ERROR",
            "26- step 26 ok",
        ] {
            assert!(r.contains(want), "{want}\n{r}");
        }
        assert!(!r.contains("17-") && !r.contains("27-") && r.contains("2 of 40 lines match"), "{r}");
        let r = store.search(&h, "refused  connection").unwrap();
        assert!(r.contains("20: ERROR") && r.contains("every word"), "{r}");
        let r = store.search(&h, "no such thing").unwrap();
        assert!(r.starts_with("[no line of 40 matches") && r.contains("--about"), "{r}");
    }

    #[test]
    fn about_skips_what_the_view_showed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let doc: String = (0..20)
            .map(|i| {
                format!(
                    "Note {i}: the pump {i} was serviced on schedule.

"
                )
            })
            .collect::<String>()
            + "The valve leaked oil after the pressure test.

The valve gasket was replaced with a new oil seal.
";
        let h = store.put(&doc).unwrap();
        store.put_shown(&h, "The valve leaked oil after the pressure test.");
        let r = store.about(&h, "valve oil").unwrap();
        assert!(r.contains("gasket") && !r.contains("leaked"), "{r}");
        assert!(store.about(&h, "  ").is_err());
    }

    #[test]
    fn search_in_a_stored_web_page_also_matches_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let page = format!("<html><head><title>Docs</title></head><body><main><h1>Cycler</h1>{}\
                            <p>A: {{&#39;color&#39;: &#39;b&#39;}} B: {{&#39;marker&#39;: &#39;o&#39;}}</p></main></body></html>",
                           "<p>Some paragraph of documentation text.</p>".repeat(40));
        let h = store.put(&page).unwrap();
        let r = store.search(&h, "A: {'color': 'b'}").unwrap();
        assert!(r.contains("page text match") && r.contains("'marker'"), "{r}");
    }

    #[test]
    fn search_in_minified_json_returns_records_not_the_whole_line() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let text = big_records();
        let h = store.put(&text).unwrap();
        let r = store.search(&h, "W4").unwrap();
        assert!(r.chars().count() < RECOVERY_CHARS + 500 && r.starts_with("results[4]:"), "{}", &r[..200.min(r.len())]);
        assert!(r.contains("https://doi.org/10.1/4") && r.contains("1 record match"), "{r}");
        let line = format!("{}needle{}", "a".repeat(5000), "b".repeat(5000));
        let h2 = store.put(&line).unwrap();
        let r2 = store.search(&h2, "needle").unwrap();
        assert!(r2.contains("needle") && r2.len() < 1000 && r2.contains("window around the match"), "{r2}");
    }

    #[test]
    fn item_number_k_comes_from_the_main_record_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let text = r#"{"meta": {"tags": [{"t": 1}]}, "hits": [{"id": 1, "author": "a1"}, {"id": 2, "author": "a2"}, {"id": 3, "author": "a3"}]}"#;
        let h = store.put(text).unwrap();
        let r = store.item(&h, 2, &[]).unwrap();
        assert!(r.starts_with("[item 2 of 3 in $.hits]") && r.contains("\"a2\""), "{r}");
        assert_eq!(
            store.item(&h, 3, &["author"]).unwrap(),
            "[item 3 of 3 in $.hits]
\"a3\""
        );
        assert!(store.item(&h, 4, &[]).is_err() && store.item(&h, 0, &[]).is_err());
        let h2 = store.put(r#"[{"page": 1}, [{"v": 10}, {"v": 20}]]"#).unwrap();
        assert!(store.item(&h2, 2, &[]).unwrap().starts_with("[item 2 of 2 in $[1]]"));
    }

    #[test]
    fn item_reads_the_list_the_view_counts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let releases: Vec<String> = (0..13)
            .map(|i| {
                if i == 2 {
                    "\"1.2.0\": []".to_string()
                } else {
                    format!("\"1.{i}.0\": [{{\"size\": {i}, \"note\": null}}]")
                }
            })
            .collect();
        let text = format!(
            "{{\"info\": {{\"name\": \"x\"}}, \"ownership\": {{\"roles\": [{{\"r\": 1}}, {{\"r\": 2}}, {{\"r\": 3}}]}}, \"releases\": {{{}}}}}",
            releases.join(", ")
        );
        let h = store.put(&text).unwrap();
        let out = store.item(&h, 5, &[]).unwrap();
        assert!(
            out.starts_with("[item 5 of 12 in $.releases]") && out.contains("1.5.0") && out.contains("null"),
            "{out}"
        );
        let lines: Vec<String> = (0..6).map(|i| format!("{{\"a\": {i}, \"b\": \"row {i}\"}}")).collect();
        let h = store
            .put(&lines.join(
                "
",
            ))
            .unwrap();
        let out = store.item(&h, 2, &[]).unwrap();
        assert!(out.starts_with("[item 2 of 6 in $]") && out.contains("row 1"), "{out}");
    }

    #[test]
    fn each_original_keeps_the_retention_it_was_stored_with() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let first = Store::new(dir.path()).unwrap().put("stored under the default").unwrap();
        std::fs::write(dir.path().join("config.json"), r#"{"settings": {"retention_days": 1}}"#).unwrap();
        assert_eq!(super::retention_days(dir.path()), 1);
        let store = Store::new(dir.path()).unwrap();
        let second = store.put("stored after the change").unwrap();
        let day = |h: &str| (store.expires(h).unwrap() - now + 60) / 86400;
        assert_eq!((day(&first), day(&second)), (7, 1));
        std::fs::write(dir.path().join("originals").join(format!("{first}.exp")), now.saturating_sub(1).to_string())
            .unwrap();
        assert_eq!(store.cleanup(), 1);
        assert!(store.original_text(&first).is_none() && store.original_text(&second).is_some());
        std::fs::write(dir.path().join("config.json"), r#"{"settings": {"retention_days": 5}}"#).unwrap();
        assert_eq!(super::retention_days(dir.path()), super::DEFAULT_RETENTION_DAYS);
    }

    #[test]
    fn over_the_size_limit_the_originals_closest_to_expiry_go_first_and_recent_ones_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::new(dir.path()).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let handles: Vec<String> = (0..5).map(|i| store.put(&format!("{i} {}", "x".repeat(300))).unwrap()).collect();
        for (i, h) in handles.iter().enumerate().take(4) {
            let exp = dir.path().join("originals").join(format!("{h}.exp"));
            std::fs::write(exp, (now + 86400 * (i as u64 + 1)).to_string()).unwrap();
        }
        store.max_bytes = 1_000;
        assert!(store.size() > 1_000);
        let removed = store.cleanup();
        assert!(store.size() <= 1_000, "{} bytes left", store.size());
        assert!(removed >= 2);
        assert!(store.original_text(&handles[0]).is_none(), "the one closest to expiry goes first");
        assert!(store.original_text(&handles[4]).is_some(), "an original stored in the last hour stays");
        std::fs::write(dir.path().join("config.json"), r#"{"settings": {"store_max_mb": 3}}"#).unwrap();
        assert_eq!(super::store_max_mb(dir.path()), super::DEFAULT_STORE_MAX_MB);
    }

    #[test]
    fn storing_the_same_output_again_renews_its_expiry_and_never_shortens_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let h = store.put("an output seen twice").unwrap();
        let exp = dir.path().join("originals").join(format!("{h}.exp"));
        std::fs::write(&exp, (now + 3600).to_string()).unwrap();
        assert_eq!(store.put("an output seen twice").unwrap(), h);
        assert!(store.expires(&h).unwrap() >= now + 7 * 86400);
        std::fs::write(&exp, (now + 30 * 86400).to_string()).unwrap();
        store.put("an output seen twice").unwrap();
        assert_eq!(store.expires(&h), Some(now + 30 * 86400));
    }

    #[test]
    fn shortening_is_bounded_on_deep_input() {
        let deep = format!("{}{}{}", "[".repeat(900), "\"x\", ".repeat(50), "]".repeat(900)).replace(", ]", "]");
        let v = json::loads(&deep).unwrap();
        let _ = fit(&v, 200);
        let _ = matching_records(&v, "x");
    }

    #[test]
    fn a_process_that_cannot_write_the_home_keeps_originals_in_the_sandbox_folder_and_the_home_reads_them() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("originals");
        let sandboxed = Store::open(root.path(), |d| d != main.as_path()).unwrap();
        assert_eq!(sandboxed.dir, root.path().join(SANDBOX).join("originals"));
        let text = "line one\nline two\n";
        let h = sandboxed.put(text).unwrap();
        assert!(sandboxed.dir.join(format!("{h}.txt")).is_file());
        assert!(!main.join(format!("{h}.txt")).exists());
        let home = Store::new(root.path()).unwrap();
        assert_eq!(home.dir, main);
        assert_eq!(home.original_text(&h).as_deref(), Some(text));
        assert!(home.get(&h, 1, 10).is_some_and(|t| t.contains("line two")));
        assert!(home.originals().iter().any(|(x, _, _)| *x == h));
        assert!(home.expires(&h).is_some());
        assert!(home.forget_one(&h));
        assert!(home.original_text(&h).is_none());
    }

    #[test]
    fn a_writable_home_is_used_as_before() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path()).unwrap();
        assert_eq!(store.dir, root.path().join("originals"));
        assert!(!root.path().join(SANDBOX).exists());
    }
}
