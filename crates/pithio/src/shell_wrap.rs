//! Which agent shell commands pithio may run on the agent's behalf (`pithio run --shell KIND --hex COMMAND`).
//!
//! A pre-command hook can only rewrite the command line. pithio then re-runs the original command, unchanged, in the
//! same shell the agent would have used, and shortens what it prints. That is only safe for commands that end on
//! their own, print something meant to be read, and do not change the agent's shell (working directory, variables).
//! The rules below accept a command only when every part of it is known to be such a command; anything else keeps
//! the agent's own execution.

/// How the agent runs a command, so the wrapped run behaves the same way.
#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(clippy::enum_variant_names)]
pub enum Shell {
    PowerShell,
    PowerShellNoProfile,
    Bash,
    BashLogin,
}

impl Shell {
    pub fn name(self) -> &'static str {
        match self {
            Shell::PowerShell => "powershell",
            Shell::PowerShellNoProfile => "powershell-noprofile",
            Shell::Bash => "bash",
            Shell::BashLogin => "bash-login",
        }
    }

    pub fn parse(s: &str) -> Option<Shell> {
        [Shell::PowerShell, Shell::PowerShellNoProfile, Shell::Bash, Shell::BashLogin]
            .into_iter()
            .find(|k| k.name() == s)
    }

    /// Program and arguments that run `command` the way the agent does.
    pub fn argv(self, command: &str) -> (&'static str, Vec<String>) {
        match self {
            Shell::PowerShell => ("powershell.exe", vec!["-Command".into(), command.into()]),
            Shell::PowerShellNoProfile => {
                ("powershell.exe", vec!["-NoProfile".into(), "-Command".into(), command.into()])
            }
            Shell::Bash => ("bash", vec!["-c".into(), command.into()]),
            Shell::BashLogin => ("bash", vec!["-lc".into(), command.into()]),
        }
    }

    fn powershell(self) -> bool {
        matches!(self, Shell::PowerShell | Shell::PowerShellNoProfile)
    }
}

pub const MAX_COMMAND: usize = 4000;

pub fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> =
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

fn segments(command: &str, shell: Shell) -> Option<Vec<(String, bool)>> {
    let mut out = Vec::new();
    let (mut cur, mut piped) = (String::new(), false);
    let (mut quote, mut depth) = (None::<char>, 0i32);
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        let escape = if shell.powershell() { '`' } else { '\\' };
        if c == escape && quote != Some('\'') {
            cur.push(c);
            cur.push(chars.next()?);
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            cur.push(c);
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                cur.push(c);
            }
            '{' | '(' => {
                depth += 1;
                cur.push(c);
            }
            '}' | ')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
                cur.push(c);
            }
            '&' if cur.ends_with('>') || chars.peek() == Some(&'>') => cur.push(c),
            '|' | ';' | '&' | '\n' if depth == 0 => {
                let doubled = (c == '|' || c == '&') && chars.peek() == Some(&c);
                if doubled {
                    chars.next();
                    if shell.powershell() {
                        return None;
                    }
                } else if c == '&' {
                    return None;
                }
                out.push((std::mem::take(&mut cur), piped));
                piped = c == '|' && !doubled;
            }
            _ => cur.push(c),
        }
    }
    if quote.is_some() || depth != 0 {
        return None;
    }
    out.push((cur, piped));
    Some(out.into_iter().map(|(s, p)| (s.trim().to_string(), p)).filter(|(s, _)| !s.is_empty()).collect())
}

fn words(segment: &str) -> Vec<String> {
    segment.split_whitespace().map(|w| w.trim_matches(|c| c == '\'' || c == '"').to_ascii_lowercase()).collect()
}

fn program(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(base)
        .to_string()
}

