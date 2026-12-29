//! `pithio doctor [--project DIR]`: is pithio installed and wired up? Checks the binary and PATH, the store, every
//! agent's hook registration (the files `pithio setup` writes) and runs a self-test (shorten, store, recover) in a
//! temporary folder. Prints one line per check; exits 1 if any check fails.
use crate::cli;
use pithio_core::{pipeline, store::Store};
use std::path::{Path, PathBuf};

#[derive(PartialEq)]
enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

struct Report(Vec<(Level, String)>);

impl Report {
    fn add(&mut self, level: Level, text: impl Into<String>) {
        self.0.push((level, text.into()));
    }
}

pub fn main(args: &[&str]) -> i32 {
    let project = match args {
        [] => PathBuf::from("."),
        ["--project", dir] => PathBuf::from(dir),
        _ => {
            eprintln!("usage: pithio doctor [--project DIR]");
            return 2;
        }
    };
    let r = run(&project);
    println!("pithio doctor");
    for (level, text) in &r.0 {
        let tag = match level {
            Level::Ok => "ok  ",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("  {tag}  {text}");
    }
    i32::from(r.0.iter().any(|(l, _)| *l == Level::Fail))
}

/// What `pithio doctor` reports as not working on this computer (the agent hooks run for real), one line each.
pub fn failures() -> Vec<String> {
    run(Path::new(".")).0.into_iter().filter(|(l, _)| *l == Level::Fail).map(|(_, t)| t).collect()
}

fn run(project: &Path) -> Report {
    let mut r = Report(Vec::new());
    binary(&mut r);
    if cli::paused() {
        r.add(Level::Warn, "shortening is paused (`pithio off`): agents get full output; resume with `pithio on`");
    }
    store(&mut r);
    engine_failures(&mut r, &pithio_core::usage::meter::Meter::new(&cli::home()).records());
    claude_code(&mut r, project);
    other_agents(&mut r, project);
    codex_sandbox(&mut r);
    settings_file(&mut r, &crate::cli::home().join("config.json"));
    self_test(&mut r);
    r
}

fn settings_file(r: &mut Report, path: &Path) {
    let Ok(bytes) = std::fs::read(path) else { return };
    let text = String::from_utf8(bytes).unwrap_or_default();
    match pithio_core::formats::json::loads(&text) {
        Ok(v) if v.as_dict().is_some() => {}
        _ => r.add(
            Level::Fail,
            format!(
                "settings: {} is not valid JSON, so pithio ignores it and uses the default settings; correct or delete it",
                path.display()
            ),
        ),
    }
}

fn codex_sandbox(r: &mut Report) {
    let home = crate::setup::user_home();
    let hooks = crate::shell_hook::user_config_path(crate::shell_hook::Agent::Codex, &home);
    if !std::fs::read_to_string(hooks).is_ok_and(|t| t.contains("pithio")) {
        return;
    }
    match crate::codex_sandbox::problem(&home) {
        Some(why) => r.add(Level::Fail, why),
        None => r.add(
            Level::Ok,
            "Codex: its sandbox can keep what pithio shortens (pithio's data folder is writable there)",
        ),
    }
}

fn binary(r: &mut Report) {
    let exe = std::env::current_exe().ok();
    let shown = exe.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "?".into());
    r.add(Level::Ok, format!("pithio {} at {shown}", env!("CARGO_PKG_VERSION")));
    match (first_on_path(), exe) {
        (None, _) => r.add(Level::Warn, "`pithio` is not on PATH: hooks registered by full path still work; add its folder to PATH to type `pithio`"),
        (Some(p), Some(e)) if same_file(&p, &e) => r.add(Level::Ok, "`pithio` on PATH is this binary"),
        _ => r.add(Level::Warn, shadowed().unwrap_or_default()),
    }
}

/// The `pithio` a terminal runs when the user types `pithio`: the first one on PATH.
pub fn first_on_path() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["pithio.exe", "pithio.cmd", "pithio.bat"] } else { &["pithio"] };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|d| names.iter().map(|n| d.join(n)).find(|c| c.is_file()))
}

