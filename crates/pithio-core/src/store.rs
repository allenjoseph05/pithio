//! Local store of original (uncompressed) tool outputs, addressed by content hash: `originals/<handle>.txt`, the
//! handle being the first 16 hex digits of the text's SHA-256.

use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use crate::json::{self, Val};

pub struct Store {
    pub dir: PathBuf,
    pub retention_secs: f64,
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
        let dir = root.join("originals");
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let store = Store { dir, retention_secs: retention_days(root) as f64 * 86400.0, keep: true };
        store.cleanup_if_due();
        Ok(store)
    }

    /// When the stored original `handle` is deleted (unix seconds): fixed when it was stored, so a later change of the
    /// retention setting applies to new outputs only.
    pub fn expires(&self, handle: &str) -> Option<u64> {
        if !valid_handle(handle) {
            return None;
        }
        if let Some(t) = std::fs::read_to_string(self.dir.join(format!("{handle}.exp"))).ok().and_then(|s| s.trim().parse().ok()) {
            return Some(t);
        }
        let m = std::fs::metadata(self.dir.join(format!("{handle}.txt"))).and_then(|m| m.modified()).ok()?;
        Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() + 86400)
    }

    /// `cleanup`, unless it ran in the last hour (the mtime of `originals/.cleanup` says when).
    pub fn cleanup_if_due(&self) -> usize {
        let stamp = self.dir.join(".cleanup");
        let fresh = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(3600));
        if fresh || std::fs::write(&stamp, b"").is_err() {
            return 0;
        }
        self.cleanup()
    }

    /// Stands in for the store when an output looks like it holds a secret: `put` writes nothing.
    pub fn unstored() -> Store {
        Store { dir: PathBuf::new(), retention_secs: 0.0, keep: false }
    }

    pub fn keeps(&self) -> bool {
        self.keep
    }

    /// Delete every stored original now (`pithio forget`), with the shortened text kept next to it; returns how many
    /// originals were removed.
    pub fn forget(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return 0 };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt" || x == "exp") && std::fs::remove_file(e.path()).is_ok())
            .filter(|e| is_original(&e.path()))
            .count()
    }

    /// Delete one stored original and its shortened text; false if there was none.
    pub fn forget_one(&self, handle: &str) -> bool {
        if !valid_handle(handle) {
            return false;
        }
        let _ = std::fs::remove_file(self.dir.join(format!("{handle}.shown.txt")));
        let _ = std::fs::remove_file(self.dir.join(format!("{handle}.exp")));
        std::fs::remove_file(self.dir.join(format!("{handle}.txt"))).is_ok()
    }

    /// Keep the text the agent was given in place of the original `handle` (`<handle>.shown.txt`, removed with it),
    /// so `pithio show` and `pithio audit` can put the two side by side. The latest shortening of an original wins. A
    /// shortened text that looks like it holds a secret (a view that kept its secret lines) is not kept.
    pub fn put_shown(&self, handle: &str, shown: &str) {
        if !self.keep || !valid_handle(handle) || !self.dir.join(format!("{handle}.txt")).exists()
            || crate::safety::sensitive(shown).is_some() {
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
        std::fs::read_to_string(self.dir.join(format!("{handle}.shown.txt"))).ok()
    }

    /// An answer computed over the stored original's tables: `sql` empty gives the map (tables, columns,
    /// example queries). Err with the reason (no such output, no table form, a query error that lists the columns).
    pub fn query(&self, handle: &str, sql: &str) -> Result<String, String> {
        let text = self.original(handle).ok_or_else(|| format!("no stored output {handle:?} (expired or never stored)"))?;
        let frames = crate::frame::frames_for(&text)?;
        if sql.trim().is_empty() {
            return Ok(crate::frame::describe(&frames, handle, RECOVERY_CHARS));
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
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<_> = entries.flatten().filter(|e| is_original(&e.path())).filter_map(|e| {
            let m = e.metadata().ok()?;
            let handle = e.path().file_stem()?.to_string_lossy().into_owned();
            Some((handle, m.len(), m.modified().ok()?))
        }).collect();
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
                Ok(_) => {
                    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
                        + self.retention_secs as u64;
                    let _ = std::fs::write(self.dir.join(format!("{h}.exp")), until.to_string());
                }
                Err(err) if err.error.kind() != ErrorKind::AlreadyExists => return Err(err.error),
                Err(_) => {}
            }
        }
        Ok(h)
    }

    fn original(&self, handle: &str) -> Option<String> {
        if !valid_handle(handle) {
            return None;
        }
        std::fs::read_to_string(self.dir.join(format!("{handle}.txt"))).ok()
    }

    /// Search lists within JSON envelopes. Stop at each list so an embedded
    /// reference in a record cannot accidentally answer for another record.
    pub fn lookup(&self, handle: &str, key: &str, value: &str, field: &[&str]) -> Result<String, &'static str> {
        self.lookup_in(handle, None, key, value, field)
    }

    /// As `lookup`, but only in the list at `path` (`$.items[2].captions`) when one is given: records inside a list
    /// that is itself inside a record are not searched otherwise.
    pub fn lookup_in(&self, handle: &str, path: Option<&str>, key: &str, value: &str, field: &[&str])
                     -> Result<String, &'static str> {
        let text = self.original(handle).ok_or("unknown or expired handle")?;
        let root = json::loads(&text).map_err(|_| "record lookup needs a JSON original")?;
        let scoped;
        let start = match path {
            Some(p) => {
                scoped = Val::List(list_at(&root, p).ok_or("no list at that path")?.clone());
                &scoped
            }
            None => &root,
        };
        let mut pending = vec![start];
        let mut found = None;
        while let Some(node) = pending.pop() {
            match node {
                Val::Dict(envelope) => pending.extend(envelope.values()),
                Val::List(rows) => {
                    for row in rows {
                        let id = row.as_dict().and_then(|r| r.get(key));
                        if matches!(id, Some(Val::Str(s) | Val::Int(s)) if s == value) {
                            if found.is_some() {
                                return Err("multiple matching records");
                            }
                            found = Some(row);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut selected = found.ok_or("no matching record")?;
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
            Some(text) => Ok(format!("{text}\n[pithio: long values shortened to fit {RECOVERY_CHARS} characters; \
add --field NAME (repeatable, list positions as numbers) for one value in full]")),
            None => Err("field exceeds 8192 characters; select a smaller field or use line recovery"),
        }
    }

    /// Item number `k` (1 = the first) of the original's main record list: its largest list of objects, the one a
    /// shortened view counts and caps. `field` selects one value inside it, as in `lookup`.
    pub fn item(&self, handle: &str, k: usize, field: &[&str]) -> Result<String, &'static str> {
        self.item_in(handle, None, k, field)
    }

    /// As `item`, in the list at `path` (`$.result.results[0].tags`) instead of the main list when one is given.
    pub fn item_in(&self, handle: &str, list: Option<&str>, k: usize, field: &[&str]) -> Result<String, &'static str> {
        let text = self.original(handle).ok_or("unknown or expired handle")?;
        let root = json::loads(&text).map_err(|_| "item lookup needs a JSON original")?;
        let (path, rows) = match list {
            Some(p) => (p.to_string(), list_at(&root, p).ok_or("no list at that path")?),
            None => main_list(&root).ok_or("no list of records in this original")?,
        };
        if k == 0 || k > rows.len() {
            return Err("no item with that number (1 = the first item)");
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
        Ok(format!("{head}\n{short}\n[pithio: long values shortened to fit {RECOVERY_CHARS} characters; add --field NAME \
(repeatable, list positions as numbers) for one value in full]"))
    }

    /// Lines containing `query` (case-insensitive), numbered; a table's header line comes first.
    pub fn search(&self, handle: &str, query: &str) -> Result<String, &'static str> {
        const LIMIT: usize = 50;
        const MAX_CHARS: usize = 8000;
        let text = self.original(handle).ok_or("unknown or expired handle")?;
        if crate::text::strip(query).is_empty() {
            return Err("search text is empty");
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<&str> = text.split('\n').collect();
        let q = query.to_lowercase();
        let mut needles = vec![q.clone()];
        let mut hits: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].to_lowercase().contains(&q)).collect();
        if hits.is_empty() {
            let parts: Vec<String> = q.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
            if parts.len() > 1 {
                hits = (0..lines.len()).filter(|&i| {
                    let l = lines[i].to_lowercase();
                    parts.iter().any(|p| l.contains(p.as_str()))
                }).collect();
                needles = parts;
            }
        }
        if hits.is_empty() {
            if crate::detect::detect(&text) == "html" {
                if let Some(md) = crate::html::main_content_markdown(&text, true) {
                    let page: Vec<&str> = md.lines().collect();
                    let found: Vec<String> = page.iter().enumerate()
                        .filter(|(_, l)| l.to_lowercase().contains(&q)).take(LIMIT)
                        .map(|(i, l)| format!("{}: {}", i + 1, excerpt(l, &q))).collect();
                    if !found.is_empty() {
                        let n = found.len();
                        return Ok(format!("{}\n[{n} line{} of the page text match \"{query}\" (line numbers of the page \
text, not of the stored HTML)]", found.join("\n"), if n == 1 { "" } else { "s" }));
                    }
                }
            }
            return Ok(format!("[no line of {} matches \"{query}\"]", lines.len()));
        }
        if hits.iter().any(|&i| lines[i].chars().count() > MAX_CHARS) {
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
        let (mut size, mut shown) = (0usize, 0usize);
        for &i in &hits {
            let low = lines[i].to_lowercase();
            let needle = needles.iter().find(|n| low.contains(n.as_str())).unwrap_or(&q);
            let row = format!("{}: {}", i + 1, excerpt(lines[i], needle));
            let n = row.chars().count();
            if shown >= LIMIT || (shown > 0 && size + n > MAX_CHARS) {
                break;
            }
            out.push(row);
            size += n;
            shown += 1;
        }
        let mut tail = format!("[{} of {} lines match \"{query}\"", hits.len(), lines.len());
        tail += &if shown == hits.len() { "]".to_string() } else { format!("; showing the first {shown}; search for something more specific]") };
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
        n
    }

    pub fn about(&self, handle: &str, focus: &str) -> Result<String, &'static str> {
        let text = self.original(handle).ok_or("unknown or expired handle")?;
        if crate::text::strip(focus).is_empty() {
            return Err("the --about text is empty");
        }
        let text = if crate::detect::detect(&text) == "html" {
            crate::html::main_content_markdown(&text, true).unwrap_or(text)
        } else {
            text
        };
        Ok(crate::prose::matching(&text, focus, &self.shown(handle).unwrap_or_default(), ABOUT_TOKENS))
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
            return Some(format!("{head}\n[line {start} of {} is {} characters; the first {PAGE_CHARS} are shown. For the rest, \
search it, fetch one item or record, or query it{next}]", lines.len(), size - 1));
        }
        Some(format!("{}\n[lines {start}-{end} of {}{next}]", chunk.join("\n"), lines.len()))
    }
}

