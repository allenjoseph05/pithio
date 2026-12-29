//! Which agent shell commands pithio may run on the agent's behalf (`pithio run --shell KIND --hex COMMAND`).
//!
//! A pre-command hook can only rewrite the command line. pithio then re-runs the original command, unchanged, in the
//! same shell the agent would have used, and shortens what it prints. That is only safe for commands that end on
//! their own, print something meant to be read, and do not change the agent's shell (working directory, variables).
//! Arguments that make a known program write, delete or run something else are refused in `shell_reads`.
//! The rules below accept a command only when every part of it is known to be such a command; anything else keeps
//! the agent's own execution.

use crate::shell_reads::only_reads;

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

fn block_only_reads(block: &str) -> bool {
    let inner = block[1..block.len() - 1].trim();
    inner.starts_with("$_") && !inner.contains(|c| "(){}[]=;|&`@\n".contains(c))
}

fn word_break(c: Option<&char>) -> bool {
    c.is_none_or(|c| c.is_whitespace() || ";|&".contains(*c))
}

fn words(segment: &str, shell: Shell) -> Option<Vec<String>> {
    let ps = shell.powershell();
    let escape = if ps { '`' } else { '\\' };
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut quote = None::<char>;
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if ps && "\u{2018}\u{2019}\u{201a}\u{201b}\u{201c}\u{201d}\u{201e}\u{2013}\u{2014}\u{2015}".contains(c) {
            return None;
        }
        if quote == Some('\'') {
            if c == '\'' {
                quote = None;
            } else {
                cur.get_or_insert_default().push(c);
            }
            continue;
        }
        if c == escape {
            let next = chars.next()?;
            let kept = !ps && quote.is_some() && !"$`\"\\\n".contains(next);
            let word = cur.get_or_insert_default();
            if kept {
                word.push(c);
            }
            if next != '\n' {
                word.push(next);
            }
            continue;
        }
        if c == '$' {
            let literal = chars.peek().is_none_or(|n| n.is_whitespace() || "\"|/)".contains(*n));
            if !literal {
                return None;
            }
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                cur.get_or_insert_default().push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                cur.get_or_insert_default();
            }
            '{' if ps && cur.is_none() => {
                let mut block = String::from(c);
                let mut depth = 1;
                while depth > 0 {
                    let next = chars.next()?;
                    depth += i32::from(next == '{') - i32::from(next == '}');
                    block.push(next);
                }
                if !block_only_reads(&block) || !word_break(chars.peek()) {
                    return None;
                }
                out.push(block);
            }
            '{' | '}' if !ps && cur.as_ref().is_some_and(|w| !w.is_empty() && !w.starts_with('-')) => {
                cur.get_or_insert_default().push(c)
            }
            '{' | '}' | '(' | ')' => return None,
            '#' | '@' if cur.is_none() => return None,
            c if c.is_ascii_whitespace() => out.extend(cur.take()),
            _ => cur.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    out.extend(cur);
    Some(out)
}

fn trusted_location(word: &str, prog: &str) -> bool {
    const INSTALLED: &[&str] = &["/bin/", "/usr/bin/", "/usr/local/bin/", "/opt/homebrew/bin/"];
    const PROJECT: &[&str] = &[
        "gradlew", "mvnw", "eslint", "jest", "tsc", "prettier", "vitest", "phpunit", "rspec", "pytest", "mypy", "ruff",
        "python", "python3",
    ];
    !word.contains(['/', '\\'])
        || PROJECT.contains(&prog)
        || INSTALLED.iter().any(|dir| word.strip_prefix(dir).is_some_and(|rest| !rest.contains('/')))
}

fn without_merges(command: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = command;
    while let Some(at) = rest.find('>') {
        let head = &rest[..at];
        let fd = head.len() - usize::from(head.ends_with(['1', '2']));
        let (tail, null) = (&rest[at + 1..], ["/dev/null", "$null", " $null"]);
        let len = if tail.starts_with("&1") || tail.starts_with("&2") {
            2
        } else if head.ends_with('2') {
            null.iter().find(|n| tail.starts_with(**n))?.len()
        } else {
            return None;
        };
        if !word_break(tail[len..].chars().next().as_ref()) {
            return None;
        }
        out.push_str(&head[..fd]);
        rest = &tail[len..];
    }
    out.push_str(rest);
    Some(out)
}

