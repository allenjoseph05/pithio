//! Codex's own command rules (`rules/*.rules`), as far as the hook needs them. A rewritten command no longer matches the
//! rule written for it, so a command whose program has a "prompt" or "forbidden" rule is left to Codex unchanged.

use std::path::{Path, PathBuf};

fn quoted(text: &str, word: &str) -> bool {
    text.contains(&format!("\"{word}\"")) || text.contains(&format!("'{word}'"))
}

fn restricts(rules: &str, program: &str) -> bool {
    rules
        .split("prefix_rule")
        .any(|rule| (quoted(rule, "prompt") || quoted(rule, "forbidden")) && quoted(rule, program))
}

fn files(home: &Path, cwd: Option<&Path>) -> Vec<PathBuf> {
    let project = cwd.into_iter().flat_map(Path::ancestors).map(|d| d.join(".codex"));
    let mut out = vec![PathBuf::from("/etc/codex/requirements.toml")];
    for dir in [home.to_path_buf(), PathBuf::from("/etc/codex")].into_iter().chain(project) {
        let found = std::fs::read_dir(dir.join("rules")).into_iter().flatten().flatten().map(|e| e.path());
        out.extend(found.filter(|p| p.extension().is_some_and(|x| x == "rules")));
    }
    out
}

/// True when a rule asks before, or forbids, some command of one of these programs.
pub fn restricted(programs: &[String], home: &Path, cwd: Option<&Path>) -> bool {
    files(home, cwd)
        .iter()
        .filter_map(|f| std::fs::read(f).ok())
        .any(|rules| programs.iter().any(|p| restricts(&String::from_utf8_lossy(&rules), p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_programs_with_a_restricting_rule_are_left_to_codex() {
        let dir = tempfile::tempdir().unwrap();
        let (home, repo) = (dir.path().join("home"), dir.path().join("repo"));
        std::fs::create_dir_all(home.join("rules")).unwrap();
        std::fs::create_dir_all(repo.join(".codex/rules")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            home.join("rules/default.rules"),
            "prefix_rule(pattern=[\"git\", \"push\"], decision=\"allow\")\n\
             prefix_rule(pattern=[\"gh\", [\"api\", \"pr\"]], decision=\"prompt\")\n",
        )
        .unwrap();
        std::fs::write(
            repo.join(".codex/rules/a.rules"),
            "prefix_rule(\n pattern = ['npm'],\n decision = 'forbidden')",
        )
        .unwrap();
        let check = |p: &str, cwd: Option<&Path>| restricted(&[p.to_string()], &home, cwd);
        let src = repo.join("src");
        assert!(check("gh", None));
        assert!(!check("git", Some(&src)));
        assert!(check("npm", Some(&src)));
        assert!(!check("npm", None));
    }
}