/// How to remove a copy of pithio, judged by where it is installed.
pub fn removal_hint(copy: &Path) -> String {
    let s = copy.to_string_lossy().to_lowercase().replace('\\', "/");
    if s.contains("/.cargo/") {
        "cargo uninstall pithio".into()
    } else if s.contains("/npm") || s.contains("node_modules") {
        "npm uninstall -g pithio".into()
    } else if s.contains("python") || s.contains("/scripts/") || s.contains("site-packages") || s.contains("pipx") {
        "pip uninstall pithio".into()
    } else {
        format!("delete or rename {}", copy.display())
    }
}

/// A warning when typing `pithio` runs another copy than this one, naming it, its version and how to remove it.
pub fn shadowed() -> Option<String> {
    let first = first_on_path()?;
    let this = std::env::current_exe().ok()?;
    if same_file(&first, &this) {
        return None;
    }
    let version = std::process::Command::new(&first)
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown version".into());
    Some(format!("typing `pithio` runs another copy: {} ({version}), not this one ({}, pithio {}). Remove the other copy with `{}`, then open a new terminal.",
                 first.display(), this.display(), env!("CARGO_PKG_VERSION"), removal_hint(&first)))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn store(r: &mut Report) {
    let home = cli::home();
    match Store::new(&home) {
        Ok(store) => {
            let dir = home.join("originals");
            let probe = dir.join(".doctor-probe");
            let writable = std::fs::write(&probe, b"ok").is_ok();
            let _ = std::fs::remove_file(&probe);
            let originals = store.originals();
            let (n, bytes) = (originals.len(), store.size());
            if writable {
                r.add(
                    Level::Ok,
                    format!(
                        "store {} is writable; {n} originals kept ({:.1} MB of the {} MB limit; each kept {} days)",
                        home.display(),
                        bytes as f64 / 1e6,
                        pithio_core::store::store_max_mb(&home),
                        pithio_core::store::retention_days(&home)
                    ),
                );
            } else {
                r.add(
                    Level::Fail,
                    format!("store {} is not writable: shortened outputs cannot be recovered", home.display()),
                );
            }
        }
        Err(e) => r.add(Level::Fail, format!("store {} cannot be created: {e}", home.display())),
    }
    if let Some(line) = foreign_line(&home) {
        r.add(Level::Warn, line);
    }
}

fn foreign_line(home: &Path) -> Option<String> {
    let names = pithio_core::store::foreign_in_sandbox(home);
    let first = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let (one, more) = (names.len() == 1, names.len().saturating_sub(3));
    (!names.is_empty()).then(|| {
        format!(
            "{} holds {} item{} that pithio did not put there ({first}{}): an agent's sandbox may write to that folder and \
used it for its own files. pithio neither counts nor deletes them; look before you remove them",
            home.join(pithio_core::store::SANDBOX).display(),
            names.len(),
            if one { "" } else { "s" },
            if more > 0 { format!(" and {more} more") } else { String::new() }
        )
    })
}

fn engine_failures(r: &mut Report, records: &[pithio_core::usage::meter::Record]) {
    let week = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
        - 7 * 86400;
    let recent: Vec<_> = records.iter().filter(|x| x.t >= week).collect();
    let mut kinds: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for x in recent.iter().filter(|x| x.method == "panic" || x.method.starts_with("error(")) {
        *kinds.entry(x.method.as_str()).or_insert(0) += 1;
    }
    if kinds.is_empty() {
        r.add(Level::Ok, format!("engine: no failures in the last 7 days ({} outputs seen)", recent.len()));
        return;
    }
    let n: usize = kinds.values().sum();
    let list = kinds.iter().map(|(k, c)| format!("{k} x{c}")).collect::<Vec<_>>().join(", ");
    r.add(Level::Warn, format!("engine: {n} of {} outputs in the last 7 days could not be shortened and passed whole                                 ({list}); the agent got the full output each time, so nothing was lost", recent.len()));
}

fn hook_binary(command: &str) -> Option<PathBuf> {
    let c = command.trim();
    let bin =
        if let Some(rest) = c.strip_prefix('"') { rest.split('"').next()? } else { c.split_whitespace().next()? };
    Some(PathBuf::from(bin))
}

pub(crate) fn codex_trusted_hash(hooks_json: &Path) -> Option<String> {
    codex_approval_of(hooks_json, "pre_tool_use")
}

pub(crate) fn codex_approval_of(hooks_json: &Path, event: &str) -> Option<String> {
    let config = hooks_json.with_file_name("config.toml");
    let text = std::fs::read_to_string(&config).ok()?;
    let key = format!("{}:{event}:", hooks_json.display());
    let escaped = key.replace('\\', "\\\\");
    let value = |line: &str| {
        line.split_once("trusted_hash")
            .map(|(_, v)| v.trim_start_matches([' ', '=']).trim_matches(['"', '\'', ' ', '}', ',']).to_string())
    };
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line.starts_with("[hooks.state") && (line.contains(&key) || line.contains(&escaped));
        } else if (in_entry && line.starts_with("trusted_hash"))
            || ((line.contains(&key) || line.contains(&escaped)) && line.contains("trusted_hash"))
        {
            return value(line);
        }
    }
    None
}

