//! Pre-command hooks that route standalone reads through the shared CLI.
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const SESSION_HOOK: &str = "codex-session-hook";

#[derive(Clone, Copy, PartialEq)]
pub enum Agent {
    Codex,
    Cursor,
    Copilot,
    Gemini,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
            Self::Gemini => "gemini",
        }
    }

    /// The name this agent's outputs carry in the savings log (and its pause switch).
    pub fn label(self) -> &'static str {
        match self {
            Self::Gemini => "gemini-cli",
            other => other.name(),
        }
    }

    fn event(self) -> &'static str {
        match self {
            Self::Codex => "PreToolUse",
            Self::Gemini => "BeforeTool",
            Self::Cursor | Self::Copilot => "preToolUse",
        }
    }
}

pub(crate) fn eligible(command: &str) -> bool {
    if !command.bytes().all(|b| b.is_ascii_alphanumeric() || b" _-./:".contains(&b)) {
        return false;
    }
    let words: Vec<_> = command.split_ascii_whitespace().collect();
    match words.as_slice() {
        ["git", "status"]
        | ["git", "status", "--short" | "--porcelain"]
        | ["git", "diff"]
        | ["git", "diff", "--stat" | "--cached" | "--staged"]
        | ["git", "log", "--oneline"]
        | ["git", "ls-files"]
        | ["rg", "--files"] => true,
        ["git", "show", object] => object.strip_prefix("HEAD:").is_some_and(|path| !path.is_empty()),
        _ => false,
    }
}

fn focus_from(event: &Value, command: &str) -> String {
    let session = ["session_id", "conversation_id"].iter().find_map(|k| event[*k].as_str()).unwrap_or("");
    let Some(file) = crate::run::focus_file(session) else { return String::new() };
    let Some(question) = pithio_core::hook::question_for(event["transcript_path"].as_str(), command) else {
        return String::new();
    };
    if file.parent().and_then(|d| std::fs::create_dir_all(d).ok()).is_none() || std::fs::write(&file, question).is_err()
    {
        return String::new();
    }
    format!(" --focus-from {session}")
}

fn rewrite(agent: Agent, event: &Value) -> Option<Value> {
    let decoded: Value;
    let input = match agent {
        Agent::Copilot if matches!(event["toolName"].as_str(), Some("bash" | "powershell")) => {
            match event["toolArgs"].as_str() {
                Some(args) => {
                    decoded = serde_json::from_str(args).ok()?;
                    decoded.as_object()?
                }
                None => event["toolArgs"].as_object()?,
            }
        }
        Agent::Codex | Agent::Cursor | Agent::Gemini
            if event["hook_event_name"] == agent.event()
                && matches!(
                    (agent, event["tool_name"].as_str()),
                    (Agent::Codex, Some("Bash"))
                        | (Agent::Cursor, Some("Shell"))
                        | (Agent::Gemini, Some("run_shell_command"))
                ) =>
        {
            event["tool_input"].as_object()?
        }
        _ => return None,
    };
    let command = input.get("command")?.as_str()?;
    if agent == Agent::Codex && (!crate::codex_script::output_is_only_shown(event) || codex_rule(event, command)) {
        return None;
    }
    let focus = focus_from(event, command);
    let wrapped = if eligible(command) {
        format!("{} run --agent {}{focus} -- {command}", launcher(), agent.label())
    } else {
        let shell = agent_shell(agent)?;
        if !crate::shell_wrap::eligible(command, shell) {
            return None;
        }
        format!(
            "{} run --agent {}{focus} --shell {} --hex {}",
            launcher(),
            agent.label(),
            shell.name(),
            crate::shell_wrap::hex(command)
        )
    };
    let mut updated = input.clone();
    updated.insert("command".into(), json!(wrapped));
    Some(match agent {
        Agent::Codex => json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": updated
        }}),
        Agent::Cursor => json!({"permission":"allow", "updated_input":updated}),
        Agent::Copilot => json!({"modifiedArgs":updated}),
        Agent::Gemini => json!({"hookSpecificOutput":{"tool_input":updated}}),
    })
}

fn codex_rule(event: &Value, command: &str) -> bool {
    let shell = agent_shell(Agent::Codex).unwrap_or(crate::shell_wrap::Shell::Bash);
    let programs = crate::shell_wrap::programs(command, shell);
    let hooks = user_config_path(Agent::Codex, &crate::setup::user_home());
    let home = hooks.parent().unwrap_or(Path::new(""));
    crate::codex_rules::restricted(&programs, home, event["cwd"].as_str().map(Path::new))
}

