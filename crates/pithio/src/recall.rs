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
    let pithio = crate::shell_hook::launcher().trim_end_matches(".exe");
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