/// The retention setting (`settings.retention_days` in `config.json` next to the store: 1, 7 or 30 days; 1 otherwise).
pub fn retention_days(root: &Path) -> u64 {
    let days = std::fs::read_to_string(root.join("config.json")).ok()
        .and_then(|t| crate::json::loads(&t).ok())
        .and_then(|v| v.as_dict().and_then(|d| d.get("settings").cloned()))
        .and_then(|s| s.as_dict().and_then(|d| d.get("retention_days").cloned()))
        .and_then(|d| match &d { crate::json::Val::Int(n) => n.parse::<u64>().ok(), _ => None });
    days.filter(|d| [1, 7, 30].contains(d)).unwrap_or(1)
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
            let n = match v { Val::List(i) => i.len(), Val::Dict(d) => d.len(), _ => 0 };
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
    let Some((first, rest)) = path.split_first() else { *v = with; return };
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
        let (size, path) = all.into_iter().filter(|(s, _)| *s > 40).max_by_key(|(s, p)| (*s, std::cmp::Reverse(p.len())))?;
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
    out.push(format!("[{total} record{} match; showing {shown}{}; long values shortened, `--record KEY VALUE` returns one \
record]", if total == 1 { "" } else { "s" }, if shown < total { ", search for something more specific" } else { "" }));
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
    format!("{}{body}{} [line of {n} characters; window around the match]", if start > 0 { "..." } else { "" },
            if end < n { "..." } else { "" })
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
    match node { Val::List(l) => Some(l), _ => None }
}