const READERS: &[&str] = &[
    "rg",
    "grep",
    "egrep",
    "fgrep",
    "findstr",
    "cat",
    "type",
    "get-content",
    "gc",
    "select-string",
    "sls",
    "ls",
    "dir",
    "get-childitem",
    "gci",
    "tree",
    "fd",
    "sed",
    "awk",
    "head",
    "tail",
    "wc",
    "sort",
    "uniq",
    "jq",
    "yq",
    "diff",
    "cmp",
    "du",
    "df",
    "stat",
    "file",
    "nl",
    "cut",
    "tr",
    "xxd",
    "od",
    "measure-object",
    "get-item",
    "gi",
    "test-path",
    "resolve-path",
    "get-filehash",
    "format-hex",
    "echo",
    "write-output",
    "printf",
    "pytest",
    "ruff",
    "mypy",
    "pyright",
    "tsc",
    "eslint",
    "jest",
    "phpunit",
    "rspec",
    "ctest",
    "go",
    "cargo",
    "dotnet",
    "mvn",
    "mvnw",
    "gradle",
    "gradlew",
    "make",
    "npm",
    "pnpm",
    "yarn",
    "npx",
    "bun",
    "docker",
    "kubectl",
    "gh",
    "terraform",
    "helm",
    "git",
    "python",
    "python3",
    "py",
    "composer",
    "bundle",
    "swift",
    "cmake",
    "vitest",
    "prettier",
];
const FILTERS: &[&str] = &[
    "select-object",
    "select",
    "where-object",
    "where",
    "?",
    "foreach-object",
    "%",
    "sort-object",
    "group-object",
    "measure-object",
    "format-table",
    "ft",
    "format-list",
    "fl",
    "out-string",
    "convertto-json",
    "convertfrom-json",
    "select-string",
    "sls",
    "head",
    "tail",
    "grep",
    "egrep",
    "rg",
    "findstr",
    "sed",
    "awk",
    "sort",
    "uniq",
    "wc",
    "jq",
    "cut",
    "tr",
    "nl",
];
fn endless(prog: &str, arg: &str) -> bool {
    match arg {
        "--watch" | "--watchall" | "-wait" | "--continuous" => true,
        "--follow" => prog != "git",
        "-f" => matches!(prog, "tail" | "docker" | "kubectl"),
        "-w" => matches!(prog, "tsc" | "kubectl"),
        "-t" | "run" | "bootrun" => matches!(prog, "gradle" | "gradlew"),
        "spring-boot:run" | "exec:java" | "jetty:run" | "quarkus:dev" => matches!(prog, "mvn" | "mvnw"),
        _ => false,
    }
}

const STATEFUL: &[&str] = &[
    "cd",
    "chdir",
    "pushd",
    "popd",
    "set-location",
    "sl",
    "push-location",
    "pop-location",
    "export",
    "unset",
    "set",
    "setx",
    "source",
    ".",
    "alias",
    "set-alias",
    "function",
    "set-variable",
    "import-module",
    "start-process",
    "start-job",
    "nohup",
    "exit",
];

fn subcommand_ok(prog: &str, w: &[String]) -> bool {
    let sub = w.get(1).map(String::as_str).unwrap_or("");
    let sub2 = w.get(2).map(String::as_str).unwrap_or("");
    match prog {
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(sub, "test" | "t" | "ls" | "list" | "outdated" | "audit" | "why" | "view" | "info")
                || (sub == "run" && matches!(sub2, "test" | "lint" | "build" | "typecheck" | "check" | "type-check"))
        }
        "npx" => {
            matches!(sub, "tsc" | "eslint" | "jest" | "prettier")
                || (sub == "vitest" && w.iter().any(|x| x == "run" || x == "--run"))
        }
        "vitest" => w.iter().any(|x| x == "run" || x == "--run"),
        "python" | "python3" | "py" => {
            sub == "-m"
                && matches!(sub2, "pytest" | "mypy" | "ruff" | "unittest" | "compileall" | "pip")
                && (sub2 != "pip" || matches!(w.get(3).map(String::as_str), Some("list" | "show" | "freeze" | "check")))
        }
        "go" => {
            matches!(sub, "test" | "build" | "vet" | "list" | "version" | "env")
                || (sub == "mod" && matches!(sub2, "graph" | "why" | "verify"))
        }
        "cargo" => {
            matches!(sub, "build" | "check" | "test" | "clippy" | "tree" | "fmt" | "doc" | "metadata" | "nextest")
        }
        "dotnet" => matches!(sub, "build" | "test" | "list" | "restore" | "--info" | "--version"),
        "docker" => {
            matches!(sub, "ps" | "images" | "inspect" | "logs" | "build" | "version" | "info")
                || (sub == "compose" && matches!(sub2, "ps" | "logs" | "config" | "images"))
        }
        "kubectl" => {
            matches!(sub, "get" | "describe" | "logs" | "top" | "events" | "explain" | "version" | "api-resources")
        }
        "gh" => {
            matches!(
                (sub, sub2),
                ("run", "view" | "list")
                    | ("pr", "view" | "list" | "diff" | "checks")
                    | ("issue", "view" | "list")
                    | ("repo", "view")
                    | ("workflow", "view" | "list")
                    | ("release", "view" | "list")
            ) || sub == "api"
        }
        "terraform" => matches!(sub, "plan" | "show" | "validate" | "output" | "version" | "providers"),
        "helm" => matches!(sub, "list" | "status" | "template" | "get" | "lint" | "version"),
        "git" => {
            matches!(
                sub,
                "status"
                    | "diff"
                    | "log"
                    | "show"
                    | "ls-files"
                    | "blame"
                    | "grep"
                    | "branch"
                    | "tag"
                    | "remote"
                    | "rev-parse"
                    | "shortlog"
                    | "describe"
                    | "reflog"
                    | "ls-tree"
                    | "cat-file"
                    | "range-diff"
                    | "whatchanged"
            ) || (sub == "stash" && sub2 == "list")
        }
        "make" => !matches!(sub, "dev" | "serve" | "watch" | "run" | "start" | "up"),
        "composer" => matches!(sub, "install" | "update" | "show" | "outdated" | "validate" | "test"),
        "bundle" => {
            matches!(sub, "install" | "list" | "outdated") || (sub == "exec" && matches!(sub2, "rspec" | "rake"))
        }
        "swift" => matches!(sub, "build" | "test"),
        "cmake" => sub == "--build",
        _ => true,
    }
}