fn agent_shell(agent: Agent) -> Option<crate::shell_wrap::Shell> {
    use crate::shell_wrap::Shell;
    match (agent, cfg!(windows)) {
        (Agent::Codex, true) => Some(Shell::PowerShell),
        (Agent::Codex | Agent::Gemini, false) => Some(Shell::Bash),
        (Agent::Gemini, true) => Some(Shell::PowerShellNoProfile),
        (Agent::Cursor, true) => Some(Shell::PowerShell),
        (Agent::Copilot | Agent::Cursor, _) => None,
    }
}

pub(crate) fn launcher() -> &'static str {
    if cfg!(windows) {
        "pithio.exe"
    } else {
        "pithio"
    }
}

pub(crate) fn on_path() -> bool {
    let this = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let first = std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|dir| dir.join(launcher())).find(|p| p.is_file()))
        .and_then(|p| p.canonicalize().ok());
    this.is_some() && this == first
}

pub fn hook(agent: Agent) -> i32 {
    let mut data = Vec::new();
    if io::stdin().take(65537).read_to_end(&mut data).is_ok()
        && data.len() <= 65536
        && on_path()
        && !crate::cli::paused_for(agent.label())
    {
        if let Ok(event) = serde_json::from_slice(&data) {
            if let Some(reply) = rewrite(agent, &event) {
                let _ = serde_json::to_writer(io::stdout().lock(), &reply);
                return 0;
            }
        }
    }
    if agent == Agent::Cursor {
        let _ = serde_json::to_writer(io::stdout().lock(), &json!({"permission":"allow"}));
    } else if agent == Agent::Gemini {
        let _ = serde_json::to_writer(io::stdout().lock(), &json!({}));
    }
    0
}

pub(crate) fn runs_by_name(exe: &str) -> bool {
    match (std::fs::canonicalize(exe), crate::doctor::first_on_path().and_then(|p| p.canonicalize().ok())) {
        (Ok(a), Some(b)) => a == b,
        _ => false,
    }
}

pub(crate) fn hook_command(agent: Agent, exe: &str) -> String {
    command_line(agent, exe, cfg!(windows) && agent == Agent::Codex && runs_by_name(exe))
}

fn command_line(agent: Agent, exe: &str, by_name: bool) -> String {
    if by_name {
        format!("pithio {}-hook", agent.name())
    } else if cfg!(windows) && agent == Agent::Codex {
        format!("\"{exe}\" {}-hook", agent.name())
    } else if cfg!(windows) {
        format!("& '{}' {}-hook", exe.replace('\'', "''"), agent.name())
    } else {
        format!("'{}' {}-hook", exe.replace('\'', "'\\''"), agent.name())
    }
}

pub(crate) fn hook_exe() -> Result<String, String> {
    let exe = crate::doctor::first_on_path()
        .or_else(|| std::env::current_exe().ok())
        .ok_or("cannot find the pithio executable")?;
    exe.to_str().map(str::to_string).ok_or_else(|| "expected a Unicode executable path".into())
}

pub(crate) fn probe(agent: Agent, path: &Path) -> Result<(), String> {
    let config: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?;
    if agent == Agent::Copilot {
        return probe_copilot(&config);
    }
    let entries: Vec<Value> = config["hooks"][agent.event()]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|g| g["hooks"].as_array().cloned().unwrap_or_else(|| vec![g.clone()]))
        .collect();
    let entry = entries
        .iter()
        .find(|h| {
            h["command"].as_str().or_else(|| h["exec"].as_str()).is_some_and(|c| c.contains("pithio"))
                || h["args"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x.as_str().is_some_and(|x| x.ends_with("-hook"))))
        })
        .ok_or("no pithio hook in the file")?;
    let event = match agent {
        Agent::Copilot => json!({"toolName": "bash", "toolArgs": json!({"command": "git status"}).to_string()}),
        _ => json!({"hook_event_name": agent.event(), "tool_name": match agent {
            Agent::Codex => "Bash", Agent::Cursor => "Shell", _ => "run_shell_command" },
            "tool_input": {"command": if agent_shell(agent).is_some() { "git log --oneline -n 5" } else { "git status" }}}),
    };
    let launchers = if let Some(exe) = entry["exec"].as_str() {
        let mut c = std::process::Command::new(exe);
        c.args(entry["args"].as_array().into_iter().flatten().filter_map(Value::as_str));
        vec![("", c)]
    } else {
        let line = entry["command"].as_str().ok_or("the hook has no command")?;
        shells_for_hooks(agent, line)
    };
    for (shell, cmd) in launchers {
        run_probe(cmd, shell, &event, entry)?;
    }
    Ok(())
}

