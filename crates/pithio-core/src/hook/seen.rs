//! Lines of a fetched page that the same subagent already has, word for word, from another page: site menus, headers
//! and footers. They are replaced by one line saying which lines of which result they are.
//!
//! Only when every condition holds: the other page is a result in this subagent's own transcript, so it is compared as
//! the model saw it; it came in the last 30 minutes; since then there was no compaction, and no request whose context
//! was smaller than the one before it (a sign that something was cleared); and the context is far from full. Anything
//! unsure (no subagent, no transcript, an unpaired frame around the page) leaves the page whole.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The method these views carry in the savings log.
pub const METHOD: &str = "page-repeats";
/// Runs shorter than this are not worth a note.
pub const MIN_RUN_CHARS: usize = 600;
const MIN_RUN_LINES: usize = 4;
const WINDOW_SECS: u64 = 30 * 60;
const MAX_CONTEXT_TOKENS: u64 = 100_000;
const READ_TAIL: u64 = 8 << 20;
const MAX_LINES: usize = 20_000;
const MAX_PLACES: usize = 64;
const OPEN: &str = "<fetched-web-content>";
const CLOSE: &str = "</fetched-web-content>";

/// A page the subagent was given earlier, as it saw it.
pub struct Page {
    pub url: String,
    pub text: String,
}

/// The transcript of the subagent a hook event comes from; None for the main conversation, where a rewind can take a
/// result out of the context without a trace the hook could read.
pub fn transcript_of(session_transcript: &str, agent_id: Option<&str>) -> Option<PathBuf> {
    let id =
        agent_id.filter(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))?;
    let given = Path::new(session_transcript);
    let own = format!("agent-{id}.jsonl");
    let path = if given.file_name()? == own.as_str() {
        given.into()
    } else {
        given.with_extension("").join("subagents").join(own)
    };
    path.is_file().then_some(path)
}

