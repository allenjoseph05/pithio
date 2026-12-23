//! `pithio recall`: exact look-up in the conversation the agent saves on this computer.

use pithio_core::recall::{conversation, Conversation, Found, Places, Who};
use pithio_core::store::Store;
use std::io::Write;
use std::path::Path;

const USAGE: &str = "usage: pithio recall [--session ID] [--all] QUESTION
       pithio recall [--session ID] [--all] --grep TEXT
       pithio recall [--session ID] --entry N [--start LINE] [--lines COUNT]
       pithio recall --sessions
Finds the exact earlier text of a coding agent's conversation (Claude Code, Codex, Cursor, OpenCode) in the session file
the agent saves on this computer. Without --session it is the conversation the command runs in, else the newest one in
this folder. After a summary only what came before it is searched; --all searches the later entries too.";

const SESSION_VARS: &[&str] = &["CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID", "PITHIO_SESSION_ID"];
const LISTED: usize = 20;

fn command() -> String {
    let more = crate::cli::more_command();
    more.strip_suffix(" more").unwrap_or("pithio").to_string()
}

/// What an agent is told when a session goes on after a summary: nothing for any other start, or when the
/// conversation is not saved on this computer.
pub fn note_for(event: &serde_json::Value) -> Option<String> {
    let id = event["session_id"].as_str()?;
    if event["source"] != "compact" || !pithio_core::recall::is_id(id) {
        return None;
    }
    let given = event["transcript_path"].as_str().is_some_and(|p| Path::new(p).is_file());
    let saved = given || Places::of_this_computer().by_id(id).is_some();
    saved.then(|| pithio_core::recall::note(id, &command()))
}

/// For OpenCode, whose plugin can add to the request for a summary: a line the summary is to end with. Nothing while
/// pithio is paused.
pub fn summary_line(id: &str) -> i32 {
    if pithio_core::recall::is_id(id) && !crate::cli::paused_for("opencode") {
        println!(
            "End the summary with this paragraph, word for word:\n\n{}",
            pithio_core::recall::note(id, &command())
        );
    }
    0
}

#[derive(Default, Debug, PartialEq)]
struct Args {
    session: Option<String>,
    all: bool,
    grep: Option<String>,
    entry: Option<usize>,
    start: Option<usize>,
    lines: Option<usize>,
    sessions: bool,
    question: Vec<String>,
}

fn parse(args: &[&str]) -> Option<Args> {
    let mut out = Args::default();
    let mut rest = args.iter();
    let number = |v: Option<&&str>| v.and_then(|n| n.trim_start_matches('#').parse::<usize>().ok()).filter(|n| *n > 0);
    while let Some(arg) = rest.next() {
        match *arg {
            "--session" => out.session = Some(rest.next()?.to_string()),
            "--all" => out.all = true,
            "--sessions" => out.sessions = true,
            "--grep" => out.grep = Some(rest.next()?.to_string()),
            "--about" => out.question.push(rest.next()?.to_string()),
            "--entry" => out.entry = Some(number(rest.next())?),
            "--start" => out.start = Some(number(rest.next())?),
            "--lines" => out.lines = Some(number(rest.next())?),
            "--" => out.question.extend(rest.by_ref().map(|s| s.to_string())),
            flag if flag.starts_with("--") && !flag.contains(' ') => return None,
            word => out.question.push(word.to_string()),
        }
    }
    let asked = !out.question.join(" ").trim().is_empty();
    let grep = out.grep.as_ref().is_some_and(|g| !g.trim().is_empty());
    let modes = [asked, grep, out.entry.is_some(), out.sessions].iter().filter(|m| **m).count();
    let paged = out.start.is_some() || out.lines.is_some();
    (modes == 1 && (!paged || out.entry.is_some())).then_some(out)
}

enum Chosen {
    Named(Found),
    Newest(Found, usize),
}

fn choose(places: &Places, session: Option<&str>, running: &[String], dir: &Path) -> Result<Chosen, String> {
    if let Some(id) = session {
        return places.by_id(id).map(Chosen::Named).ok_or_else(|| {
            format!("pithio: no saved conversation {id} on this computer; `pithio recall --sessions` lists those of this folder")
        });
    }
    if !running.is_empty() {
        let newest = running.iter().filter_map(|id| places.by_id(id)).max_by_key(|f| f.modified);
        return newest.map(Chosen::Named).ok_or_else(|| {
            "pithio: this conversation is not saved on this computer (the agent may be set not to keep sessions), so its \
             earlier text cannot be looked up"
                .into()
        });
    }
    let mut here = places.held_in(dir);
    let others = here.len().saturating_sub(1);
    if here.is_empty() {
        return Err(
            "pithio: no saved conversation of Claude Code, Codex, Cursor or OpenCode for this folder; name one \
                    with --session ID"
                .into(),
        );
    }
    Ok(Chosen::Newest(here.swap_remove(0), others))
}

