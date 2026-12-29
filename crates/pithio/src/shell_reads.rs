//! Which arguments keep a known command a read, a build or a test.
//!
//! `shell_wrap` accepts a command by its program; this module refuses the arguments that make the same program write,
//! delete, publish, install or run another command (`sed -i`, `git branch -D`, `gh api -X DELETE`, `make deploy`).
//! Where a program has many such arguments, only the known harmless ones are accepted.

fn name(arg: &str) -> &str {
    arg.split('=').next().unwrap_or(arg)
}

fn long(args: &[String], option: &str) -> bool {
    args.iter().map(|a| name(a)).any(|n| n.len() > 2 && n.starts_with("--") && option.starts_with(n))
}

fn any_long(args: &[String], options: &[&str]) -> bool {
    options.iter().any(|o| long(args, o))
}

fn short(args: &[String], letters: &str) -> bool {
    args.iter().any(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].chars().any(|c| letters.contains(c)))
}

fn starts(args: &[String], prefixes: &[&str]) -> bool {
    args.iter().any(|a| prefixes.iter().any(|p| a.starts_with(p)))
}

fn positionals<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a str> {
    let (mut out, mut skip, mut rest) = (Vec::new(), false, false);
    for a in args {
        if rest {
            out.push(a.as_str());
        } else if skip {
            skip = false;
        } else if a == "--" {
            rest = true;
        } else if a.starts_with('-') && a.len() > 1 {
            skip = valued.contains(&a.as_str());
        } else {
            out.push(a.as_str());
        }
    }
    out
}

fn only(args: &[String], options: &[&str]) -> bool {
    args.iter().filter(|a| a.starts_with('-')).all(|a| options.contains(&name(a)))
}

fn until(s: &[char], from: usize, end: char) -> Option<usize> {
    let mut i = from;
    while i < s.len() {
        match s[i] {
            '\\' => i += 2,
            c if c == end => {
                let part = &s[from..i];
                let open = part.iter().rposition(|c| *c == '[');
                let close = part.iter().rposition(|c| *c == ']');
                return (open.is_none() || close > open).then_some(i + 1);
            }
            _ => i += 1,
        }
    }
    None
}

fn sed_script(script: &str) -> bool {
    let s: Vec<char> = script.chars().collect();
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            c if c.is_ascii_digit() || " \t\n;,$!{}+~".contains(c) => i += 1,
            '/' => match until(&s, i + 1, '/') {
                Some(end) => i = end + s[end..].iter().take_while(|c| **c == 'I').count(),
                None => return false,
            },
            's' | 'y' => {
                let Some(&mark) = s.get(i + 1).filter(|c| c.is_ascii_punctuation() && **c != '\\') else {
                    return false;
                };
                let Some(end) = until(&s, i + 2, mark).and_then(|n| until(&s, n, mark)) else { return false };
                i = end + s[end..].iter().take_while(|c| "gpiI0123456789".contains(**c)).count();
                if s.get(i).is_some_and(|c| !" \t\n;}".contains(*c)) {
                    return false;
                }
            }
            c if "pdqPDNnGHghxl=".contains(c) => i += 1,
            _ => return false,
        }
    }
    true
}

fn sed(args: &[String]) -> bool {
    let (mut scripts, mut words, mut next_is_script) = (Vec::new(), Vec::new(), false);
    for a in args {
        if std::mem::take(&mut next_is_script) {
            scripts.push(a.as_str());
        } else if matches!(a.as_str(), "--quiet" | "--silent" | "--regexp-extended") {
        } else if let Some(letters) = a.strip_prefix('-') {
            let flags = letters.strip_suffix('e').unwrap_or(letters);
            if letters.is_empty() || !flags.chars().all(|c| "nEru".contains(c)) {
                return false;
            }
            next_is_script = letters.ends_with('e');
        } else {
            words.push(a.as_str());
        }
    }
    if scripts.is_empty() && !words.is_empty() {
        scripts.push(words.remove(0));
    }
    !next_is_script && !scripts.is_empty() && scripts.into_iter().all(sed_script)
}

fn awk(args: &[String]) -> bool {
    let mut skip = false;
    args.iter().all(|a| {
        if std::mem::take(&mut skip) {
            return true;
        }
        if a.starts_with("-F") || a.starts_with("-v") {
            skip = a.len() == 2;
            return true;
        }
        !a.starts_with('-') && !a.contains("system") && !a.contains('@') && !a.replace("||", "").contains('|')
    })
}