pub(crate) fn codex_stale_approval_file() -> PathBuf {
    crate::cli::home().join("codex-approval-before-change.txt")
}

pub(crate) fn codex_trusts(hooks_json: &Path) -> bool {
    let Some(hash) = codex_trusted_hash(hooks_json) else { return false };
    std::fs::read_to_string(codex_stale_approval_file()).map_or(true, |stale| stale.trim() != hash)
}

fn hermes_enabled() -> bool {
    let home =
        std::env::var_os("HERMES_HOME").map(PathBuf::from).unwrap_or_else(|| crate::setup::user_home().join(".hermes"));
    let Ok(text) = std::fs::read_to_string(home.join("config.yaml")) else { return false };
    let (mut plugins, mut enabled) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if !line.starts_with([' ', '\t', '-']) && !trimmed.is_empty() {
            plugins = trimmed.starts_with("plugins:");
            enabled = false;
            continue;
        }
        if plugins && trimmed.starts_with("enabled:") {
            enabled = true;
            if trimmed.contains("pithio") {
                return true;
            }
        } else if plugins
            && enabled
            && trimmed.starts_with('-')
            && trimmed.trim_start_matches(['-', ' ']).trim_matches(['"', '\'']) == "pithio"
        {
            return true;
        } else if plugins && !trimmed.starts_with('-') && trimmed.contains(':') {
            enabled = false;
        }
    }
    false
}

fn plugin_probe(agent: &str, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let exe = crate::plugins::embedded_exe(&text).ok_or("cannot read which pithio the plugin runs")?;
    if !Path::new(&exe).is_file() {
        return Err(format!("it runs {exe}, which does not exist"));
    }
    let home = tempfile::tempdir().map_err(|e| e.to_string())?;
    let log: String = (1..=400)
        .map(|i| {
            format!(
                "2026-12-11 10:00:{:02} INFO worker {i} processed batch {i}
",
                i % 60
            )
        })
        .collect();
    let mut child = std::process::Command::new(&exe)
        .args(["filter", "--agent", agent, "--tool", "bash", "--command", "cat worker.log"])
        .env("PITHIO_HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {exe}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, log.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let shown = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && shown.len() < log.len() && shown.contains("[pithio:") {
        Ok(())
    } else {
        Err(format!(
            "{exe} filter returned the output unchanged ({})",
            String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("no message")
        ))
    }
}

fn claude_shell(line: &str) -> std::process::Command {
    let bash = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).or_else(|| {
        cfg!(windows).then(|| {
            ["C:\\Program Files\\Git\\bin\\bash.exe", "C:\\Program Files (x86)\\Git\\bin\\bash.exe"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("bash.exe"))
        })
    });
    let mut c = std::process::Command::new(bash.unwrap_or_else(|| PathBuf::from("sh")));
    c.args(["-c", line]);
    c
}