fn program(word: &str) -> String {
    let word = word.to_ascii_lowercase();
    let word = word.as_str();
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
    let cluster = arg.starts_with('-') && !arg.starts_with("--");
    if cluster && prog == "tail" && arg.contains(['f', 'F']) {
        return true;
    }
    let letters = cluster && arg[1..].bytes().all(|b| b.is_ascii_alphabetic());
    let follows = matches!(prog, "docker" | "kubectl") && arg.contains('f') || prog == "kubectl" && arg.contains('w');
    if letters && follows {
        return true;
    }
    let arg = arg.to_ascii_lowercase();
    match arg.split('=').next().unwrap_or("") {
        "--watch" | "--watchall" | "--watch-only" | "-wait" | "--continuous" => true,
        "--follow" => prog != "git",
        "-w" => prog == "tsc",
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
        "composer" => matches!(sub, "show" | "outdated" | "validate" | "test"),
        "bundle" => matches!(sub, "list" | "outdated") || (sub == "exec" && sub2 == "rspec"),
        "swift" => matches!(sub, "build" | "test"),
        "cmake" => sub == "--build",
        _ => true,
    }
}

/// The programs a command starts, by name.
pub fn programs(command: &str, shell: Shell) -> Vec<String> {
    let merged = without_merges(command).unwrap_or_else(|| command.to_string());
    let segments = segments(&merged, shell).unwrap_or_default();
    segments.iter().filter_map(|(s, _)| words(s, shell)?.first().map(|w| program(w))).collect()
}