fn safe_goal(goal: &str) -> bool {
    let goal = goal.rsplit(':').next().unwrap_or(goal).to_ascii_lowercase();
    matches!(
        goal.as_str(),
        "all"
            | "assemble"
            | "build"
            | "check"
            | "classes"
            | "compile"
            | "coverage"
            | "debug"
            | "dependencies"
            | "dependencyinsight"
            | "doc"
            | "docs"
            | "help"
            | "lint"
            | "projects"
            | "properties"
            | "spec"
            | "tasks"
            | "test"
            | "test-compile"
            | "testclasses"
            | "tests"
            | "tree"
            | "type-check"
            | "typecheck"
            | "unit"
            | "validate"
            | "vet"
    ) || ["test-", "lint-", "build-", "check-", "compile"].iter().any(|p| goal.starts_with(p))
        || ["-test", "-tests", "-lint", "test"].iter().any(|s| goal.ends_with(s))
}

fn make(args: &[String]) -> bool {
    let mut value = "";
    args.iter().all(|a| match std::mem::take(&mut value) {
        "-C" | "-f" => true,
        "-j" if a.bytes().all(|b| b.is_ascii_digit()) => true,
        _ if a.starts_with("V=") || a.starts_with("VERBOSE=") => true,
        _ if a.starts_with("-j") => {
            value = if a.len() == 2 { "-j" } else { "" };
            a[2..].bytes().all(|b| b.is_ascii_digit())
        }
        _ if matches!(a.as_str(), "-C" | "-f") => {
            value = a;
            true
        }
        _ if a.starts_with('-') => {
            matches!(a.as_str(), "-k" | "-s" | "-n" | "-B" | "--keep-going" | "--silent" | "--dry-run")
        }
        _ => !a.contains('=') && safe_goal(a),
    })
}

fn cmake(args: &[String]) -> bool {
    let mut value = "--build";
    args.iter().skip(1).all(|a| match std::mem::take(&mut value) {
        "--build" | "--config" => true,
        "--target" => safe_goal(a),
        "-j" if a.bytes().all(|b| b.is_ascii_digit()) => true,
        _ => match a.as_str() {
            "--target" | "-t" => {
                value = "--target";
                true
            }
            "--config" => {
                value = "--config";
                true
            }
            "-j" | "--parallel" => {
                value = "-j";
                true
            }
            "-v" | "--verbose" => true,
            _ => a.strip_prefix("-j").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())),
        },
    })
}

fn gh_api(args: &[String]) -> bool {
    if short(args, "fF") || any_long(args, &["--field", "--raw-field", "--input"]) {
        return false;
    }
    let mut method = false;
    for a in args {
        if std::mem::take(&mut method) {
            if a != "GET" {
                return false;
            }
        } else if matches!(a.as_str(), "-X" | "--method") {
            method = true;
        } else if matches!(a.as_str(), "-XGET" | "--method=GET") {
        } else if short(std::slice::from_ref(a), "X") || long(std::slice::from_ref(a), "--method") {
            return false;
        }
    }
    !method
}

