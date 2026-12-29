use std::path::Path;
use std::process::Command;

fn pithio(home: &Path, args: &[&str]) -> String {
    let exe = Path::new(env!("CARGO_BIN_EXE_pithio"));
    let path = std::env::join_paths(
        std::iter::once(exe.parent().unwrap().to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let out = Command::new(exe)
        .args(args)
        .env("PATH", path)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home.join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("PITHIO_HOME", home.join(".pithio"))
        .env("CODEX_HOME", home.join(".codex"))
        .env("COPILOT_HOME", home.join(".copilot"))
        .env_remove("HERMES_HOME")
        .env_remove("CLAUDE_CODE_GIT_BASH_PATH")
        .current_dir(home)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

#[test]
fn every_agent_hook_and_plugin_works_the_way_its_agent_runs_it() {
    let home = tempfile::tempdir().unwrap();
    let agents = [
        "claude-code",
        "codex",
        "cursor",
        "copilot",
        "gemini",
        "droid",
        "devin",
        "vibe",
        "pi",
        "omp",
        "opencode",
        "hermes",
        "antigravity",
    ];
    let mut args = vec!["setup"];
    args.extend(agents);
    let setup = pithio(home.path(), &args);
    assert_eq!(setup.matches("  done  ").count(), agents.len(), "{setup}");
    assert!(setup.contains("Codex: its sandbox may now write pithio's data folder"), "{setup}");
    let report = pithio(home.path(), &["doctor"]);
    assert!(
        report.lines().any(|l| l.trim_start().starts_with("ok") && l.contains("Codex: its sandbox can keep")),
        "Codex's sandbox cannot keep what pithio shortens:\n{report}"
    );
    for name in [
        "Claude Code",
        "Cursor",
        "GitHub Copilot CLI",
        "Gemini CLI",
        "Factory Droid",
        "Devin CLI",
        "Mistral Vibe",
        "Antigravity",
    ] {
        assert!(
            report.lines().any(|l| l.trim_start().starts_with("ok") && l.contains(name) && l.contains("hook works")),
            "{name} hook does not work:\n{report}"
        );
    }
    for name in ["Pi", "OpenCode"] {
        assert!(
            report.lines().any(|l| l.trim_start().starts_with("ok")
                && l.contains(&format!("{name} ("))
                && l.contains("plugin works")),
            "{name} plugin does not work:\n{report}"
        );
    }
    let fails: Vec<&str> = report.lines().filter(|l| l.trim_start().starts_with("FAIL")).collect();
    assert!(
        fails.iter().all(|l| l.contains("Codex has not approved it") || l.contains("Hermes has not enabled it")),
        "only the steps that need a person may fail on a fresh machine:\n{report}"
    );
    assert!(
        fails.iter().any(|l| l.contains("Codex has not approved it")),
        "an unapproved Codex hook is reported:\n{report}"
    );
}