/// True when pithio may run this command for the agent, in `shell`, and shorten its output.
pub fn eligible(command: &str, shell: Shell) -> bool {
    if command.is_empty() || command.len() > MAX_COMMAND || command.contains("pithio") {
        return false;
    }
    if !shell.powershell() && (command.contains('`') || command.contains("<(") || command.contains(">(")) {
        return false;
    }
    let merged = ["2>&1", "1>&2", ">&2", "2>/dev/null", "2>$null", "2> $null"]
        .iter()
        .fold(command.to_string(), |c, m| c.replace(m, ""));
    if merged.contains('>') {
        return false;
    }
    let Some(segs) = segments(command, shell) else { return false };
    if segs.is_empty() {
        return false;
    }
    for (seg, piped) in &segs {
        let w = words(seg);
        let Some(first) = w.first() else { return false };
        if first.starts_with('$') || (first.contains('=') && !first.starts_with('-')) {
            return false;
        }
        let prog = program(first);
        if STATEFUL.contains(&prog.as_str()) {
            return false;
        }
        let allowed = READERS.contains(&prog.as_str()) || (*piped && FILTERS.contains(&prog.as_str()));
        if !allowed || !subcommand_ok(&prog, &w) || w.iter().skip(1).any(|x| endless(&prog, x)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let c = "Get-Content 'a b.txt' | Select-Object -First 5 # é";
        assert_eq!(unhex(&hex(c)).as_deref(), Some(c));
        assert!(hex(c).bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn finite_reads_builds_and_tests_are_eligible() {
        let ps = Shell::PowerShell;
        for c in [
            "Get-Content items.csv | Select-Object -First 400",
            "rg -n \"fn main\" crates",
            "git log -p -3",
            "cargo test -p core 2>&1 | Select-String -Pattern 'FAILED|error'",
            "npm test",
            "npm run lint",
            "python -m pytest -q tests",
            "go test ./...",
            "dotnet test",
            "gh run view 123 --log-failed",
            "kubectl get pods -A",
            "Get-ChildItem -Recurse src | Select-Object FullName",
            "git diff; git status --short",
            "grep -f patterns.txt notes.md",
            "sed -n '1,80p' src/main.rs",
        ] {
            assert!(eligible(c, ps), "{c}");
        }
        assert!(eligible("cargo test 2>&1 | tail -n 50 && git status", Shell::Bash));
        assert!(eligible("sed -n '1,80p' 'src/main.rs' | nl", Shell::BashLogin));
    }

    #[test]
    fn state_changes_endless_and_unknown_commands_are_not() {
        let ps = Shell::PowerShell;
        for c in [
            "cd src; Get-Content a.txt",
            "Set-Location src",
            "$x = Get-Content a.txt",
            "$env:FOO='1'; npm test",
            "npm run dev",
            "npm start",
            "cargo run",
            "tail -f app.log",
            "Get-Content app.log -Wait",
            "kubectl logs -f pod",
            "docker logs --follow web",
            "npm run watch",
            "vitest",
            "npx vitest",
            "node server.js",
            "python app.py",
            "git add -p",
            "git rebase -i HEAD~3",
            "git commit -m x",
            "Start-Process notepad",
            "& 'C:\\tool.exe' --x",
            "Get-Content a.txt && npm test",
            "Get-Content 'unterminated",
            "pithio more abc",
            "Remove-Item a.txt",
            "rg x | more",
            "gh run watch 123",
            "docker compose up",
            "kubectl port-forward svc/a 80",
        ] {
            assert!(!eligible(c, ps), "{c}");
        }
        for c in ["export X=1 && cargo test", "X=1 cargo test", "cargo test &", "cat $(ls) `id`", "cd /tmp && ls"] {
            assert!(!eligible(c, Shell::Bash), "{c}");
        }
    }

    #[test]
    fn shells_run_commands_as_the_agents_do() {
        assert_eq!(Shell::PowerShell.argv("x").1, vec!["-Command", "x"]);
        assert_eq!(Shell::PowerShellNoProfile.argv("x").1, vec!["-NoProfile", "-Command", "x"]);
        assert_eq!(Shell::BashLogin.argv("x"), ("bash", vec!["-lc".to_string(), "x".to_string()]));
        assert_eq!(Shell::parse("bash-login"), Some(Shell::BashLogin));
    }
}