fn run_probe(mut cmd: std::process::Command, shell: &str, event: &Value, entry: &Value) -> Result<(), String> {
    let at = if shell.is_empty() { String::new() } else { format!(" under {shell}") };
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the hook{at}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, event.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.contains(" run --agent ") {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if !first.is_empty() {
        return Err(format!("the hook command fails in the agent's shell{at}: {first}"));
    }
    if !on_path_from(&entry_exe(entry)) {
        return Err(
            "the hook runs a different copy of pithio than the one first on PATH, so it rewrites nothing; rerun `pithio setup`"
                .into(),
        );
    }
    Err(format!("the hook ran{at} but did not rewrite a read-only command"))
}

fn probe_copilot(config: &Value) -> Result<(), String> {
    let entry = config["hooks"]["postToolUse"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|g| g["args"] == json!(["copilot-post-hook"]))
        .ok_or("no pithio postToolUse hook in the file; rerun `pithio setup copilot`")?;
    let exe = entry["exec"].as_str().ok_or("the hook names no program")?;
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
    let event = json!({"sessionId": "doctor", "timestamp": 0, "cwd": ".", "toolName": "bash",
        "toolArgs": json!({"command": "cat worker.log"}).to_string(),
        "toolResult": {"resultType": "success", "textResultForLlm": log}});
    let mut child = std::process::Command::new(exe)
        .args(["copilot-post-hook"])
        .env("PITHIO_HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {exe}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(event.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    match reply["modifiedResult"]["textResultForLlm"].as_str() {
        Some(text) if text.len() < log.len() => Ok(()),
        _ => Err("a long bash result came back unchanged".into()),
    }
}

fn entry_exe(entry: &Value) -> Option<std::path::PathBuf> {
    if let Some(e) = entry["exec"].as_str() {
        return Some(e.into());
    }
    let line = entry["command"].as_str()?.trim().trim_start_matches("& ").trim();
    let quoted = line.strip_prefix('\'').or_else(|| line.strip_prefix('"'))?;
    Some(quoted.split(['\'', '"']).next()?.into())
}

fn on_path_from(exe: &Option<std::path::PathBuf>) -> bool {
    match (
        exe.as_ref().and_then(|e| e.canonicalize().ok()),
        crate::doctor::first_on_path().and_then(|p| p.canonicalize().ok()),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

fn powershell_for_hooks(line: &str) -> std::process::Command {
    let mut c = std::process::Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-Command", line]);
    c
}

fn shells_for_hooks(agent: Agent, line: &str) -> Vec<(&'static str, std::process::Command)> {
    if !cfg!(windows) {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", line]);
        return vec![("sh", c)];
    }
    let mut cmd = std::process::Command::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.arg("/C").raw_arg(line);
    }
    #[cfg(not(windows))]
    cmd.args(["/C", line]);
    match agent {
        Agent::Cursor => vec![("PowerShell", powershell_for_hooks(line))],
        Agent::Codex => vec![("cmd.exe", cmd), ("PowerShell", powershell_for_hooks(line))],
        _ => vec![("cmd.exe", cmd)],
    }
}

pub(crate) fn register(agent: Agent, path: &Path, write: bool) -> Result<(), String> {
    let exe = hook_exe()?;
    let exe = exe.as_str();
    let command = hook_command(agent, exe);
    let group = match agent {
        Agent::Gemini => json!({"matcher":"^run_shell_command$", "hooks":[
            {"name":"pithio-shell", "type":"command", "command":"pithio gemini-hook", "timeout":5000}
        ]}),
        Agent::Codex => {
            json!({"matcher": "^Bash$", "hooks": [{"type": "command", "command": command, "timeout": 5}]})
        }
        Agent::Cursor => json!({"matcher":"Shell", "command":command, "timeout":5}),
        Agent::Copilot => {
            json!({"type":"command", "matcher":"bash|powershell", "exec":exe, "args":["copilot-hook"], "timeoutSec":5})
        }
    };
    let mut config = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("invalid hooks.json: {e}"))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.to_string()),
    };
    let config_obj = config.as_object_mut().ok_or("expected a hooks.json object")?;
    let versioned = matches!(agent, Agent::Copilot | Agent::Cursor);
    let needs_version = versioned && !config_obj.contains_key("version");
    if versioned && config_obj.entry("version").or_insert(json!(1)) != &json!(1) {
        return Err(format!("unsupported {} hooks version", agent.name()));
    }
    let hooks = config_obj.entry("hooks").or_insert(json!({}));
    let groups = hooks
        .as_object_mut()
        .ok_or("expected a hooks object")?
        .entry(agent.event())
        .or_insert(json!([]))
        .as_array_mut()
        .ok_or("expected a pre-tool hook array")?;
    let before = serde_json::to_string(&*groups).unwrap_or_default();
    let stale = |c: &str, wanted: &str| {
        c != wanted && c.contains("pithio") && c.trim_end().ends_with(&format!("{}-hook", agent.name()))
    };
    match agent {
        Agent::Cursor => groups.retain(|g| !g["command"].as_str().is_some_and(|c| stale(c, &command))),
        Agent::Codex => groups.retain_mut(|g| match g.get_mut("hooks").and_then(|h| h.as_array_mut()) {
            Some(hs) => {
                let had = hs.len();
                hs.retain(|h| !h["command"].as_str().is_some_and(|c| stale(c, &command)));
                had == hs.len() || !hs.is_empty()
            }
            None => true,
        }),
        Agent::Copilot => groups.retain(|g| {
            !(g["args"] == json!(["copilot-hook"])
                && g["exec"].as_str().is_some_and(|e| e != exe && e.contains("pithio")))
        }),
        Agent::Gemini => {}
    }
    let mut changed = serde_json::to_string(&*groups).unwrap_or_default() != before;
    let mut approved_part_changed = changed;
    let installed = groups.iter().any(|g| {
        g["matcher"] == group["matcher"]
            && match agent {
                Agent::Cursor => g["command"] == command,
                Agent::Copilot | Agent::Gemini => g == &group,
                Agent::Codex => g["hooks"]
                    .as_array()
                    .is_some_and(|hs| hs.iter().any(|h| h["type"] == "command" && h["command"] == command)),
            }
    });
    if agent == Agent::Copilot {
        let had = groups.len();
        groups.retain(|g| {
            !(g["args"] == json!(["copilot-hook"]) && g["exec"].as_str().is_some_and(|e| e.contains("pithio")))
        });
        changed |= groups.len() != had;
    } else {
        changed |= !installed;
        approved_part_changed |= !installed;
        if !installed {
            groups.push(group);
        }
    }
    if agent == Agent::Codex {
        let note = command.replace("codex-hook", SESSION_HOOK);
        let wanted = json!({"matcher": "^compact$", "hooks": [{"type": "command", "command": note, "timeout": 10}]});
        let list = hooks
            .as_object_mut()
            .unwrap()
            .entry("SessionStart")
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or("expected a SessionStart hook array")?;
        if !list.contains(&wanted) {
            list.retain_mut(|g| match g.get_mut("hooks").and_then(Value::as_array_mut) {
                Some(hs) => {
                    let had = hs.len();
                    hs.retain(|h| !h["command"].as_str().is_some_and(|c| ours(c, SESSION_HOOK)));
                    had == hs.len() || !hs.is_empty()
                }
                None => true,
            });
            list.push(wanted);
            changed = true;
        }
    }
    if agent == Agent::Copilot {
        let prompt = json!({"type":"command", "exec":exe, "args":["copilot-prompt-hook"], "timeoutSec":5});
        let list = hooks
            .as_object_mut()
            .unwrap()
            .entry("userPromptSubmitted")
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or("expected a userPromptSubmitted hook array")?;
        let had = list.len();
        list.retain(|g| {
            !(g["args"] == json!(["copilot-prompt-hook"])
                && g["exec"].as_str().is_some_and(|e| e != exe && e.contains("pithio")))
        });
        changed |= list.len() != had;
        if !list.iter().any(|g| g == &prompt) {
            list.push(prompt);
            changed = true;
        }
    }
    if agent == Agent::Copilot {
        let post = json!({"type":"command", "exec":exe, "args":["copilot-post-hook"], "timeoutSec":10});
        let list = hooks
            .as_object_mut()
            .unwrap()
            .entry("postToolUse")
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or("expected a postToolUse hook array")?;
        let had = list.len();
        list.retain(|g| {
            !(g["args"] == json!(["copilot-post-hook"])
                && g["exec"].as_str().is_some_and(|e| e != exe && e.contains("pithio")))
        });
        changed |= list.len() != had;
        if !list.iter().any(|g| g == &post) {
            list.push(post);
            changed = true;
        }
    }
    let content = serde_json::to_string_pretty(&config).unwrap() + "\n";
    if write && approved_part_changed && agent == Agent::Codex {
        let stale = crate::doctor::codex_trusted_hash(path).unwrap_or_default();
        let _ = std::fs::write(crate::doctor::codex_stale_approval_file(), stale);
    }
    if !write {
        print!("{content}");
    } else if changed || needs_version {
        let dir = path.parent().ok_or("missing config directory")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        tmp.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The agent's own hook file for every project on this computer.
pub fn user_config_path(agent: Agent, home: &Path) -> PathBuf {
    let from_env = |var: &str, dir: &str| {
        std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(dir))
    };
    match agent {
        Agent::Codex => from_env("CODEX_HOME", ".codex").join("hooks.json"),
        Agent::Copilot => from_env("COPILOT_HOME", ".copilot").join("hooks").join("pithio.json"),
        _ => config_path(agent, home),
    }
}