fn claude_probe(line: &str) -> Result<(), String> {
    let home = tempfile::tempdir().map_err(|e| e.to_string())?;
    let log: String = (1..=400)
        .map(|i| format!("2026-12-11 10:00:{:02} INFO worker {i} processed batch {i} in {}ms\n", i % 60, i * 7))
        .collect();
    let event = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "doctor", "tool_name": "Bash",
        "tool_input": {"command": "cat worker.log", "description": "read the worker log"},
        "tool_response": {"stdout": log, "stderr": "", "interrupted": false, "isImage": false}});
    let mut child = claude_shell(line)
        .env("PITHIO_HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the hook's shell: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, event.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    match reply["hookSpecificOutput"]["updatedToolOutput"]
        .as_str()
        .or_else(|| reply["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str())
    {
        Some(text) if text.len() < log.len() && text.contains("[pithio:") => Ok(()),
        _ if !reply["hookSpecificOutput"]["updatedToolOutput"].is_null() => Ok(()),
        _ => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no reply");
            Err(format!("a long command output came back unchanged ({first})"))
        }
    }
}

fn claude_code(r: &mut Report, project: &Path) {
    let user =
        PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into()))
            .join(".claude")
            .join("settings.json");
    let mut found = false;
    for (scope, path) in [("user", user), ("project", project.join(".claude").join("settings.json"))] {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(cfg) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) else {
            r.add(Level::Warn, format!("Claude Code ({scope}): {} is not valid JSON", path.display()));
            continue;
        };
        let hooks: Vec<String> = cfg["hooks"]["PostToolUse"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|g| g["hooks"].as_array().cloned().unwrap_or_default())
            .filter_map(|h| h["command"].as_str().map(String::from))
            .filter(|c| c.contains("pithio") && c.trim_end().ends_with("hook"))
            .collect();
        if hooks.is_empty() {
            continue;
        }
        found = true;
        for c in &hooks {
            match hook_binary(c) {
                Some(b) if b.is_file() || b.as_os_str() == "pithio" => match claude_probe(c) {
                    Ok(()) => r.add(Level::Ok, format!("Claude Code ({scope}): hook works (run the way Claude Code runs it, it shortened a long command output; {})", b.display())),
                    Err(why) => r.add(Level::Fail, format!("Claude Code ({scope}): hook registered ({}) but it does nothing: {why}", b.display())),
                },
                Some(b) => r.add(Level::Fail, format!("Claude Code ({scope}): the hook names {}, which does not exist; rerun `pithio setup claude-code`", b.display())),
                None => r.add(Level::Warn, format!("Claude Code ({scope}): cannot read the hook command `{c}`")),
            }
        }
        let allowed =
            cfg["permissions"]["allow"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect::<Vec<_>>();
        let asks: Vec<&str> = ["more", "recall"]
            .into_iter()
            .filter(|sub| !allowed.iter().any(|rule| rule.contains(&format!(" {sub}:*)"))))
            .collect();
        if asks.is_empty() {
            r.add(
                Level::Ok,
                format!("Claude Code ({scope}): recovery (`pithio more`, `pithio recall`) runs without a prompt"),
            );
        } else {
            r.add(Level::Warn, format!("Claude Code ({scope}): Claude Code will ask before each `pithio {}`; rerun `pithio setup claude-code` to allow it", asks.join("` and `pithio ")));
        }
    }
    if !found {
        r.add(Level::Info, "Claude Code: no pithio hook found (set up with `pithio setup claude-code`)");
    }
}

fn agent_scopes(s: &crate::setup::Spec, home: &Path, project: &Path) -> Vec<(&'static str, PathBuf)> {
    use crate::setup::{self, Via};
    let user = (s.via != Via::Rules).then(|| setup::file(s, home, None));
    let here = setup::file(s, home, Some(project));
    let mut scopes = Vec::new();
    if let Some(user) = &user {
        scopes.push(("all projects", user.clone()));
    }
    if !user.as_ref().is_some_and(|user| same_file(user, &here)) {
        scopes.push(("this project", here));
    }
    scopes
}

