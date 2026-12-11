//! Pre-command hooks for Factory Droid, Devin (Windsurf's agent CLI) and Mistral Vibe: the same rewrite as the Codex
//! hook (a read-only command runs through `pithio run`), each in the agent's own hook format.
//!
//! - Factory Droid: `.factory/hooks.json`, keyed by event; PreToolUse, matcher `Execute`, stdin `tool_input.command`;
//!   reply `hookSpecificOutput.updatedInput` (only the named fields change).
//! - Devin: `.devin/hooks.v1.json`, keyed by event; PreToolUse, matcher `^exec$`, stdin `tool_input.command`; reply
//!   `hookSpecificOutput.updatedInput` (merged into the arguments).
//! - Mistral Vibe: `.vibe/hooks.toml`, a `[[hooks]]` table with `type = "pre_tool"`, `match = "bash"`; stdin
//!   `tool_input`; reply `hook_specific_output.tool_input` (replaces all arguments, so every field is sent back).
//!
//! The hook command is `pithio <agent>-hook`: these agents run it through different shells (cmd.exe, Git Bash,
//! PowerShell), and a bare name on PATH works in all of them. The rewrite needs `pithio` on PATH anyway.

use crate::shell_hook::{eligible, launcher, on_path};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const AGENTS: [&str; 3] = ["droid", "devin", "vibe"];

const BEGIN: &str = "# pithio:begin";
const END: &str = "# pithio:end";

/// The agent's own hook file for every project on this computer. Devin keeps these hooks under a "hooks" key in its
/// config file, not in a file of their own.
pub fn user_config(agent: &str, home: &Path) -> PathBuf {
    match agent {
        "devin" => {
            let base = match (cfg!(windows), std::env::var_os("APPDATA"), std::env::var_os("XDG_CONFIG_HOME")) {
                (true, Some(appdata), _) => PathBuf::from(appdata),
                (false, _, Some(xdg)) if !xdg.is_empty() => PathBuf::from(xdg),
                _ => home.join(".config"),
            };
            base.join("devin").join("config.json")
        }
        _ => config(agent, home),
    }
}

/// The project file `init` writes the agent's hook to.
pub fn config(agent: &str, project: &Path) -> PathBuf {
    match agent {
        "droid" => project.join(".factory").join("hooks.json"),
        "devin" => project.join(".devin").join("hooks.v1.json"),
        _ => project.join(".vibe").join("hooks.toml"),
    }
}

fn command(agent: &str) -> String {
    format!("pithio {agent}-hook")
}

fn rewrite(agent: &str, event: &Value) -> Option<Value> {
    let tool = event["tool_name"].as_str()?;
    let expected = match agent {
        "droid" => "Execute",
        "devin" => "exec",
        _ => "bash",
    };
    let tool_ok = tool == expected || (agent == "vibe" && tool.ends_with(".bash"));
    if !tool_ok {
        return None;
    }
    let input = event["tool_input"].as_object()?;
    let cmd = input.get("command")?.as_str()?;
    if !eligible(cmd) {
        return None;
    }
    let wrapped = format!("{} run --agent {agent} -- {cmd}", launcher());
    Some(match agent {
        "droid" => json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow",
                                                 "updatedInput": {"command": wrapped}}}),
        "devin" => json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": {"command": wrapped}}}),
        _ => {
            let mut all = input.clone();
            all.insert("command".into(), json!(wrapped));
            json!({"hook_specific_output": {"tool_input": all}})
        }
    })
}

/// `pithio <agent>-hook`: read the event, print the reply (nothing = leave the command as it is). Fails open.
pub fn hook(agent: &str) -> i32 {
    let mut data = Vec::new();
    if io::stdin().take(65537).read_to_end(&mut data).is_ok()
        && data.len() <= 65536
        && on_path()
        && !crate::cli::paused_for(agent)
    {
        if let Ok(event) = serde_json::from_slice::<Value>(&data) {
            if let Some(reply) = rewrite(agent, &event) {
                let _ = serde_json::to_writer(io::stdout().lock(), &reply);
            }
        }
    }
    0
}

pub(crate) fn probe(agent: &str) -> Result<(), String> {
    let (tool, event) = match agent {
        "droid" => ("Execute", "PreToolUse"),
        "devin" => ("exec", "PreToolUse"),
        _ => ("bash", "pre_tool"),
    };
    let input = json!({"hook_event_name": event, "tool_name": tool, "tool_input": {"command": "git status"}});
    let line = format!("pithio {agent}-hook");
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()));
        c.args(["/C", &line]);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", &line]);
        c
    };
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the hook's shell: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, input.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if String::from_utf8_lossy(&out.stdout).contains(" run --agent ") {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let first = err.lines().map(str::trim).find(|l| !l.is_empty());
    Err(match first {
        Some(e) => format!("`{line}` fails: {e}"),
        None if !on_path() => {
            "the pithio first on PATH is another copy, so the hook rewrites nothing; rerun `pithio setup`".into()
        }
        None => "the hook ran but did not rewrite a read-only command".into(),
    })
}

