# 24. Commands the hook may rewrite

Status: accepted

## Context
In Codex and Gemini the hook changes a command before it runs, and Codex accepts a changed command only together with
the answer "allow". The check looked at the program and its subcommand, not at the arguments. `git branch -D`,
`gh api -X DELETE`, `sed -i`, `make deploy` and `echo "$(rm x)"` passed as reads. The rewritten command also no longer
matched the user's own Codex rule for it, so a rule that asks before or forbids `gh api` had no effect.

## Decision
- A command is rewritten only when its arguments also keep it to reading, building or testing. Where a program has many
  ways to write (`make`, `gradle`, `mvn`, `git branch`, `git tag`, `sed`), only known harmless arguments are accepted.
- The words are read the way the shell reads them. A variable, a command substitution, a comment, or anything else whose
  value is not visible in the command leaves it unchanged.
- A program that has a "prompt" or "forbidden" rule in Codex (user, project or `/etc/codex`) is left to Codex unchanged.
- On macOS and Linux the original command runs in `bash -c`, not in a second login shell. Codex has already set up the
  environment, and a login shell reorders PATH on macOS, so a virtual environment lost to the system Python.

## Consequences
Some harmless commands keep their whole output, such as `grep x $FILES` or a `make` target with an unusual name.
Tests and builds run the project's own code, as they did before. Rules that an administrator sets outside `/etc/codex`
(device management) are not seen.