/// The project file `init` writes the agent's hook to.
pub fn config_path(agent: Agent, project: &Path) -> PathBuf {
    match agent {
        Agent::Copilot => project.join(".github/hooks/pithio.json"),
        Agent::Gemini => project.join(".gemini/settings.json"),
        _ => project.join(format!(".{}", agent.name())).join("hooks.json"),
    }
}

fn ours(command: &str, sub: &str) -> bool {
    command.contains("pithio") && command.trim_end().ends_with(sub)
}

fn unregister(agent: Agent, config: &mut Value) -> usize {
    let Some(hooks) = config.get_mut("hooks").and_then(Value::as_object_mut) else { return 0 };
    let mut removed = 0;
    for (event, sub) in [
        (agent.event(), format!("{}-hook", agent.name())),
        ("postToolUse", "copilot-post-hook".into()),
        ("userPromptSubmitted", "copilot-prompt-hook".into()),
        ("AfterTool", "gemini-post-hook".into()),
        ("SessionStart", SESSION_HOOK.into()),
    ] {
        let Some(groups) = hooks.get_mut(event).and_then(Value::as_array_mut) else { continue };
        let before = groups.len();
        let mut inner = 0;
        groups.retain_mut(|g| {
            let copilot = g["exec"].as_str().is_some_and(|e| e.contains("pithio"))
                && g["args"].as_array().is_some_and(|a| a.len() == 1 && a[0] == sub.as_str());
            if copilot || g["command"].as_str().is_some_and(|c| ours(c, &sub)) {
                return false;
            }
            match g.get_mut("hooks").and_then(Value::as_array_mut) {
                Some(hs) => {
                    let had = hs.len();
                    hs.retain(|h| {
                        !(h["command"].as_str().is_some_and(|c| ours(c, &sub)) || h["name"] == "pithio-shell")
                    });
                    inner += had - hs.len();
                    had == hs.len() || !hs.is_empty()
                }
                None => true,
            }
        });
        removed += (before - groups.len()).max(inner);
        if groups.is_empty() {
            hooks.remove(event);
        }
    }
    removed
}

