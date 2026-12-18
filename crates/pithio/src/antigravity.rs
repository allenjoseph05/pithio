use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

const NAME: &str = "pithio";

pub(crate) fn user_config(home: &Path) -> PathBuf {
    home.join(".gemini").join("config").join("hooks.json")
}

pub(crate) fn project_config(project: &Path) -> PathBuf {
    project.join(".agents").join("hooks.json")
}

fn command_line(exe: &str, by_name: bool) -> String {
    if by_name {
        "pithio antigravity-hook".into()
    } else if cfg!(windows) {
        format!("\"{exe}\" antigravity-hook")
    } else {
        let escaped = exe.replace('\'', &format!("'{}''", char::from(92)));
        format!("'{escaped}' antigravity-hook")
    }
}

fn entry(command: &str) -> Value {
    json!({"PostToolUse": [{"matcher": "run_command", "hooks": [{"type": "command", "command": command, "timeout": 30}]}]})
}

fn read(path: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(Map::new()),
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(format!("{} is not a JSON object", path.display())),
            Err(e) => Err(format!("{} is not valid JSON: {e}", path.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn write(path: &Path, config: &Map<String, Value>) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    text.push('\n');
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    tmp.persist(path).map(|_| ()).map_err(|e| e.error.to_string())
}

pub(crate) fn register(path: &Path) -> Result<(), String> {
    let exe = crate::shell_hook::hook_exe()?;
    let command = command_line(&exe, crate::shell_hook::runs_by_name(&exe));
    let mut config = read(path)?;
    config.insert(NAME.into(), entry(&command));
    write(path, &config)
}

pub(crate) fn remove(path: &Path) -> Result<bool, String> {
    let mut config = read(path)?;
    if config.remove(NAME).is_none() {
        return Ok(false);
    }
    if config.is_empty() {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    } else {
        write(path, &config)?;
    }
    Ok(true)
}

fn hook_command(path: &Path) -> Result<String, String> {
    let config = read(path)?;
    config
        .get(NAME)
        .and_then(|h| h["PostToolUse"].as_array())
        .into_iter()
        .flatten()
        .filter(|g| g["matcher"] == "run_command")
        .flat_map(|g| g["hooks"].as_array().cloned().unwrap_or_default())
        .find_map(|h| h["command"].as_str().map(str::to_string))
        .ok_or_else(|| "no pithio hook in the file; rerun `pithio setup antigravity`".into())
}

fn shell(line: &str) -> std::process::Command {
    if cfg!(windows) {
        let mut c = std::process::Command::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.arg("/C").raw_arg(line);
        }
        #[cfg(not(windows))]
        c.args(["/C", line]);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", line]);
        c
    }
}

pub(crate) fn probe(path: &Path) -> Result<(), String> {
    let line = hook_command(path)?;
    let home = tempfile::tempdir().map_err(|e| e.to_string())?;
    let log: String =
        (1..=400).map(|i| format!("2026-12-18 10:00:{:02} INFO worker {i} processed batch {i}\n", i % 60)).collect();
    let event = json!({"hookEventName": "PostToolUse", "conversationId": "doctor", "lastUserInput": "which batches ran",
        "toolCall": {"id": "t1", "name": "run_command", "args": {"CommandLine": "cat worker.log"}},
        "stepIdx": 1, "result": log, "error": ""});
    let mut child = shell(&line)
        .env("PITHIO_HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the hook: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(event.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    match reply["overwriteResult"].as_str() {
        Some(text) if text.len() < log.len() => Ok(()),
        _ => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            if first.is_empty() {
                Err("a long command output came back unchanged".into())
            } else {
                Err(format!("the hook command fails in Antigravity's shell: {first}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_keeps_other_hooks_and_remove_takes_only_pithio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        std::fs::write(&path, r#"{"my-linter": {"PostToolUse": [{"matcher": "run_command", "hooks": []}]}}"#).unwrap();
        register(&path).unwrap();
        let config = read(&path).unwrap();
        assert!(config.contains_key("my-linter") && config.contains_key(NAME));
        assert_eq!(config[NAME]["PostToolUse"][0]["matcher"], "run_command");
        assert!(hook_command(&path).unwrap().ends_with("antigravity-hook"));
        assert!(remove(&path).unwrap());
        let config = read(&path).unwrap();
        assert!(config.contains_key("my-linter") && !config.contains_key(NAME));
        assert!(!remove(&path).unwrap());
    }

    #[test]
    fn a_file_left_empty_is_deleted_and_bad_json_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        register(&path).unwrap();
        assert!(remove(&path).unwrap());
        assert!(!path.exists());
        std::fs::write(&path, "{not json").unwrap();
        assert!(register(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
    }

    #[test]
    fn the_command_runs_in_cmd_and_sh() {
        assert_eq!(command_line("x", true), "pithio antigravity-hook");
        if cfg!(windows) {
            let exe = ["C:", "p q", "pithio.exe"].join(&char::from(92).to_string());
            assert_eq!(command_line(&exe, false), format!("\"{exe}\" antigravity-hook"));
        } else {
            assert_eq!(command_line("/a b/pithio", false), "'/a b/pithio' antigravity-hook");
        }
    }
}