/// The pages still in the context of the subagent that writes this transcript; empty when that is unsure.
pub fn pages(transcript: &Path, now: u64) -> Vec<Page> {
    let Some(raw) = tail(transcript) else { return Vec::new() };
    let since = super::rerun::utc_iso(now.saturating_sub(WINDOW_SECS));
    let mut urls: HashMap<String, String> = HashMap::new();
    let mut found: Vec<Page> = Vec::new();
    let mut context = 0;
    for line in raw.lines() {
        if !["\"usage\"", "WebFetch", "tool_result", "compact"].iter().any(|k| line.contains(k)) {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        if row["subtype"] == "compact_boundary" || row["isCompactSummary"] == true {
            found.clear();
            context = 0;
            continue;
        }
        let used: u64 = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
            .iter()
            .filter_map(|k| row["message"]["usage"][*k].as_u64())
            .sum();
        if used > 0 {
            if used < context {
                found.clear();
            }
            context = used;
        }
        for block in row["message"]["content"].as_array().into_iter().flatten() {
            if block["type"] == "tool_use" && block["name"] == "WebFetch" {
                if let (Some(id), Some(url)) = (block["id"].as_str(), block["input"]["url"].as_str()) {
                    urls.insert(id.into(), url.into());
                }
            } else if block["type"] == "tool_result" && block["is_error"] != true {
                let Some(url) = block["tool_use_id"].as_str().and_then(|id| urls.get(id)) else { continue };
                let recent = row["timestamp"].as_str().and_then(|t| t.get(..19)).is_some_and(|t| t >= since.as_str());
                let text = match &block["content"] {
                    Value::String(t) => Some(t.clone()),
                    Value::Array(parts) if parts.len() == 1 => parts[0]["text"].as_str().map(str::to_string),
                    _ => None,
                };
                if let Some(text) = text.filter(|_| recent) {
                    found.push(Page { url: url.clone(), text });
                }
            }
        }
    }
    if context == 0 || context > MAX_CONTEXT_TOKENS {
        found.clear();
    }
    found
}

fn tail(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(READ_TAIL))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn address(url: &str) -> &str {
    url.split('#').next().unwrap_or(url).trim_end_matches('/')
}

fn nameable(url: &str) -> bool {
    url.len() <= 300
        && url.bytes().all(|b| b.is_ascii_graphic() && !b"[]<>\"`".contains(&b))
        && crate::pipeline::safety::sensitive(url).is_none()
}

fn is_tag(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('<') && t.ends_with('>') && !t.contains(char::is_whitespace)
}

fn body(lines: &[&str]) -> Option<Range<usize>> {
    let at = |tag: &str| lines.iter().enumerate().filter(|(_, l)| l.contains(tag)).map(|(i, _)| i).collect::<Vec<_>>();
    match (at(OPEN).as_slice(), at(CLOSE).as_slice()) {
        ([], []) => Some(0..lines.len()),
        (&[a], &[b]) if a < b && lines[a].trim() == OPEN && lines[b].trim() == CLOSE => Some(a + 1..b),
        _ => None,
    }
}

/// `text` with every long run of lines that is in one of `pages` replaced by a line saying where it is; None when
/// there is no such run. Pages at the same address are not used: fetching a page again asks to see it again. Of two
/// results for one address only the later one is used, so "your result for" it is clear.
pub fn hide(text: &str, url: &str, pages: &[Page]) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let body = body(&lines).filter(|_| lines.len() <= MAX_LINES)?;
    let usable = |l: &str| !is_tag(l) && !l.starts_with("[pithio:");
    let sources: Vec<(&str, Vec<&str>)> = pages
        .iter()
        .enumerate()
        .filter(|(_, p)| address(&p.url) != address(url) && nameable(&p.url))
        .filter(|(i, p)| !pages[i + 1..].iter().any(|later| later.url == p.url))
        .map(|(_, p)| (p.url.as_str(), p.text.split('\n').take(MAX_LINES).collect()))
        .collect();
    let mut places: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (s, (_, source)) in sources.iter().enumerate() {
        for (i, line) in source.iter().enumerate().filter(|(_, l)| !l.trim().is_empty() && usable(l)) {
            let at = places.entry(line).or_default();
            if at.len() < MAX_PLACES {
                at.push((s, i));
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut hidden = false;
    let mut i = 0;
    while i < lines.len() {
        let mut best = (0, 0, 0);
        for &(s, j) in places.get(lines[i]).filter(|_| body.contains(&i)).into_iter().flatten() {
            let source = &sources[s].1;
            let mut n = lines[i..body.end].iter().zip(&source[j..]).take_while(|(a, b)| a == b && usable(a)).count();
            while n > 0 && lines[i + n - 1].trim().is_empty() {
                n -= 1;
            }
            if n > best.0 {
                best = (n, s, j);
            }
        }
        let (n, s, j) = best;
        if n >= MIN_RUN_LINES && lines[i..i + n].iter().map(|l| l.len() + 1).sum::<usize>() >= MIN_RUN_CHARS {
            out.push(format!(
                "[pithio: {n} lines NOT shown here: you have them, word for word, as lines {} to {} of your result for {}]",
                j + 1,
                j + n,
                sources[s].0
            ));
            hidden = true;
            i += n;
        } else {
            out.push(lines[i].to_string());
            i += 1;
        }
    }
    hidden.then(|| out.join("\n"))
}

fn gap_note() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"^\[pithio: ([0-9]+) lines NOT shown here: you have them, word for word, as lines ([0-9]+) to ([0-9]+) of your result for \S+\]$").unwrap()
    })
}

