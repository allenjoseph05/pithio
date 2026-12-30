//! The command names pithio knows, and what it says about one it does not know.

const FOR_USERS: &[&str] = &[
    "setup",
    "remove",
    "run",
    "serve",
    "hook",
    "more",
    "recall",
    "q",
    "grep",
    "status",
    "stats",
    "gain",
    "show",
    "audit",
    "diagnose",
    "proxy",
    "dashboard",
    "off",
    "on",
    "forget",
    "doctor",
    "rules",
    "init",
    "uninstall",
    "help",
];

const FOR_AGENTS: &[&str] = &[
    "antigravity-hook",
    "codex-hook",
    "codex-session-hook",
    "copilot-hook",
    "copilot-post-hook",
    "copilot-prompt-hook",
    "cursor-hook",
    "devin-hook",
    "droid-hook",
    "filter",
    "gemini-hook",
    "gemini-post-hook",
    "recall-note",
    "session-hook",
    "vibe-hook",
];

/// What to tell a user whose first argument is not a command. None if it is one (its arguments were wrong), if it is
/// an option, or if there is no argument.
pub fn unknown(args: &[&str]) -> Option<String> {
    let word = *args.first()?;
    if word.is_empty() || word.starts_with('-') || FOR_USERS.contains(&word) || FOR_AGENTS.contains(&word) {
        return None;
    }
    let suggestion = closest(word).map(|c| format!(". Did you mean '{c}'?")).unwrap_or_default();
    Some(format!("pithio: unknown command '{word}'{suggestion}\nRun 'pithio --help' to see all commands."))
}

fn closest(word: &str) -> Option<&'static str> {
    let word = word.to_lowercase();
    let length = word.chars().count();
    let allowed = if length < 8 { 1 } else { 2 };
    FOR_USERS
        .iter()
        .map(|command| (distance(&word, command), *command))
        .filter(|(edits, _)| *edits <= allowed && *edits < length)
        .min_by_key(|(edits, _)| *edits)
        .map(|(_, command)| if command == "uninstall" { "remove" } else { command })
}

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    d[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        d[i][0] = i;
        for j in 1..=b.len() {
            let replaced = d[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = replaced.min(d[i - 1][j] + 1).min(d[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_inserted_removed_replaced_and_swapped_letters() {
        assert_eq!(distance("status", "status"), 0);
        assert_eq!(distance("satus", "status"), 1);
        assert_eq!(distance("statuss", "status"), 1);
        assert_eq!(distance("ststus", "status"), 1);
        assert_eq!(distance("dashbaord", "dashboard"), 1);
        assert_eq!(distance("", "more"), 4);
        assert_eq!(distance("more", ""), 4);
        assert_eq!(distance("kitten", "sitting"), 3);
    }

    #[test]
    fn a_typo_gets_the_command_that_was_meant() {
        for (typed, meant) in [
            ("satus", "status"),
            ("dashbaord", "dashboard"),
            ("dahsbord", "dashboard"),
            ("unistall", "remove"),
            ("porxy", "proxy"),
            ("mroe", "more"),
            ("gan", "gain"),
            ("rn", "run"),
            ("server", "serve"),
            ("Setup", "setup"),
        ] {
            assert_eq!(closest(typed), Some(meant), "{typed}");
        }
    }

    #[test]
    fn a_word_close_to_no_command_gets_no_suggestion() {
        for typed in ["frobnicate", "x", "ls", "list", "start", "version", "codex-hok"] {
            assert_eq!(closest(typed), None, "{typed}");
        }
    }

    #[test]
    fn install_is_not_answered_with_its_opposite() {
        assert_eq!(closest("install"), None);
    }

    #[test]
    fn only_a_word_that_is_no_command_is_called_unknown() {
        assert_eq!(unknown(&[]), None);
        assert_eq!(unknown(&[""]), None);
        assert_eq!(unknown(&["--hlep"]), None);
        assert_eq!(unknown(&["status", "extra"]), None);
        assert_eq!(unknown(&["codex-hook", "extra"]), None);
        assert!(unknown(&["satus", "extra"]).is_some());
    }

    #[test]
    fn help_lists_every_user_command_within_80_columns() {
        for command in FOR_USERS.iter().filter(|c| !["help", "hook"].contains(*c)) {
            let listed = crate::HELP.lines().any(|line| line.split_whitespace().any(|word| word == *command));
            assert!(listed, "{command} is missing from --help");
        }
        for line in crate::HELP.lines() {
            assert!(line.chars().count() <= 80, "{line}");
        }
        for agent_command in FOR_AGENTS {
            assert!(!crate::HELP.contains(agent_command), "{agent_command} must not be in --help");
        }
    }

    #[test]
    fn every_command_in_the_usage_line_is_known() {
        let listed = crate::USAGE.trim_start_matches("usage: pithio ").split(" | ");
        for command in listed.map(|part| part.split(' ').next().unwrap()).filter(|c| !c.starts_with('-')) {
            assert!(FOR_USERS.contains(&command), "{command}");
        }
    }
}