fn is_ours(h: &Value) -> bool {
    h["command"].as_str().is_some_and(|c| c.contains("pithio") && c.trim_end().ends_with("-hook"))
}

fn edit_json(agent: &str, text: Option<&str>, add: bool, wrapped: bool) -> Result<(Value, bool), String> {
    let mut cfg: Value = match text {
        Some(t) => {
            serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(|e| format!("not valid JSON ({e})"))?
        }
        None => json!({}),
    };
    let top = cfg.as_object_mut().ok_or("not a JSON object")?;
    if wrapped && !add && !top.contains_key("hooks") {
        return Ok((cfg, false));
    }
    let obj = if wrapped {
        top.entry("hooks").or_insert(json!({})).as_object_mut().ok_or("\"hooks\" is not an object")?
    } else {
        top
    };
    let list = obj.entry("PreToolUse").or_insert(json!([])).as_array_mut().ok_or("PreToolUse is not a list")?;
    let before = list.len();
    let mut inner_removed = 0;
    list.retain_mut(|g| match g.get_mut("hooks").and_then(Value::as_array_mut) {
        Some(hs) => {
            let had = hs.len();
            hs.retain(|h| !is_ours(h));
            inner_removed += had - hs.len();
            had == hs.len() || !hs.is_empty()
        }
        None => true,
    });
    let changed = before != list.len() || inner_removed > 0;
    if add {
        let matcher = if agent == "droid" { "Execute" } else { "^exec$" };
        list.push(json!({"matcher": matcher, "hooks": [{"type": "command", "command": command(agent), "timeout": 5}]}));
    } else if list.is_empty() {
        obj.remove("PreToolUse");
        if wrapped && obj.is_empty() {
            cfg.as_object_mut().map(|o| o.remove("hooks"));
        }
    }
    Ok((cfg, changed))
}

fn toml_block(agent: &str) -> String {
    format!("{BEGIN}\n[[hooks]]\nname = \"pithio\"\ntype = \"pre_tool\"\nmatch = \"bash\"\ncommand = \"{}\"\ntimeout = 5.0\n\
description = \"pithio: read-only commands run through pithio run (shorter output, full output kept locally)\"\n{END}\n",
            command(agent))
}

fn without_block(text: &str) -> String {
    match (text.find(BEGIN), text.find(END)) {
        (Some(a), Some(b)) if b > a => {
            format!("{}{}", &text[..a], text[b + END.len()..].trim_start_matches(['\r', '\n']))
        }
        _ => text.to_string(),
    }
}

fn parse(args: &[&str]) -> Result<(String, PathBuf, bool), String> {
    let (mut agent, mut project, mut write) = (None, PathBuf::from("."), false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--agent" => agent = it.next().map(|s| s.to_string()),
            "--project" => project = PathBuf::from(it.next().ok_or("--project needs a folder")?),
            "--write" => write = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok((agent.ok_or("--agent is required")?, project, write))
}

fn updated(agent: &str, path: &Path, add: bool) -> Result<(Option<String>, bool), String> {
    let old = std::fs::read_to_string(path).ok();
    if agent == "vibe" {
        let had = old.as_deref().is_some_and(|t| t.contains(BEGIN));
        let base = old.as_deref().map(without_block).unwrap_or_default();
        if !add {
            return Ok((Some(base), had));
        }
        let sep = if base.is_empty() || base.ends_with('\n') { "" } else { "\n" };
        return Ok((Some(format!("{base}{sep}{}", toml_block(agent))), had));
    }
    let wrapped = path.file_name().is_some_and(|n| n == "config.json");
    let (cfg, had) = edit_json(agent, old.as_deref(), add, wrapped)?;
    Ok((Some(serde_json::to_string_pretty(&cfg).unwrap() + "\n"), had))
}

/// Writes pithio's hook into the agent's hook file at `path`, keeping the user's own hooks.
pub fn install_at(agent: &str, path: &Path) -> Result<(), String> {
    let (content, _) = updated(agent, path, true)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, content.unwrap_or_default()).map_err(|e| e.to_string())
}

/// Removes pithio's hook from the agent's hook file at `path` (deleting the file if nothing else is left in it).
/// Returns whether there was a hook to remove.
pub fn remove_at(agent: &str, path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let (content, had) = updated(agent, path, false)?;
    if !had {
        return Ok(false);
    }
    let content = content.unwrap_or_default();
    let empty = content.trim().is_empty() || content.trim() == "{}";
    if empty { std::fs::remove_file(path) } else { std::fs::write(path, content) }
        .map(|_| true)
        .map_err(|e| e.to_string())
}

