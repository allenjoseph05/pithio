//! `pithio setup` and `pithio remove`: one way to connect pithio to any coding agent, and to disconnect it.
//!
//! - `pithio setup`: every supported agent found on this computer, for all of its projects.
//! - `pithio setup NAME [NAME ...]`: only the agents named, whether found or not.
//! - `pithio remove` / `pithio remove NAME [NAME ...]`: the same, undone.
//! - `--project DIR`: that project's own files instead of the settings for all projects.
//!
//! Agents that only read a rules file inside each project (Aider, Cline, Windsurf and others) have no setting for all
//! projects: naming one writes its rules file in the current folder, or in `--project DIR`.

use crate::shell_hook::{self, Agent};
use crate::{cli, hook_agents, plugins};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Via {
    Claude,
    Shell(Agent),
    Hook,
    Plugin,
    Rules,
    Antigravity,
}

pub struct Spec {
    pub id: &'static str,
    pub name: &'static str,
    pub via: Via,
    dirs: &'static [&'static str],
    bins: &'static [&'static str],
}

const fn spec(
    id: &'static str,
    name: &'static str,
    via: Via,
    dirs: &'static [&'static str],
    bins: &'static [&'static str],
) -> Spec {
    Spec { id, name, via, dirs, bins }
}

/// Every agent pithio can be connected to, in the order they are listed.
pub const SPECS: &[Spec] = &[
    spec("claude-code", "Claude Code", Via::Claude, &[".claude"], &["claude"]),
    spec("codex", "Codex", Via::Shell(Agent::Codex), &[".codex"], &["codex"]),
    spec("cursor", "Cursor", Via::Shell(Agent::Cursor), &[".cursor"], &["cursor-agent", "cursor"]),
    spec("copilot", "GitHub Copilot CLI", Via::Shell(Agent::Copilot), &[".copilot"], &["copilot"]),
    spec("gemini", "Gemini CLI", Via::Shell(Agent::Gemini), &[".gemini"], &["gemini"]),
    spec("droid", "Factory Droid", Via::Hook, &[".factory"], &["droid"]),
    spec("devin", "Devin CLI", Via::Hook, &[], &["devin"]),
    spec("vibe", "Mistral Vibe", Via::Hook, &[".vibe"], &["vibe"]),
    spec("pi", "Pi", Via::Plugin, &[".pi"], &["pi"]),
    spec("omp", "Oh My Pi", Via::Plugin, &[".omp"], &["omp"]),
    spec("opencode", "OpenCode", Via::Plugin, &[".config/opencode"], &["opencode"]),
    spec("hermes", "Hermes Agent", Via::Plugin, &[".hermes"], &["hermes"]),
    spec("antigravity", "Antigravity", Via::Antigravity, &[".gemini/antigravity-cli", ".gemini/config"], &["agy"]),
    spec("aider", "Aider", Via::Rules, &[], &[]),
    spec("cline", "Cline", Via::Rules, &[], &[]),
    spec("continue", "Continue", Via::Rules, &[], &[]),
    spec("goose", "Goose", Via::Rules, &[], &[]),
    spec("kilocode", "Kilo Code", Via::Rules, &[], &[]),
    spec("kimi", "Kimi CLI", Via::Rules, &[], &[]),
    spec("roo", "Roo Code", Via::Rules, &[], &[]),
    spec("windsurf", "Windsurf", Via::Rules, &[], &[]),
    spec("agents-md", "any agent that reads AGENTS.md", Via::Rules, &[], &[]),
];

const ALIASES: &[(&str, &str)] = &[
    ("claude", "claude-code"),
    ("gemini-cli", "gemini"),
    ("copilot-cli", "copilot"),
    ("factory", "droid"),
    ("kilo", "kilocode"),
];

fn usage() -> String {
    let names: Vec<&str> = SPECS.iter().map(|s| s.id).collect();
    format!(
        "usage: pithio setup [AGENT ...] [--project DIR]\n       pithio remove [AGENT ...] [--project DIR]\n\n\
             With no AGENT, setup connects every agent found on this computer and remove disconnects all of them.\n\
             Agents: {}",
        names.join(", ")
    )
}

pub fn user_home() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into()))
}

pub fn find(name: &str) -> Option<&'static Spec> {
    let id = ALIASES.iter().find(|(a, _)| *a == name).map_or(name, |(_, id)| *id);
    SPECS.iter().find(|s| s.id == id)
}