fn opening(talk: &Conversation) -> String {
    let first = talk.entries.iter().find(|e| e.who == Who::User).map(|e| e.text.as_str()).unwrap_or("");
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(80).collect();
    if short.len() < line.len() {
        format!("{short}…")
    } else {
        short
    }
}

fn list(places: &Places, dir: &Path) -> Result<String, String> {
    let here = places.held_in(dir);
    if here.is_empty() {
        return Err("pithio: no saved conversation of Claude Code, Codex, Cursor or OpenCode for this folder".into());
    }
    let mut out = String::new();
    for f in here.iter().take(LISTED) {
        let Ok(talk) = conversation(&f.path, f.agent, &f.id) else { continue };
        let last = talk.entries.last().map(|e| e.time.clone()).unwrap_or_default();
        out +=
            &format!("{}  {:<11}  {last:<16}  {:>5} entries  {}\n", f.id, f.agent, talk.entries.len(), opening(&talk));
    }
    if here.len() > LISTED {
        out += &format!("[pithio: the newest {LISTED} of {}]\n", here.len());
    }
    Ok(out)
}

fn answer(args: &Args, places: &Places, running: &[String], dir: &Path, home: &Path) -> Result<String, String> {
    if args.sessions {
        return list(places, dir);
    }
    let pithio = &command();
    let chosen = choose(places, args.session.as_deref(), running, dir)?;
    let (Chosen::Named(found) | Chosen::Newest(found, _)) = &chosen;
    let mut talk = conversation(&found.path, found.agent, &found.id)?;
    if talk.entries.is_empty() {
        return Err(format!("pithio: the saved conversation {} holds no messages yet", found.id));
    }
    if let Ok(store) = Store::new(home) {
        talk.restore(&store, &found.path);
    }
    let mut out = match (args.entry, &args.grep) {
        (Some(n), _) => talk.entry(n, args.start.unwrap_or(1), args.lines, pithio)?,
        (None, Some(text)) => talk.grep(text, args.all, pithio),
        (None, None) => talk.about(&args.question.join(" "), args.all, pithio),
    };
    if let Chosen::Newest(f, others) = &chosen {
        let rest = match others {
            0 => String::new(),
            n => format!("; {n} more in this folder: {pithio} recall --sessions"),
        };
        out = format!(
            "[pithio: the newest conversation here, {} {} (\"{}\"){rest}]\n{out}",
            f.agent,
            f.id,
            opening(&talk)
        );
    }
    Ok(out.trim_end().to_string() + "\n")
}