enum Removal {
    Absent,
    Kept(String),
    Emptied,
}

fn removal(agent: Agent, path: &Path) -> Result<Removal, String> {
    let Ok(bytes) = std::fs::read(path) else { return Ok(Removal::Absent) };
    let mut config: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("not valid JSON ({e}); left unchanged"))?;
    if unregister(agent, &mut config) == 0 {
        return Ok(Removal::Absent);
    }
    let empty = config.as_object().is_some_and(|o| {
        o.iter().all(|(k, v)| k == "version" || (k == "hooks" && v.as_object().is_some_and(|h| h.is_empty())))
    });
    if empty {
        return Ok(Removal::Emptied);
    }
    if let Some(o) =
        config.as_object_mut().filter(|o| o.get("hooks").and_then(Value::as_object).is_some_and(|h| h.is_empty()))
    {
        o.remove("hooks");
    }
    Ok(Removal::Kept(serde_json::to_string_pretty(&config).unwrap() + "\n"))
}

/// Removes pithio's hook from the agent's hook file; a file left with nothing else is deleted, with the empty folders
/// above it up to `root`. Returns whether there was a hook to remove.
pub fn remove_at(agent: Agent, path: &Path, root: &Path) -> Result<bool, String> {
    match removal(agent, path)? {
        Removal::Absent => Ok(false),
        Removal::Kept(content) => std::fs::write(path, content).map(|_| true).map_err(|e| e.to_string()),
        Removal::Emptied => {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
            let mut dir = path.parent();
            while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
                if std::fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
            Ok(true)
        }
    }
}