fn on_path(bin: &str) -> bool {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ".ps1"] } else { &[""] };
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| exts.iter().any(|e| d.join(format!("{bin}{e}")).is_file())))
}

/// Whether the agent looks installed: its settings folder exists or its command is on PATH.
pub fn found(s: &Spec, home: &Path) -> bool {
    s.via != Via::Rules
        && (s.dirs.iter().any(|d| home.join(d).is_dir())
            || s.bins.iter().any(|b| on_path(b))
            || (s.id == "devin" && hook_agents::user_config("devin", home).parent().is_some_and(Path::is_dir)))
}

/// The file that connects pithio to the agent: its settings for all projects, or the project's own with `project`.
pub fn file(s: &Spec, home: &Path, project: Option<&Path>) -> PathBuf {
    match (s.via, project) {
        (Via::Claude, None) => home.join(".claude").join("settings.json"),
        (Via::Claude, Some(p)) => p.join(".claude").join("settings.json"),
        (Via::Shell(a), None) => shell_hook::user_config_path(a, home),
        (Via::Shell(a), Some(p)) => shell_hook::config_path(a, p),
        (Via::Hook, None) => hook_agents::user_config(s.id, home),
        (Via::Hook, Some(p)) => hook_agents::config(s.id, p),
        (Via::Antigravity, None) => crate::antigravity::user_config(home),
        (Via::Antigravity, Some(p)) => crate::antigravity::project_config(p),
        (Via::Plugin | Via::Rules, p) => plugins::path_for(s.id, p).unwrap_or_default(),
    }
}

fn install(s: &Spec, home: &Path, project: Option<&Path>) -> Result<PathBuf, String> {
    let path = file(s, home, project);
    match s.via {
        Via::Claude => cli::claude_install(&path).map(|_| ()),
        Via::Shell(a) => shell_hook::register(a, &path, true),
        Via::Hook => hook_agents::install_at(s.id, &path),
        Via::Antigravity => crate::antigravity::register(&path),
        Via::Plugin | Via::Rules => plugins::install_at(s.id, project).map(|_| ()),
    }?;
    Ok(path)
}

fn uninstall(s: &Spec, home: &Path, project: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let path = file(s, home, project);
    let removed = match s.via {
        Via::Claude => cli::claude_remove(&path)?.is_some(),
        Via::Shell(a) => shell_hook::remove_at(a, &path, project.unwrap_or(home))?,
        Via::Hook => hook_agents::remove_at(s.id, &path)?,
        Via::Antigravity => crate::antigravity::remove(&path)?,
        Via::Plugin | Via::Rules => return plugins::remove_at(s.id, project),
    };
    Ok(removed.then_some(path))
}

/// Agents also set up in the project at `project`, besides their settings for all projects: (agent, project file).
pub fn project_copies(home: &Path, project: &Path) -> Vec<(&'static Spec, PathBuf)> {
    SPECS
        .iter()
        .filter(|s| s.via != Via::Rules && s.id != "hermes")
        .filter_map(|s| {
            let (mine, user) = (file(s, home, Some(project)), file(s, home, None));
            let same =
                std::fs::canonicalize(&mine).ok().zip(std::fs::canonicalize(&user).ok()).is_some_and(|(a, b)| a == b);
            (!same && std::fs::read_to_string(&mine).is_ok_and(|t| t.contains("pithio"))).then_some((s, mine))
        })
        .collect()
}

fn codex_approval(home: &Path) {
    let hooks = shell_hook::user_config_path(Agent::Codex, home);
    if crate::doctor::codex_trusts(&hooks) {
        println!("\n  ok    Codex has approved the pithio hook.");
        if crate::doctor::codex_approval_of(&hooks, "session_start").is_none() {
            println!(
                "  Also approve the second one, which tells Codex after a summary that the earlier conversation can be looked up:\n  \
                 in Codex type /hooks, press Enter on SessionStart, select the pithio hook and press t."
            );
        }
        return;
    }
    println!(
        "\nOne more step for Codex: Codex runs only the hooks you approve, and until then it skips pithio silently.\n  \
         1. Open Codex and type /hooks\n  \
         2. Press Enter on PreToolUse (it shows 1 under Review)\n  \
         3. Select the pithio hook (marked new or modified) and press t, then Esc\n  \
         4. Do the same under SessionStart: it tells Codex after a summary that the earlier conversation can be looked up\n\
         You approve it once; it stays approved until the hook changes."
    );
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        println!("Check later with: pithio doctor");
        return;
    }
    println!("Waiting for the approval (up to 5 minutes; Ctrl+C to skip)...");
    for _ in 0..150 {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if crate::doctor::codex_trusts(&hooks) {
            println!("  ok    approved: Codex now runs pithio's hook.");
            return;
        }
    }
    println!("  not approved yet: Codex skips pithio until it is. Check any time with: pithio doctor");
}