pub fn init(args: &[&str]) -> i32 {
    let (agent, project, write) = match parse(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 2;
        }
    };
    let path = config(&agent, &project);
    if !write {
        return match updated(&agent, &path, true) {
            Ok((content, _)) => {
                println!("Would write {} (rerun with --write):\n\n{}", path.display(), content.unwrap_or_default());
                0
            }
            Err(e) => {
                eprintln!("{}: {e}; left unchanged", path.display());
                1
            }
        };
    }
    match install_at(&agent, &path) {
        Ok(()) => {
            println!("registered pithio in {}. Restart {agent} to apply; `pithio` must be on PATH.", path.display());
            0
        }
        Err(e) => {
            eprintln!("{}: {e}; left unchanged", path.display());
            1
        }
    }
}

pub fn uninstall(args: &[&str]) -> i32 {
    let (agent, project, write) = match parse(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 2;
        }
    };
    let path = config(&agent, &project);
    if !write {
        return match path.exists().then(|| updated(&agent, &path, false)) {
            Some(Ok((content, true))) => {
                println!(
                    "Would remove pithio from {} (rerun with --write). The file would then read:\n\n{}",
                    path.display(),
                    content.unwrap_or_default()
                );
                0
            }
            Some(Err(e)) => {
                eprintln!("{}: {e}; left unchanged", path.display());
                1
            }
            _ => {
                println!("no pithio hook for {agent} in {}", path.display());
                0
            }
        };
    }
    match remove_at(&agent, &path) {
        Ok(true) => {
            println!("removed pithio from {}. Restart {agent} to apply.", path.display());
            0
        }
        Ok(false) => {
            println!("no pithio hook for {agent} in {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("{}: {e}; left unchanged", path.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_only_read_only_commands_in_each_format() {
        let droid = rewrite(
            "droid",
            &json!({"hook_event_name": "PreToolUse", "tool_name": "Execute",
                                             "tool_input": {"command": "git status", "riskLevel": "low"}}),
        )
        .unwrap();
        assert_eq!(
            droid["hookSpecificOutput"]["updatedInput"]["command"],
            format!("{} run --agent droid -- git status", launcher())
        );
        let devin = rewrite("devin", &json!({"tool_name": "exec", "tool_input": {"command": "git diff"}})).unwrap();
        assert!(devin["hookSpecificOutput"]["updatedInput"]["command"].as_str().unwrap().ends_with("-- git diff"));
        let vibe = rewrite(
            "vibe",
            &json!({"tool_name": "bash", "tool_input": {"command": "git log --oneline", "timeout": 30}}),
        )
        .unwrap();
        let ti = &vibe["hook_specific_output"]["tool_input"];
        assert_eq!(ti["timeout"], 30);
        assert!(ti["command"].as_str().unwrap().contains("--agent vibe -- git log --oneline"));
        for (agent, tool) in [("droid", "Execute"), ("devin", "exec"), ("vibe", "bash")] {
            for cmd in ["rm -rf /", "git push", "git status | more", "npm run dev"] {
                assert!(
                    rewrite(agent, &json!({"tool_name": tool, "tool_input": {"command": cmd}})).is_none(),
                    "{agent} {cmd}"
                );
            }
        }
        assert!(rewrite("droid", &json!({"tool_name": "Create", "tool_input": {"command": "git status"}})).is_none());
    }

    #[test]
    fn install_and_uninstall_keep_the_users_hooks() {
        for agent in AGENTS {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().display().to_string();
            let path = config(agent, dir.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mine = if agent == "vibe" {
                "[[hooks]]\nname = \"guard\"\ntype = \"pre_tool\"\nmatch = \"bash\"\ncommand = \"guard.sh\"\n"
                    .to_string()
            } else {
                r#"{"PreToolUse":[{"matcher":"Execute","hooks":[{"type":"command","command":"audit.sh"}]}],"PostToolUse":[]}"#.to_string()
            };
            std::fs::write(&path, &mine).unwrap();
            assert_eq!(init(&["--agent", agent, "--project", &p, "--write"]), 0);
            assert_eq!(init(&["--agent", agent, "--project", &p, "--write"]), 0);
            let t = std::fs::read_to_string(&path).unwrap();
            assert_eq!(t.matches(&format!("pithio {agent}-hook")).count(), 1, "{agent}: {t}");
            assert_eq!(uninstall(&["--agent", agent, "--project", &p, "--write"]), 0);
            let after = std::fs::read_to_string(&path).unwrap();
            assert!(!after.contains("pithio"), "{agent}: {after}");
            if agent == "vibe" {
                assert_eq!(after.trim(), mine.trim());
            } else {
                assert_eq!(
                    serde_json::from_str::<Value>(&after).unwrap(),
                    serde_json::from_str::<Value>(&mine).unwrap()
                );
            }
        }
    }
}