/// `pithio uninstall --agent NAME [--project DIR] [--write]`: without `--write`, only says what would be removed.
pub fn uninstall(agent: Agent, args: &[&str]) -> i32 {
    let mut args = args.iter().copied();
    let mut project = PathBuf::from(".");
    let mut write = false;
    while let Some(arg) = args.next() {
        match arg {
            "--agent" if args.next() == Some(agent.name()) => {}
            "--project" => match args.next() {
                Some(p) if !p.starts_with("--") => project = PathBuf::from(p),
                _ => return 2,
            },
            "--write" => write = true,
            _ => return 2,
        }
    }
    let path = config_path(agent, &project);
    if !write {
        match removal(agent, &path) {
            Ok(Removal::Absent) => println!("no pithio hook for {} in {}", agent.name(), path.display()),
            Ok(Removal::Emptied) => println!("Would remove pithio from {} (rerun with --write); nothing else is in it, so the file would be deleted.", path.display()),
            Ok(Removal::Kept(content)) => println!("Would remove pithio from {} (rerun with --write). The file would then read:\n\n{content}", path.display()),
            Err(e) => { eprintln!("{}: {e}", path.display()); return 1 }
        }
        return 0;
    }
    match remove_at(agent, &path, &project) {
        Ok(false) => println!("no pithio hook for {} in {}", agent.name(), path.display()),
        Ok(true) => println!("removed pithio from {}. Restart {} to apply.", path.display(), agent.name()),
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return 1;
        }
    }
    0
}