fn next_step(s: &Spec) -> Option<&'static str> {
    match s.id {
        "hermes" => Some("run `hermes plugins enable pithio` once"),
        _ => None,
    }
}

struct Args {
    names: Vec<&'static Spec>,
    project: Option<PathBuf>,
}

fn parse(args: &[&str]) -> Result<Args, String> {
    let (mut names, mut project) = (Vec::new(), None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--project" => project = Some(PathBuf::from(it.next().ok_or("--project needs a folder")?)),
            "--help" | "-h" => return Err(String::new()),
            name if !name.starts_with('-') => {
                let s = find(name).ok_or_else(|| format!("unknown agent `{name}`"))?;
                if !names.iter().any(|n: &&Spec| n.id == s.id) {
                    names.push(s);
                }
            }
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    Ok(Args { names, project })
}

/// `pithio setup ...` (`add`) or `pithio remove ...`.
pub fn main(args: &[&str], add: bool) -> i32 {
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) if e.is_empty() => {
            println!("{}", usage());
            return 0;
        }
        Err(e) => {
            eprintln!("pithio: {e}\n\n{}", usage());
            return 2;
        }
    };
    let home = user_home();
    let project = a.project.as_deref();
    let all = a.names.is_empty();
    let where_ = if project.is_some() { "this project" } else { "all projects" };
    let mut failed = false;
    if add {
        let chosen: Vec<&Spec> = if all { SPECS.iter().filter(|s| found(s, &home)).collect() } else { a.names };
        if chosen.is_empty() {
            println!("No supported agent found on this computer. Name one to set it up anyway, for example: pithio setup codex");
            println!("\n{}", usage());
            return 0;
        }
        println!("Setting up pithio{}:", if all { " for every agent found on this computer" } else { "" });
        let mut done = Vec::new();
        for s in chosen {
            match install(s, &home, project) {
                Ok(path) => {
                    let scope = if s.id == "hermes" {
                        "all projects (Hermes has no per-project setting)"
                    } else if s.via == Via::Rules {
                        "this project only; this agent reads rules per project, so run it in each project"
                    } else {
                        where_
                    };
                    let extra = next_step(s).map(|n| format!("; next: {n}")).unwrap_or_default();
                    println!("  done  {}: {scope} ({}){extra}", s.name, path.display());
                    done.push(s);
                }
                Err(e) => {
                    failed = true;
                    println!("  FAIL  {}: {e} ({}); nothing was changed", s.name, file(s, &home, project).display());
                }
            }
        }
        if project.is_none() {
            for (s, path) in
                project_copies(&home, Path::new(".")).into_iter().filter(|(s, _)| done.iter().any(|d| d.id == s.id))
            {
                println!("  note  {} is also set up in this project ({}). It still works (an output is never shortened twice); `pithio remove {} --project .` removes that extra copy.",
                         s.name, path.display(), s.id);
            }
        }
        if let Some(warning) = crate::doctor::shadowed() {
            println!("  warn  {warning}");
        } else if done.iter().any(|s| matches!(s.via, Via::Shell(_) | Via::Hook)) && !shell_hook::on_path() {
            println!("  warn  `pithio` is not on PATH: Codex, Cursor, Copilot, Gemini, Droid, Devin and Vibe run it by name. Add this binary's folder to PATH.");
        }
        if !done.is_empty() {
            println!("\nRestart those agents to start. Check: pithio doctor. Undo: pithio remove (or pithio remove <agent>).");
        }
        if done.iter().any(|s| s.id == "codex") && project.is_none() {
            if let Some(line) = crate::codex_sandbox::grant(&home) {
                println!("{line}");
            }
            codex_approval(&home);
        }
        if all {
            println!("Agents that only read project rules (Aider, Cline, Windsurf and others): run `pithio setup <agent>` inside each project.");
        }
    } else {
        let chosen: Vec<&Spec> =
            if all { SPECS.iter().filter(|s| project.is_some() || s.via != Via::Rules).collect() } else { a.names };
        let mut removed = 0;
        let chosen_ids: Vec<&str> = chosen.iter().map(|s| s.id).collect();
        for s in chosen {
            match uninstall(s, &home, project) {
                Ok(Some(path)) => {
                    removed += 1;
                    println!("  removed  {}: {}", s.name, path.display())
                }
                Ok(None) if !all => println!("  -        {}: pithio was not set up for {where_}", s.name),
                Ok(None) => {}
                Err(e) => {
                    failed = true;
                    println!("  FAIL     {}: {e} ({}); nothing was changed", s.name, file(s, &home, project).display())
                }
            }
        }
        if project.is_none() {
            let left: Vec<_> = project_copies(&home, Path::new("."))
                .into_iter()
                .filter(|(s, _)| all || chosen_ids.contains(&s.id))
                .collect();
            for (s, path) in &left {
                println!(
                    "  note  {} is still set up in this project ({}): `pithio remove {} --project .` removes it.",
                    s.name,
                    path.display(),
                    s.id
                );
            }
        }
        if project.is_none() && chosen_ids.contains(&"codex") {
            if let Some(line) = crate::codex_sandbox::revoke(&home) {
                println!("{line}");
            }
        }
        if removed > 0 {
            println!("\nRestart those agents to apply. Set up again any time: pithio setup");
        } else if all {
            println!("pithio was not set up for any agent ({where_}); nothing to remove.");
        }
    }
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_aliases_resolve_and_every_agent_has_a_file() {
        assert_eq!(find("claude").unwrap().id, "claude-code");
        assert_eq!(find("gemini-cli").unwrap().id, "gemini");
        assert!(find("notepad").is_none());
        let home = Path::new("/home/u");
        for s in SPECS {
            assert!(!file(s, home, Some(Path::new("/p"))).as_os_str().is_empty(), "{}", s.id);
            assert!(s.via == Via::Rules || !file(s, home, None).as_os_str().is_empty(), "{}", s.id);
            assert!(
                plugins::known(s.id)
                    || matches!(s.via, Via::Claude | Via::Shell(_))
                    || hook_agents::AGENTS.contains(&s.id),
                "{}",
                s.id
            );
        }
        for (id, _) in plugins::RULES_FILES {
            assert!(find(id).is_some(), "{id} is missing from setup");
        }
    }

    #[test]
    fn setup_then_remove_leaves_every_project_file_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        let theirs =
            r#"{"hooks":{"PreToolUse":[{"matcher":"^Bash$","hooks":[{"type":"command","command":"audit.sh"}]}]}}"#;
        std::fs::write(project.join(".codex").join("hooks.json"), theirs).unwrap();
        let specs: Vec<&Spec> = SPECS.iter().filter(|s| s.id != "hermes").collect();
        for s in &specs {
            let path = install(s, &home, Some(&project)).unwrap_or_else(|e| panic!("{}: {e}", s.id));
            assert!(std::fs::read_to_string(&path).unwrap().contains("pithio"), "{}", s.id);
            install(s, &home, Some(&project)).unwrap();
        }
        for s in &specs {
            let shared =
                specs.iter().filter(|o| file(o, &home, Some(&project)) == file(s, &home, Some(&project))).count() > 1;
            assert!(uninstall(s, &home, Some(&project)).unwrap().is_some() || shared, "{}: nothing removed", s.id);
            assert!(uninstall(s, &home, Some(&project)).unwrap().is_none(), "{}: removed twice", s.id);
        }
        let codex: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(project.join(".codex").join("hooks.json")).unwrap()).unwrap();
        assert_eq!(codex, serde_json::from_str::<serde_json::Value>(theirs).unwrap());
        let mut left = Vec::new();
        for entry in walk(&project) {
            let text = std::fs::read_to_string(&entry).unwrap_or_default();
            let backup = entry.file_name().is_some_and(|n| n.to_string_lossy().contains("pithio-"));
            if text.contains("pithio") && !backup {
                left.push(entry.display().to_string());
            }
        }
        assert!(left.is_empty(), "pithio left in {left:?}");
    }

    #[test]
    fn devin_hooks_for_all_projects_sit_under_a_hooks_key_beside_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devin").join("config.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"model":"x"}"#).unwrap();
        hook_agents::install_at("devin", &path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "x");
        assert!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().contains("pithio devin-hook"));
        assert!(hook_agents::remove_at("devin", &path).unwrap());
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v, serde_json::json!({"model": "x"}));
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p))
            } else {
                out.push(p)
            }
        }
        out
    }
}