fn git(sub: &str, args: &[String]) -> bool {
    if any_long(args, &["--output", "--ext-diff"]) {
        return false;
    }
    const LISTS: &[&str] = &["--list", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"];
    let lists = args.iter().any(|a| LISTS.contains(&name(a)));
    let names = args.iter().any(|a| !a.starts_with('-'));
    let shown = ["--sort", "--format", "--column", "--no-column", "--color", "--no-color", "-i", "--ignore-case"];
    match sub {
        "branch" => {
            let own = ["-a", "-r", "-v", "-vv", "-l", "--all", "--remotes", "--verbose", "--show-current"];
            only(args, &[LISTS, &shown, &own].concat()) && (lists || !names)
        }
        "tag" => {
            let own = ["-l", "-n"];
            only(args, &[LISTS, &shown, &own].concat()) && (lists || !names || args.iter().any(|a| a == "-l"))
        }
        "remote" => match args.first().map(String::as_str) {
            None => true,
            Some("-v" | "--verbose") => args.len() == 1,
            Some("show" | "get-url") => true,
            _ => false,
        },
        "reflog" => args.first().is_none_or(|a| a.starts_with('-') || matches!(a.as_str(), "show" | "exists" | "list")),
        "stash" => true,
        "grep" => !short(args, "O") && !long(args, "--open-files-in-pager"),
        _ => true,
    }
}

fn go(sub: &str, args: &[String]) -> bool {
    let refused: &[&str] = match sub {
        "env" => &["w", "u"],
        _ => &["exec", "toolexec", "vettool", "fix", "update"],
    };
    !args.iter().filter(|a| a.starts_with('-')).any(|a| refused.contains(&name(a).trim_start_matches('-')))
}

fn package_script(args: &[String]) -> bool {
    !short(args, "u") && !any_long(args, &["--updateSnapshot"]) && !starts(args, &["--fix", "--write"])
}

/// True when `args` keep `prog` to reading, building or testing. `args` are the words after the program, unquoted.
pub fn only_reads(prog: &str, args: &[String]) -> bool {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let sub2 = args.get(1).map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or_default();
    match prog {
        "sed" => sed(args),
        "awk" => awk(args),
        "rg" => !any_long(args, &["--pre", "--hostname-bin"]),
        "fd" => !short(args, "xX") && !any_long(args, &["--exec", "--exec-batch"]),
        "sort" => !short(args, "o") && !any_long(args, &["--output", "--compress-program"]),
        "tree" => !short(args, "oR"),
        "file" => !short(args, "C") && !long(args, "--compile"),
        "uniq" => positionals(args, &["-f", "-s", "-w", "--skip-fields", "--skip-chars", "--check-chars"]).len() <= 1,
        "xxd" => !short(args, "r") && positionals(args, &["-l", "-s", "-c", "-g", "-n", "-o", "-R"]).len() <= 1,
        "yq" => !short(args, "is") && !any_long(args, &["--inplace", "--in-place", "--split-exp", "--split-exp-file"]),
        "ruff" => {
            !short(args, "o")
                && match sub {
                    "check" => !starts(rest, &["--fix", "--add-noqa", "--output-file"]),
                    "format" => rest.iter().any(|a| a == "--check" || a == "--diff"),
                    "rule" | "linter" | "config" | "version" | "--version" => true,
                    _ => false,
                }
        }
        "eslint" => !short(args, "o") && !any_long(args, &["--fix", "--output-file", "--init"]),
        "prettier" => !short(args, "w") && !long(args, "--write"),
        "mypy" => !any_long(args, &["--install-types"]) && !args.iter().any(|a| name(a).ends_with("-report")),
        "pyright" => !any_long(args, &["--createstub"]),
        "tsc" => !any_long(args, &["--init", "--clean"]),
        "jest" => package_script(args) && !any_long(args, &["--clearCache", "--init"]),
        "vitest" => package_script(args) && !any_long(args, &["--update"]),
        "pytest" => !starts(args, &["--snapshot-update", "--inline-snapshot", "--force-regen"]),
        "rspec" => !short(args, "o") && !any_long(args, &["--out", "--init"]),
        "ctest" => !short(args, "SDMTO") && !any_long(args, &["--script", "--build-and-test", "--output-log"]),
        "npm" | "pnpm" | "yarn" | "bun" => package_script(args) && !(sub == "audit" && rest.iter().any(|a| a == "fix")),
        "npx" => only_reads(sub, rest),
        "python" | "python3" | "py" => match sub2 {
            "pip" => !long(args, "--log"),
            "pytest" | "mypy" | "ruff" => only_reads(sub2, args.get(2..).unwrap_or_default()),
            _ => true,
        },
        "go" => go(sub, rest),
        "cargo" => {
            !starts(rest, &["--fix", "--config", "--open"])
                && match sub {
                    "fmt" => rest.iter().any(|a| a == "--check"),
                    "nextest" => matches!(sub2, "run" | "list"),
                    _ => true,
                }
        }
        "mvn" | "mvnw" => positionals(args, &["-pl", "-f", "-P", "-s", "-t", "-rf", "-T"]).iter().all(|g| {
            matches!(*g, "test" | "compile" | "test-compile" | "verify" | "package" | "validate" | "dependency:tree")
        }),
        "gradle" | "gradlew" => {
            !short(args, "I")
                && !starts(args, &["--init-script", "--write-", "--stop", "--update-locks"])
                && positionals(args, &["--tests", "-p", "--configuration", "--dependency", "-x"])
                    .iter()
                    .all(|g| safe_goal(g))
        }
        "make" => make(args),
        "cmake" => cmake(args),
        "docker" => {
            !(sub == "build" && (short(rest, "o") || any_long(rest, &["--output", "--push", "--iidfile"])))
                && !(sub2 == "config" && (short(rest, "o") || any_long(rest, &["--output", "--lock-image-digests"])))
        }
        "gh" => {
            if sub == "api" {
                gh_api(rest)
            } else {
                !short(rest, "w") && !long(rest, "--web")
            }
        }
        "terraform" => {
            !starts(rest, &["-out", "--out", "-generate-config-out", "--generate-config-out"])
                && (sub != "providers" || matches!(sub2, "" | "schema"))
        }
        "helm" => !any_long(rest, &["--output-dir", "--post-renderer"]),
        "git" => git(sub, rest),
        "bundle" => sub != "exec" || (sub2 == "rspec" && only_reads("rspec", args.get(2..).unwrap_or_default())),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sed_scripts_that_only_print_or_replace_are_reads() {
        for s in ["1,80p", "$p", "/a b/,/c/p", "s/a/b/g; s|x|y|2p", "/x/{p;q}", "s/[a-z]*/x/", "1~2d", "/a/Id", "$!N"] {
            assert!(sed_script(s), "{s}");
        }
        for s in
            ["1e touch x", "s/a/b/e", "s/a/b/w out", "w out", "/x/w out", "r file", "s/[/]w out/", "s/a", "1!e", "a x"]
        {
            assert!(!sed_script(s), "{s}");
        }
    }
}