/// True when pithio may run this command for the agent, in `shell`, and shorten its output.
pub fn eligible(command: &str, shell: Shell) -> bool {
    if command.is_empty() || command.len() > MAX_COMMAND || command.contains("pithio") {
        return false;
    }
    if !shell.powershell() && command.contains('`') {
        return false;
    }
    let Some(merged) = without_merges(command) else { return false };
    let Some(segs) = segments(&merged, shell) else { return false };
    if segs.is_empty() {
        return false;
    }
    for (seg, piped) in &segs {
        let Some(w) = words(seg, shell) else { return false };
        let Some(first) = w.first() else { return false };
        if first.starts_with('$') || (first.contains('=') && !first.starts_with('-')) {
            return false;
        }
        let prog = program(first);
        if STATEFUL.contains(&prog.as_str()) {
            return false;
        }
        let allowed = READERS.contains(&prog.as_str()) || (*piped && FILTERS.contains(&prog.as_str()));
        if matches!(prog.as_str(), "foreach-object" | "%") && !(w.len() == 2 && w[1].starts_with('{')) {
            return false;
        }
        if !allowed
            || !trusted_location(first, &prog)
            || !subcommand_ok(&prog, &w)
            || !only_reads(&prog, &w[1..])
            || w.iter().skip(1).any(|x| endless(&prog, x))
        {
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
            "Get-ChildItem | Where-Object { $_.Length -gt 100 }",
            "Get-ChildItem | ForEach-Object { $_.Name }",
        ] {
            assert!(eligible(c, ps), "{c}");
        }
        for c in [
            "git branch -a",
            "git branch --merged main",
            "git tag -l 'v1*'",
            "git remote -v",
            "git log --oneline --format='%h %s'",
            "git diff main...HEAD -- src",
            "gh api repos/a/b/issues --paginate",
            "gh api -X GET repos/a/b",
            "gh pr view 12 --json title",
            "make -j4 test",
            "make",
            "mvn -q test",
            "./gradlew :app:testDebugUnitTest --tests Foo",
            "cargo fmt --check",
            "ruff check src",
            "prettier --check .",
            "npx eslint src",
            "awk -F, '{print $1}' a.csv",
            "sort -k2 -n a.txt | uniq -c",
            "grep -rn \"foo$\" src/*.{ts,tsx}",
            "cmake --build build --target test -j 8",
            "go test ./... 2>/dev/null",
            "node_modules/.bin/eslint src",
            "/usr/bin/grep x a.txt",
            "rg -n 'a|b' src 2>&1 | head -5",
        ] {
            assert!(eligible(c, Shell::Bash), "{c}");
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
    fn commands_that_write_delete_publish_or_run_others_are_not() {
        for c in [
            "echo \"$(rm -rf x)\"",
            "echo $(rm x)",
            "awk 'BEGIN{system(\"rm x\")}'",
            "awk '{print | \"sh\"}' a",
            "cat f | awk '{system($0)}'",
            "fd -x rm",
            "fd . --exec rm",
            "gh api -X DELETE repos/a/b",
            "gh api -XDELETE repos/a/b",
            "gh api --method=PATCH repos/a/b",
            "gh api repos/a/b/issues -f title=x",
            "git branch -D main",
            "git branch new-name",
            "git tag -d v1",
            "git tag v2",
            "git remote remove origin",
            "git remote set-url origin x",
            "git reflog expire --expire=now --all",
            "git log --output=x",
            "git log --outp=x",
            "git diff --ext-diff",
            "git grep -O x",
            "git branch \"-\"D main",
            "git branch -{D,f} main",
            "sed -i s/a/b/ f",
            "sed -n p -i f",
            "sed '-'i s/a/b/ f",
            "sed '1e touch x' f",
            "ls | sed 's/x/y/e'",
            "sort -o x x",
            "sort -uo x x",
            "sort --out=x x",
            "tree -o x",
            "uniq a b",
            "uniq a 5",
            "xxd a b",
            "yq -i '.a=1' f",
            "rg --pre ./x a",
            "prettier --write .",
            "eslint --fix .",
            "ruff format .",
            "cargo fmt",
            "cargo clippy --fix",
            "npm audit fix --force",
            "npm test -- -u",
            "make deploy",
            "make install",
            "make test SHELL=./x",
            "mvn deploy",
            "mvn clean",
            "gradle publish",
            "./gradlew uploadArchives",
            "composer update",
            "go env -w A=b",
            "go test -exec ./x",
            "cmake --build . --target install",
            "bundle exec rake db:drop",
            "terraform plan -out=x",
            "helm template a --output-dir x",
            "./cat x",
            "/tmp/grep x",
            "grep x $FILES",
            "ls # '\nrm x #'",
            "ls 2>/dev/nullx",
            "ls >&2x",
            "tail -Fn 5 a",
        ] {
            assert!(!eligible(c, Shell::Bash), "{c}");
        }
        for c in [
            "Get-Content (Remove-Item x)",
            "Get-ChildItem | ForEach-Object { Remove-Item $_ }",
            "Get-ChildItem | ForEach-Object { $_.Delete() }",
            "Get-ChildItem | % Delete",
            "Get-ChildItem | Where-Object { $_.Name = 'x' }",
            "Write-Output \"$(Remove-Item x)\"",
            "Get-ChildItem | Select-Object @{n='x';e={Remove-Item $_}}",
            "git branch \u{201c}-D\u{201d} main",
        ] {
            assert!(!eligible(c, Shell::PowerShell), "{c}");
        }
    }

    #[test]
    fn a_program_is_seen_next_to_a_dropped_error_stream() {
        for c in ["gh pr view 12 2>$null", "gh pr view 12 2> $null", "gh pr view 12 2>&1"] {
            assert_eq!(programs(c, Shell::PowerShell), ["gh"], "{c}");
        }
        assert_eq!(programs("git status 2>/dev/null; gh pr view 12", Shell::Bash), ["git", "gh"]);
    }

    #[test]
    fn shells_run_commands_as_the_agents_do() {
        assert_eq!(Shell::PowerShell.argv("x").1, vec!["-Command", "x"]);
        assert_eq!(Shell::PowerShellNoProfile.argv("x").1, vec!["-NoProfile", "-Command", "x"]);
        assert_eq!(Shell::BashLogin.argv("x"), ("bash", vec!["-lc".to_string(), "x".to_string()]));
        assert_eq!(Shell::parse("bash-login"), Some(Shell::BashLogin));
    }
}