fn main_list(root: &Val) -> Option<(String, &Vec<Val>)> {
    let mut best: Option<(String, &Vec<Val>)> = None;
    let mut stack: Vec<(String, &Val, usize)> = vec![("$".to_string(), root, 0)];
    while let Some((path, node, depth)) = stack.pop() {
        if depth > SHORTEN_DEPTH {
            continue;
        }
        match node {
            Val::List(items) => {
                let records = items.iter().filter(|x| matches!(x, Val::Dict(_))).count();
                if records * 2 > items.len() && records > best.as_ref().map_or(0, |b| b.1.len()) {
                    best = Some((path.clone(), items));
                }
                for (i, x) in items.iter().enumerate().rev() {
                    if matches!(x, Val::List(_)) {
                        stack.push((format!("{path}[{i}]"), x, depth + 1));
                    }
                }
            }
            Val::Dict(d) => {
                for (k, x) in d.iter().rev() {
                    stack.push((format!("{path}.{k}"), x, depth + 1));
                }
            }
            _ => {}
        }
    }
    best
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
        std::fs::File::options().write(true).open(dir.path().join("originals").join(".cleanup")).unwrap()
            .set_modified(day_ago).unwrap();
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
        assert!(next > 1 && next < 200 && page.contains(&format!("{:04} ", next - 2)) && !page.contains(&format!("{:04} ", next - 1)));
        assert!(store.get(&h, next, 200).unwrap().starts_with(&format!("{:04} ", next - 1)));
        let h2 = store.put(&big_records().replace('\n', "")).unwrap();
        let one = store.get(&h2, 1, 200).unwrap();
        assert!(one.chars().count() <= PAGE_CHARS + 300 && one.contains("the first 20000 are shown") && one.contains("query it"), "{}", &one[one.len() - 300..]);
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
        let tags: Vec<String> = (1..=9).map(|i| format!("{{\"name\":\"t{i}\",\"display_name\":\"Tag {i}\"}}")).collect();
        let rows: Vec<String> = (0..20).map(|i| format!("{{\"id\":\"r{i}\",\"title\":\"Row {i}\"}}")).collect();
        let text = format!("{{\"result\":{{\"results\":[{{\"id\":\"d0\",\"tags\":[{}]}}],\"all\":[{}]}}}}", tags.join(","), rows.join(","));
        let h = store.put(&text).unwrap();
        assert!(store.item(&h, 7, &["title"]).unwrap().contains("Row 6"), "without a path: the main list");
        let r = store.item_in(&h, Some("$.result.results[0].tags"), 7, &["display_name"]).unwrap();
        assert!(r.contains("\"Tag 7\"") && r.starts_with("[item 7 of 9 in $.result.results[0].tags]"), "{r}");
        assert_eq!(store.lookup_in(&h, Some("$.result.results[0].tags"), "name", "t3", &["display_name"]).unwrap(), "\"Tag 3\"");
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
    fn about_skips_what_the_view_showed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let doc: String = (0..20).map(|i| format!("Note {i}: the pump {i} was serviced on schedule.

")).collect::<String>()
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
        assert_eq!(store.item(&h, 3, &["author"]).unwrap(), "[item 3 of 3 in $.hits]
\"a3\"");
        assert!(store.item(&h, 4, &[]).is_err() && store.item(&h, 0, &[]).is_err());
        let h2 = store.put(r#"[{"page": 1}, [{"v": 10}, {"v": 20}]]"#).unwrap();
        assert!(store.item(&h2, 2, &[]).unwrap().starts_with("[item 2 of 2 in $[1]]"));
    }

    #[test]
    fn each_original_keeps_the_retention_it_was_stored_with() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let first = Store::new(dir.path()).unwrap().put("stored under the default").unwrap();
        std::fs::write(dir.path().join("config.json"), r#"{"settings": {"retention_days": 7}}"#).unwrap();
        assert_eq!(super::retention_days(dir.path()), 7);
        let store = Store::new(dir.path()).unwrap();
        let second = store.put("stored after the change").unwrap();
        let day = |h: &str| (store.expires(h).unwrap() - now + 60) / 86400;
        assert_eq!((day(&first), day(&second)), (1, 7));
        std::fs::write(dir.path().join("originals").join(format!("{first}.exp")), now.saturating_sub(1).to_string()).unwrap();
        assert_eq!(store.cleanup(), 1);
        assert!(store.original_text(&first).is_none() && store.original_text(&second).is_some());
        std::fs::write(dir.path().join("config.json"), r#"{"settings": {"retention_days": 5}}"#).unwrap();
        assert_eq!(super::retention_days(dir.path()), 1);
    }

    #[test]
    fn shortening_is_bounded_on_deep_input() {
        let deep = format!("{}{}{}", "[".repeat(900), "\"x\", ".repeat(50), "]".repeat(900)).replace(", ]", "]");
        let v = json::loads(&deep).unwrap();
        let _ = fit(&v, 200);
        let _ = matching_records(&v, "x");
    }
}