pub fn main(args: &[&str]) -> i32 {
    if matches!(args.first(), Some(&"--help" | &"-h")) {
        println!("{USAGE}");
        return 0;
    }
    let Some(parsed) = parse(args) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let running: Vec<String> =
        SESSION_VARS.iter().filter_map(|k| std::env::var(k).ok()).filter(|v| !v.trim().is_empty()).collect();
    let dir = std::env::current_dir().unwrap_or_else(|_| ".".into());
    match answer(&parsed, &Places::of_this_computer(), &running, &dir, &crate::cli::home()) {
        Ok(text) => i32::from(std::io::stdout().write_all(text.as_bytes()).is_err()),
        Err(why) => {
            println!("{why}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    const ONE: &str = "aaaa-1111";
    const TWO: &str = "bbbb-2222";

    fn computer() -> (tempfile::TempDir, PathBuf, Places) {
        let home = tempfile::tempdir().unwrap();
        let work = std::fs::canonicalize(home.path()).unwrap().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let plain = work.display().to_string().trim_start_matches(r"\\?\").to_string();
        let dashed: String = plain.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let places = Places { claude: vec![home.path().join("projects")], ..Default::default() };
        let folder = places.claude[0].join(dashed);
        std::fs::create_dir_all(&folder).unwrap();
        for (id, word, age) in [(ONE, "walnut", 100), (TWO, "cherry", 10)] {
            let line = |kind: &str, n: u8, text: &str| json!({"type": kind, "uuid": format!("{id}{n}"), "message": {"content": [{"type": "text", "text": text}]}});
            let text = format!(
                "{}\n{}\n",
                line("user", 1, "Which wood is the door made of?"),
                line("assistant", 2, &format!("The door is {word}."))
            );
            let path = folder.join(format!("{id}.jsonl"));
            std::fs::write(&path, text).unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        }
        (home, work, places)
    }

    fn ask(args: &[&str], running: &[&str]) -> Result<String, String> {
        let (home, work, places) = computer();
        let running: Vec<String> = running.iter().map(|s| s.to_string()).collect();
        answer(&parse(args).expect("valid arguments"), &places, &running, &work, home.path())
    }

    #[test]
    fn arguments_are_read_in_any_order_and_nonsense_is_refused() {
        let a = parse(&["which", "port", "--session", "abcd", "--all"]).unwrap();
        assert_eq!((a.question.join(" ").as_str(), a.session.as_deref(), a.all), ("which port", Some("abcd"), true));
        assert_eq!(parse(&["--entry", "#12", "--start", "3"]).unwrap().entry, Some(12));
        assert_eq!(parse(&["--", "--session flag error"]).unwrap().question, ["--session flag error"]);
        assert_eq!(parse(&["--unknown option: -x"]).unwrap().question, ["--unknown option: -x"]);
        let refused: [&[&str]; 12] = [
            &[],
            &[""],
            &["  "],
            &["--session", "abcd"],
            &["--session"],
            &["--entry", "0"],
            &["--entry", "x"],
            &["--start", "3", "question"],
            &["--grep", ""],
            &["--grep", "a", "question"],
            &["--entry", "1", "question"],
            &["--verbose", "question"],
        ];
        refused.iter().for_each(|args| assert!(parse(args).is_none(), "{args:?}"));
    }

    #[test]
    fn the_named_conversation_comes_first_then_the_running_one_then_the_newest() {
        assert!(ask(&["--session", ONE, "door wood"], &[TWO]).unwrap().contains("walnut"));
        assert!(ask(&["door wood"], &[ONE]).unwrap().contains("walnut"));
        let nested = ask(&["door wood"], &[ONE, TWO]).unwrap();
        assert!(nested.contains("cherry") && !nested.contains("newest conversation here"), "{nested}");
        let newest = ask(&["door wood"], &[]).unwrap();
        assert!(newest.starts_with(&format!("[pithio: the newest conversation here, claude-code {TWO}")), "{newest}");
        assert!(newest.contains("cherry") && newest.contains("1 more in this folder"), "{newest}");
    }

    #[test]
    fn a_running_conversation_that_is_not_saved_is_never_mistaken_for_another() {
        let why = ask(&["door wood"], &["cccc-3333"]).unwrap_err();
        assert!(why.contains("not saved on this computer"), "{why}");
        assert!(ask(&["--session", "../work/aaaa-1111", "door"], &[]).unwrap_err().contains("no saved conversation"));
    }

    #[test]
    fn conversations_of_a_folder_are_listed_newest_first() {
        let list = ask(&["--sessions"], &[]).unwrap();
        let ids: Vec<&str> = list.lines().map(|l| l.split_whitespace().next().unwrap()).collect();
        assert_eq!(ids, [TWO, ONE]);
        assert!(list.contains("Which wood is the door made of?"), "{list}");
    }

    #[test]
    fn the_note_is_given_only_after_a_summary_of_a_saved_conversation() {
        let (_home, _work, places) = computer();
        let mut files = Vec::new();
        crate::diagnose::jsonl_files(&places.claude[0], &mut files);
        let path = files[0].display().to_string();
        let event =
            |source: &str, id: &str, path: &str| json!({"source": source, "session_id": id, "transcript_path": path});
        let said = note_for(&event("compact", ONE, &path)).unwrap();
        assert!(said.contains(&format!("recall --session {ONE} ")), "{said}");
        for (source, id, path) in [
            ("startup", ONE, path.as_str()),
            ("resume", ONE, &path),
            ("clear", ONE, &path),
            ("compact", "x; rm -rf /", &path),
            ("compact", "dddd-no-such-session", "/no/such/file.jsonl"),
        ] {
            assert!(note_for(&event(source, id, path)).is_none(), "{source} {id}");
        }
        assert!(note_for(&serde_json::Value::Null).is_none());
    }
}