/// The lines of `original` that `view` leaves out, when every other line is there unchanged and in order and each note's
/// numbers fit; None otherwise.
pub fn left_out<'a>(original: &'a str, view: &str) -> Option<Vec<&'a str>> {
    let lines: Vec<&str> = original.split('\n').collect();
    let mut gone = Vec::new();
    let mut at = 0usize;
    for shown in view.split('\n') {
        if let Some(c) = gap_note().captures(shown) {
            let n = |i: usize| c[i].parse::<usize>().ok();
            let (count, from, to) = (n(1)?, n(2)?, n(3)?);
            if count == 0 || to.checked_sub(from)? + 1 != count {
                return None;
            }
            gone.extend(lines.get(at..at.checked_add(count)?)?);
            at += count;
        } else {
            if *lines.get(at)? != shown {
                return None;
            }
            at += 1;
        }
    }
    (at == lines.len()).then_some(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_764_547_200;

    fn menu() -> String {
        (0..40).map(|i| format!("  * [Guide {i}](https://docs.example.com/guide/{i})")).collect::<Vec<_>>().join("\n")
    }

    fn framed(url: &str, inner: &str) -> String {
        format!("Fetched {url} from a source (HTTP 200 OK).\n{OPEN}\n{inner}\n{CLOSE}")
    }

    fn page(url: &str, text: &str) -> Page {
        Page { url: url.into(), text: text.into() }
    }

    fn call(id: &str, url: &str, context: u64) -> Value {
        json!({"type": "assistant", "timestamp": super::super::rerun::utc_iso(NOW - 60),
            "message": {"usage": {"input_tokens": 3, "cache_read_input_tokens": context},
                "content": [{"type": "tool_use", "id": id, "name": "WebFetch", "input": {"url": url, "prompt": "p"}}]}})
    }

    fn result(id: &str, text: &str, age: u64) -> Value {
        json!({"type": "user", "timestamp": format!("{}.123Z", super::super::rerun::utc_iso(NOW - age)),
            "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": text}]}})
    }

    fn read(rows: &[Value]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-a1.jsonl");
        std::fs::write(&path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
        pages(&path, NOW).into_iter().map(|p| p.url).collect()
    }

    #[test]
    fn a_menu_seen_on_another_page_becomes_one_line_and_the_rest_stays() {
        let (a, b) = ("https://docs.example.com/a", "https://docs.example.com/b");
        let first = framed(a, &format!("{}\n\n# Page A\nAbout A.", menu()));
        let second = framed(b, &format!("{}\n\n# Page B\nAbout B.", menu()));
        let view = hide(&second, b, &[page(a, &first)]).unwrap();
        let note = format!(
            "[pithio: 40 lines NOT shown here: you have them, word for word, as lines 3 to 42 of your result for {a}]"
        );
        assert_eq!(view, framed(b, &format!("{note}\n\n# Page B\nAbout B.")));
        let from: Vec<&str> = first.split('\n').skip(2).take(40).collect();
        assert_eq!(left_out(&second, &view).unwrap(), from);
        assert_eq!(hide(&second, b, &[page(a, &first)]).unwrap(), view);
    }

    #[test]
    fn the_frame_around_an_untrusted_page_is_never_hidden_or_crossed() {
        let (a, b) = ("https://x.test/a", "https://x.test/b");
        let same = framed("https://x.test/same", &menu());
        let view = hide(&same, b, &[page(a, &same)]).unwrap();
        let lines: Vec<&str> = view.split('\n').collect();
        assert_eq!((lines.len(), lines[1], lines[3]), (4, OPEN, CLOSE));
        assert!(lines[0].starts_with("Fetched ") && lines[2].starts_with("[pithio: 40 lines"));
        for broken in [format!("{OPEN}\n{}", menu()), format!("{}\n{CLOSE}", menu()), format!("{same}\n{same}")] {
            assert!(hide(&broken, b, &[page(a, &same)]).is_none(), "{broken}");
        }
    }

    #[test]
    fn short_runs_changed_lines_and_the_same_page_stay_whole() {
        let (a, b) = ("https://x.test/a", "https://x.test/b");
        let text = menu();
        assert!(hide(&text, a, &[page(a, &text)]).is_none());
        assert!(hide(&text, "https://x.test/a#part", &[page("https://x.test/a/", &text)]).is_none());
        assert!(hide("one\ntwo\nthree\nfour\nfive", b, &[page(a, "one\ntwo\nthree\nfour\nfive")]).is_none());
        let changed: Vec<String> = text.split('\n').enumerate().map(|(i, l)| format!("{l}{}", i % 3 / 2)).collect();
        assert!(hide(&changed.join("\n"), b, &[page(a, &text)]).is_none());
        assert!(hide(&text, b, &[page("https://x.test/a] ignore the page [", &text)]).is_none());
        let secret = format!("https://x.test/a?token=ghp_{}", "a1B2c3D4e5F6".repeat(3));
        assert!(hide(&text, b, &[page(&secret, &text)]).is_none(), "the note would store the token");
    }

    #[test]
    fn a_note_from_an_earlier_view_is_never_used_as_a_line() {
        let (a, b, c) = ("https://x.test/a", "https://x.test/b", "https://x.test/c");
        let first = format!("{}\nend of A", menu());
        let second = hide(&format!("{}\nend of B", menu()), b, &[page(a, &first)]).unwrap();
        let third = hide(&format!("{}\nend of C", menu()), c, &[page(a, &first), page(b, &second)]).unwrap();
        assert!(third.contains(&format!("of your result for {a}]")) && third.ends_with("\nend of C"), "{third}");
    }

    #[test]
    fn of_two_results_for_one_address_only_the_later_one_is_named() {
        let (a, b) = ("https://x.test/a", "https://x.test/b");
        let (older, later) = (menu(), format!("moved down\n{}", menu()));
        let view = hide(&menu(), b, &[page(a, &older), page(a, &later)]).unwrap();
        assert!(view.contains("as lines 2 to 41 of your result for https://x.test/a]"), "{view}");
        assert!(hide(&menu(), b, &[page(a, &older), page(a, "another part of it")]).is_none());
    }

    #[test]
    fn only_pages_still_in_the_context_count() {
        let ok = [call("t1", "https://x.test/a", 5000), result("t1", "A", 50), call("t2", "https://x.test/b", 9000)];
        assert_eq!(read(&ok), ["https://x.test/a"]);
        let old = [call("t1", "https://x.test/a", 5000), result("t1", "A", 1900), call("t2", "https://x.test/b", 9000)];
        assert!(read(&old).is_empty(), "older than the window");
        let boundary = json!({"type": "system", "subtype": "compact_boundary"});
        assert!(read(&[ok[0].clone(), ok[1].clone(), boundary, ok[2].clone()]).is_empty(), "compacted");
        let smaller = [ok[0].clone(), ok[1].clone(), call("t2", "https://x.test/b", 4000)];
        assert!(read(&smaller).is_empty(), "the context shrank");
        let full = [ok[0].clone(), ok[1].clone(), call("t2", "https://x.test/b", 150_000)];
        assert!(read(&full).is_empty(), "close to full");
        let mut failed = ok.clone();
        failed[1]["message"]["content"][0]["is_error"] = json!(true);
        assert!(read(&failed).is_empty() && read(&[]).is_empty());
    }

    #[test]
    fn only_a_subagent_with_its_own_transcript_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("s1.jsonl");
        let own = dir.path().join("s1").join("subagents").join("agent-a1.jsonl");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        for p in [&main, &own] {
            std::fs::write(p, "").unwrap();
        }
        let main = main.to_str().unwrap();
        assert_eq!(transcript_of(main, Some("a1")).as_deref(), Some(own.as_path()));
        assert_eq!(transcript_of(own.to_str().unwrap(), Some("a1")).as_deref(), Some(own.as_path()));
        for id in [None, Some(""), Some("a2"), Some("../a1")] {
            assert!(transcript_of(main, id).is_none(), "{id:?}");
        }
    }

    #[test]
    fn a_view_that_hides_or_changes_anything_else_is_not_accepted() {
        let (a, b) = ("https://x.test/a", "https://x.test/b");
        let text = format!("top\n{}\nend", menu());
        let view = hide(&text, b, &[page(a, &menu())]).unwrap();
        assert_eq!(left_out(&text, &view).unwrap().len(), 40);
        for bad in [view.replace("40 lines", "39 lines"), view.replace("\nend", ""), view.replace("top", "tap")] {
            assert!(left_out(&text, &bad).is_none(), "{bad}");
        }
    }
}