fn other_agents(r: &mut Report, project: &Path) {
    use crate::setup::{self, Via};
    let home = setup::user_home();
    let mut any = false;
    for s in setup::SPECS.iter().filter(|s| s.via != Via::Claude) {
        for (scope, path) in agent_scopes(s, &home, project) {
            let marked = |t: &str| {
                if s.via == Via::Rules {
                    t.contains("pithio:begin") || path.ends_with("pithio.md")
                } else {
                    t.contains("pithio")
                }
            };
            if std::fs::read_to_string(&path).is_ok_and(|t| marked(&t)) {
                any = true;
                match s.via {
                    Via::Shell(agent) => match crate::shell_hook::probe(agent, &path) {
                        Ok(()) if agent == crate::shell_hook::Agent::Codex && !codex_trusts(&path) => r.add(
                            Level::Fail,
                            format!(
                                "{} ({scope}): the hook in {} works, but Codex has not approved it, and Codex skips hooks it has not approved: in Codex type /hooks, press Enter on PreToolUse (it shows 1 under Review), select the pithio hook (marked new or modified) and press t; then Esc",
                                s.name,
                                path.display()
                            ),
                        ),
                        Ok(()) if agent == crate::shell_hook::Agent::Codex && codex_approval_of(&path, "session_start").is_none() => r.add(
                            Level::Warn,
                            format!(
                                "{} ({scope}): hook works, but after a summary Codex is not told that the earlier conversation can be looked up (`pithio recall`): run `pithio setup codex` if you have not since the last update, then in Codex type /hooks, press Enter on SessionStart, select the pithio hook and press t",
                                s.name
                            ),
                        ),
                        Ok(()) => r.add(
                            Level::Ok,
                            format!(
                                "{} ({scope}): hook works (run the way {} runs it, it {}); {}",
                                s.name,
                                s.name,
                                if agent == crate::shell_hook::Agent::Copilot { "shortened a long tool result" } else { "rewrote a read-only command" },
                                path.display()
                            ),
                        ),
                        Err(why) => r.add(
                            Level::Fail,
                            format!(
                                "{} ({scope}): hook set up in {} but it does nothing: {why}",
                                s.name,
                                path.display()
                            ),
                        ),
                    },
                    Via::Hook => match crate::hook_agents::probe(s.id) {
                        Ok(()) => r.add(Level::Ok, format!("{} ({scope}): hook works (run as {} runs it, it rewrote a read-only command); {}", s.name, s.name, path.display())),
                        Err(why) => r.add(Level::Fail, format!("{} ({scope}): hook set up in {} but it does nothing: {why}", s.name, path.display())),
                    },
                    Via::Antigravity => match crate::antigravity::probe(&path) {
                        Ok(()) => r.add(Level::Ok, format!("{} ({scope}): hook works (run the way Antigravity runs it, it shortened a long command output); {}", s.name, path.display())),
                        Err(why) => r.add(Level::Fail, format!("{} ({scope}): hook set up in {} but it does nothing: {why}", s.name, path.display())),
                    },
                    Via::Plugin => match plugin_probe(s.id, &path) {
                        Ok(()) if s.id == "hermes" && !hermes_enabled() => r.add(
                            Level::Fail,
                            format!("Hermes Agent ({scope}): the plugin works but Hermes has not enabled it, so Hermes does not load it: run `hermes plugins enable pithio`, then restart Hermes"),
                        ),
                        Ok(()) => r.add(Level::Ok, format!("{} ({scope}): plugin works (the pithio it runs shortened a long tool result); {}", s.name, path.display())),
                        Err(why) => r.add(Level::Fail, format!("{} ({scope}): plugin set up in {} but it does nothing: {why}; rerun `pithio setup {}`", s.name, path.display(), s.id)),
                    },
                    _ => r.add(Level::Ok, format!("{} ({scope}): pithio set up in {}", s.name, path.display())),
                }
            }
        }
    }
    for (s, path) in setup::project_copies(&home, project) {
        if std::fs::read_to_string(setup::file(s, &home, None)).is_ok_and(|t| t.contains("pithio")) {
            r.add(Level::Info, format!("{}: set up both for all projects and in this project ({}); that works, and `pithio remove {} --project {}` removes the extra copy",
                                       s.name, path.display(), s.id, project.display()));
        }
    }
    let missing: Vec<&str> = setup::SPECS
        .iter()
        .filter(|s| !matches!(s.via, Via::Claude | Via::Rules) && setup::found(s, &home))
        .filter(|s| !std::fs::read_to_string(setup::file(s, &home, None)).is_ok_and(|t| t.contains("pithio")))
        .map(|s| s.id)
        .collect();
    if !missing.is_empty() {
        r.add(Level::Info, format!("found but not set up: {} (set up with `pithio setup`)", missing.join(", ")));
    } else if !any {
        r.add(Level::Info, "no other agent is set up (`pithio setup` sets up every agent found on this computer)");
    }
}