pub fn init(agent: Agent, args: &[&str]) -> i32 {
    let mut args = args.iter().copied();
    let mut project = PathBuf::from(".");
    let mut write = false;
    while let Some(arg) = args.next() {
        match arg {
            "--agent" if args.next() == Some(agent.name()) => {}
            "--project" => match args.next() {
                Some(p) if !p.starts_with("--") => project = PathBuf::from(p),
                _ => return 2,
            },
            "--write" => write = true,
            _ => return 2,
        }
    }
    let path = config_path(agent, &project);
    match register(agent, &path, write) {
        Ok(()) => {
            if write && agent == Agent::Codex {
                eprintln!("Review the pithio hook in /hooks for {}", path.display());
            } else if write {
                eprintln!("Registered pithio in {}", path.display());
            }
            0
        }
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copilot_gets_only_fail_open_hooks_and_loses_an_old_pre_tool_hook() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pithio.json");
        let exe = hook_exe().unwrap();
        let old = json!({"version": 1, "hooks": {"preToolUse": [
            {"type": "command", "matcher": "bash|powershell", "exec": exe, "args": ["copilot-hook"], "timeoutSec": 5},
            {"type": "command", "exec": "other-tool", "args": ["check"]}]}});
        std::fs::write(&path, old.to_string()).unwrap();
        register(Agent::Copilot, &path, true).unwrap();
        let cfg: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let pre = cfg["hooks"]["preToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 1, "only the other tool's hook is left: {pre:?}");
        assert_eq!(cfg["hooks"]["postToolUse"][0]["args"], json!(["copilot-post-hook"]));
        assert_eq!(cfg["hooks"]["userPromptSubmitted"][0]["args"], json!(["copilot-prompt-hook"]));
        register(Agent::Copilot, &path, true).unwrap();
        let again: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(again, cfg, "setting up twice changes nothing");
        assert!(remove_at(Agent::Copilot, &path, dir.path()).unwrap());
        let gone = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(!gone.contains("copilot-post-hook") && !gone.contains("copilot-prompt-hook"), "{gone}");
    }

    #[test]
    fn uninstall_removes_only_pithio_for_every_agent() {
        let user: [(Agent, &str); 4] = [
            (
                Agent::Cursor,
                r#"{"version":1,"hooks":{"preToolUse":[{"matcher":"Shell","command":"my-linter","timeout":5}]}}"#,
            ),
            (
                Agent::Codex,
                r#"{"hooks":{"PreToolUse":[{"matcher":"^Bash$","hooks":[{"type":"command","command":"audit.sh"}]}]}}"#,
            ),
            (Agent::Copilot, r#"{"version":1,"hooks":{"preToolUse":[{"type":"command","exec":"lint","args":["x"]}]}}"#),
            (
                Agent::Gemini,
                r#"{"theme":"dark","hooks":{"BeforeTool":[{"matcher":"x","hooks":[{"name":"mine","type":"command","command":"mine"}]}]}}"#,
            ),
        ];
        for (agent, text) in user {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("hooks.json");
            std::fs::write(&path, text).unwrap();
            register(agent, &path, true).unwrap();
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(v.to_string().contains("pithio"), "{}: not installed", agent.name());
            let n = unregister(agent, &mut v);
            assert!(n >= 1, "{}", agent.name());
            let expected: Value = serde_json::from_str(text).unwrap();
            assert_eq!(v, expected, "{}: the user's own settings must come back unchanged", agent.name());
            assert_eq!(unregister(agent, &mut v), 0);
        }
    }

    #[test]
    fn init_replaces_an_earlier_pithio_entry_and_keeps_the_users_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        std::fs::write(
            &path,
            r#"{"version":1,"hooks":{"preToolUse":[
            {"matcher":"Shell","command":"& 'C:\\old\\pithio.exe' cursor-hook","timeout":5},
            {"matcher":"Shell","command":"my-linter","timeout":5}]}}"#,
        )
        .unwrap();
        register(Agent::Cursor, &path, true).unwrap();
        register(Agent::Cursor, &path, true).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let cmds: Vec<&str> =
            v["hooks"]["preToolUse"].as_array().unwrap().iter().map(|g| g["command"].as_str().unwrap()).collect();
        assert_eq!(cmds.len(), 2, "{cmds:?}");
        assert_eq!(cmds[0], "my-linter");
        assert!(cmds[1].ends_with("cursor-hook") && !cmds[1].contains("old"), "{cmds:?}");
    }

    #[test]
    fn gemini_preserves_shell_options_and_ignores_other_calls() {
        let mut event = json!({"hook_event_name":"BeforeTool", "tool_name":"run_shell_command",
            "tool_input":{"command":"git status", "dir_path":"src", "description":"inspect changes"}});
        let mut expected = event["tool_input"].clone();
        expected["command"] = json!(format!("{} run --agent gemini-cli -- git status", launcher()));
        assert_eq!(rewrite(Agent::Gemini, &event), Some(json!({"hookSpecificOutput":{"tool_input":expected}})));
        event["tool_input"]["command"] = json!("git diff | more");
        assert!(rewrite(Agent::Gemini, &event).is_none());
        event["tool_input"]["command"] = json!("git status");
        event["tool_name"] = json!("read_file");
        assert!(rewrite(Agent::Gemini, &event).is_none());
    }

    #[test]
    fn rewrites_only_supported_standalone_reads() {
        let mut e = json!({"hook_event_name":"PreToolUse","tool_name":"Bash",
                           "tool_input":{"command":"git show HEAD:fixtures/table.csv","description":"read table"}});
        let out = rewrite(Agent::Codex, &e).unwrap();
        let new_input = &out["hookSpecificOutput"]["updatedInput"];
        assert_eq!(
            new_input["command"],
            format!("{} run --agent codex -- git show HEAD:fixtures/table.csv", launcher())
        );
        assert_eq!(new_input["description"], "read table");
        for command in [
            "git diff | more",
            "git diff > out",
            "git status\nwhoami",
            "git reset",
            "pithio run -- git status",
            "pithio run --agent codex -- git status",
            "pithio more abc",
            "cd src; git diff",
            "npm run dev",
            "",
        ] {
            e["tool_input"]["command"] = json!(command);
            assert!(rewrite(Agent::Codex, &e).is_none(), "{command}");
        }
        let command = "Get-Content 'a b.csv' | Select-Object -First 400";
        e["tool_input"]["command"] = json!(command);
        let out = rewrite(Agent::Codex, &e).unwrap();
        let wrapped = out["hookSpecificOutput"]["updatedInput"]["command"].as_str().unwrap().to_string();
        let kind = if cfg!(windows) { "powershell" } else { "bash" };
        assert_eq!(
            wrapped,
            format!("{} run --agent codex --shell {kind} --hex {}", launcher(), crate::shell_wrap::hex(command))
        );
        assert!(rewrite(Agent::Copilot, &json!({"toolName": "bash", "toolArgs": {"command": command}})).is_none());
        e["tool_input"]["command"] = json!("git status");
        e["tool_name"] = json!("Read");
        assert!(rewrite(Agent::Codex, &e).is_none());
        e["tool_name"] = json!("Bash");
        e["hook_event_name"] = json!("PostToolUse");
        assert!(rewrite(Agent::Codex, &e).is_none());
    }

    #[test]
    fn a_command_with_a_codex_rule_is_left_to_codex() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".codex/rules")).unwrap();
        let mut e = json!({"hook_event_name":"PreToolUse","tool_name":"Bash","cwd":repo.path(),
                           "tool_input":{"command":"gh pr view 12 --json title"}});
        assert!(rewrite(Agent::Codex, &e).is_some());
        let rule = r#"prefix_rule(pattern = ["gh", "pr", "view"], decision = "prompt")"#;
        std::fs::write(repo.path().join(".codex/rules/team.rules"), rule).unwrap();
        assert!(rewrite(Agent::Codex, &e).is_none());
        e["tool_input"]["command"] = json!("git log -n 5 && gh pr view 12");
        assert!(rewrite(Agent::Codex, &e).is_none());
        e["tool_input"]["command"] = json!("git log -n 5");
        assert!(rewrite(Agent::Codex, &e).is_some());
    }

    #[test]
    fn installation_preserves_other_hooks_and_rejects_malformed_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        let other = json!({"matcher":"other","hooks":[]});
        let cfg = json!({"description":"shared", "hooks":{"PreToolUse":[other],"SessionStart":[]}});
        std::fs::write(&path, cfg.to_string()).unwrap();
        register(Agent::Codex, &path, true).unwrap();
        let once = std::fs::read(&path).unwrap();
        register(Agent::Codex, &path, true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), once);
        let after: Value = serde_json::from_slice(&once).unwrap();
        assert_eq!(after["description"], "shared");
        let note = after["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!((note.len(), &note[0]["matcher"]), (1, &json!("^compact$")));
        assert!(note[0]["hooks"][0]["command"].as_str().unwrap().ends_with("codex-session-hook"));
        assert_eq!(after["hooks"]["PreToolUse"][0], other);
        assert_eq!(after["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        for invalid in ["{", "[]", "{\"hooks\":{\"PreToolUse\":false}}"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(register(Agent::Codex, &path, true).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn codex_is_called_by_name_when_pithio_is_first_on_path() {
        assert_eq!(command_line(Agent::Codex, r"C:\p q\pithio.exe", true), "pithio codex-hook");
    }

    #[cfg(windows)]
    #[test]
    fn without_a_name_on_path_codex_keeps_the_cmd_form_and_cursor_the_powershell_form() {
        assert_eq!(command_line(Agent::Codex, r"C:\p q\pithio.exe", false), r#""C:\p q\pithio.exe" codex-hook"#);
        assert_eq!(command_line(Agent::Cursor, r"C:\p q\pithio.exe", false), r"& 'C:\p q\pithio.exe' cursor-hook");
    }

    #[cfg(windows)]
    #[test]
    fn codex_hooks_are_checked_under_cmd_and_powershell() {
        let shells = |a| shells_for_hooks(a, "x").into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(shells(Agent::Codex), ["cmd.exe", "PowerShell"]);
        assert_eq!(shells(Agent::Cursor), ["PowerShell"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_cmd_only_command_is_reported_under_powershell() {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let line = format!(r#""{root}\System32\whoami.exe" /?"#);
        let event = json!({});
        let entry = json!({});
        let err = run_probe(powershell_for_hooks(&line), "PowerShell", &event, &entry).unwrap_err();
        assert!(err.contains("fails in the agent's shell under PowerShell"), "{err}");
        let cmd = shells_for_hooks(Agent::Codex, &line).into_iter().find(|(n, _)| *n == "cmd.exe").unwrap().1;
        let err = run_probe(cmd, "cmd.exe", &event, &entry).unwrap_err();
        assert!(!err.contains("fails in the agent's shell"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn cursor_runs_any_read_only_command_through_pithio_in_powershell() {
        let event = json!({"hook_event_name": "preToolUse", "tool_name": "Shell",
            "tool_input": {"command": "git log --oneline -n 5", "cwd": "", "timeout": 30000}});
        let reply = rewrite(Agent::Cursor, &event).unwrap();
        let command = reply["updated_input"]["command"].as_str().unwrap();
        assert!(command.contains(" run --agent cursor") && command.contains("--shell powershell --hex"), "{command}");
        assert_eq!(reply["updated_input"]["timeout"], 30000);
        let write = json!({"hook_event_name": "preToolUse", "tool_name": "Shell",
            "tool_input": {"command": "Remove-Item notes.txt"}});
        assert!(rewrite(Agent::Cursor, &write).is_none());
    }
}