fn self_test(r: &mut Report) {
    let Ok(dir) = tempfile::tempdir() else {
        r.add(Level::Fail, "self-test: cannot create a temporary folder");
        return;
    };
    let items: Vec<String> =
        (1..=120).map(|i| format!("{{\"id\":{i},\"name\":\"item {i}\",\"status\":\"open\"}}")).collect();
    let text = format!("[{}]", items.join(","));
    let outcome = Store::new(dir.path()).map_err(|e| e.to_string()).and_then(|store| {
        let out =
            pipeline::process(&text, &store, &cli::settings(), None).map_err(|_| "the engine failed".to_string())?;
        let handle = out
            .text
            .split("handle='")
            .nth(1)
            .and_then(|s| s.get(..16))
            .ok_or("no recovery handle in the output")?
            .to_string();
        let item = store.item(&handle, 57, &[]).map_err(|e| e.to_string())?;
        Ok((out.tokens_in, out.tokens_out, item.contains("\"item 57\"")))
    });
    match outcome {
        Ok((a, b, true)) => {
            r.add(Level::Ok, format!("self-test: a 120-item list shortened {a} -> {b} tokens; item 57 recovered"))
        }
        Ok((_, _, false)) => r.add(Level::Fail, "self-test: recovery returned the wrong item"),
        Err(e) => r.add(Level::Fail, format!("self-test: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_settings_file_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let failures = |text: Option<&str>| {
            if let Some(text) = text {
                std::fs::write(&file, text).unwrap();
            }
            let mut r = Report(Vec::new());
            settings_file(&mut r, &file);
            r.0.len()
        };
        assert_eq!(failures(None), 0);
        assert_eq!(failures(Some(r#"{"settings": {"min_tokens": 300}}"#)), 0);
        assert_eq!(failures(Some(r#"{"settings": {"min_tokens": 300}"#)), 1);
        assert_eq!(failures(Some("[]")), 1);
    }

    #[test]
    fn files_an_agent_left_in_the_sandbox_folder_are_named() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(foreign_line(home.path()), None);
        let sandbox = home.path().join("sandbox");
        std::fs::create_dir_all(sandbox.join("originals")).unwrap();
        std::fs::write(sandbox.join("savings.jsonl"), "").unwrap();
        assert_eq!(foreign_line(home.path()), None);
        std::fs::create_dir(sandbox.join("a-project")).unwrap();
        let line = foreign_line(home.path()).unwrap();
        assert!(line.contains("holds 1 item that") && line.contains("(a-project)"), "{line}");
        for n in 0..4 {
            std::fs::write(sandbox.join(format!("run{n}.log")), "").unwrap();
        }
        let line = foreign_line(home.path()).unwrap();
        assert!(
            line.contains("holds 5 items") && line.contains("(a-project, run0.log, run1.log and 2 more)"),
            "{line}"
        );
    }

    #[test]
    fn codex_approval_is_read_from_its_config() {
        let dir = tempfile::tempdir().unwrap();
        let hooks = dir.path().join("hooks.json");
        assert!(!codex_trusts(&hooks));
        let key = format!("{}:pre_tool_use:0:0", hooks.display()).replace('\\', "\\\\");
        std::fs::write(
            dir.path().join("config.toml"),
            format!("model = \"x\"\n\n[hooks.state.\"{key}\"]\nenabled = true\n"),
        )
        .unwrap();
        assert!(!codex_trusts(&hooks));
        std::fs::write(
            dir.path().join("config.toml"),
            format!("model = \"x\"\n\n[hooks.state.\"{key}\"]\ntrusted_hash = \"sha256:ab\"\n"),
        )
        .unwrap();
        assert!(codex_trusts(&hooks));
        std::fs::write(
            dir.path().join("config.toml"),
            format!(
                "[hooks.state]

[hooks.state.'{}:pre_tool_use:0:0']
trusted_hash = \"sha256:21\"
enabled = true
",
                hooks.display()
            ),
        )
        .unwrap();
        assert!(codex_trusts(&hooks));
        assert_eq!(codex_trusted_hash(&hooks).as_deref(), Some("sha256:21"));
    }

    #[test]
    fn a_hook_command_that_cannot_run_is_reported() {
        let err = claude_probe("no-such-program-for-pithio hook").unwrap_err();
        assert!(err.contains("unchanged"), "{err}");
    }

    #[test]
    fn hook_commands_name_their_binary() {
        assert_eq!(
            hook_binary("\"C:\\Program Files\\pithio\\pithio.exe\" hook"),
            Some(PathBuf::from("C:\\Program Files\\pithio\\pithio.exe"))
        );
        assert_eq!(hook_binary("/usr/local/bin/pithio hook"), Some(PathBuf::from("/usr/local/bin/pithio")));
    }

    #[test]
    fn each_kind_of_install_gets_its_own_removal_command() {
        assert_eq!(removal_hint(Path::new("C:\\Users\\a\\.cargo\\bin\\pithio.exe")), "cargo uninstall pithio");
        assert_eq!(
            removal_hint(Path::new("C:\\Users\\a\\AppData\\Roaming\\npm\\pithio.cmd")),
            "npm uninstall -g pithio"
        );
        assert_eq!(removal_hint(Path::new("C:\\Python313\\Scripts\\pithio.exe")), "pip uninstall pithio");
        assert_eq!(removal_hint(Path::new("/usr/lib/node_modules/pithio/bin/pithio")), "npm uninstall -g pithio");
        assert!(removal_hint(Path::new("/home/a/.local/bin/pithio")).starts_with("delete or rename"));
    }

    #[test]
    fn engine_failures_of_the_last_week_are_counted_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        let meter = pithio_core::usage::meter::Meter::new(dir.path());
        meter.record("claude-code", "Bash", 900, 300, "logs-digest", Some("0123456789abcdef"));
        let mut r = Report(Vec::new());
        engine_failures(&mut r, &meter.records());
        assert!(r.0[0].0 == Level::Ok && r.0[0].1.contains("no failures"), "{}", r.0[0].1);
        meter.record("claude-code", "?", 0, 0, "panic", None);
        meter.record("copilot", "bash", 800, 800, "error(store: NotFound)", None);
        meter.record("copilot", "bash", 700, 700, "error(store: NotFound)", None);
        let mut r = Report(Vec::new());
        engine_failures(&mut r, &meter.records());
        assert!(r.0[0].0 == Level::Warn, "{}", r.0[0].1);
        assert!(
            r.0[0].1.contains("3 of 4 outputs") && r.0[0].1.contains("error(store: NotFound) x2, panic x1"),
            "{}",
            r.0[0].1
        );
    }

    #[test]
    fn self_test_passes() {
        let mut r = Report(Vec::new());
        self_test(&mut r);
        assert!(r.0.iter().all(|(l, _)| *l == Level::Ok), "{:?}", r.0.iter().map(|x| &x.1).collect::<Vec<_>>());
    }

    #[test]
    fn a_project_that_is_the_home_folder_is_not_reported_twice() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let codex = crate::setup::SPECS.iter().find(|s| s.id == "codex").unwrap();
        let user = crate::setup::file(codex, home.path(), None);
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(&user, "{}").unwrap();
        let scopes =
            |project: &Path| agent_scopes(codex, home.path(), project).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(scopes(home.path()), ["all projects"]);
        assert_eq!(scopes(other.path()), ["all projects", "this project"]);
    }
}
