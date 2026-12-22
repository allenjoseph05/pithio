# 18. Codex scripts that compute with an output

Status: accepted

## Context
Newer Codex models run commands inside a JavaScript script. Most scripts show the output, but a script can also split it,
measure it, compare it or build the next command from it. pithio changes the command before it runs, so the script gets
the shortened text and can come to a wrong result. The model never sees the note that something was left out.

## Decision
- A command from a script is shortened only when the script is known to do no more than show its outputs. Otherwise the
  command runs unchanged.
- The running script is read from Codex's session file, which has it before the hook runs. A script runs until its result
  is there, or, when Codex handed control back early, until the result of the last wait for it. If several run, all of
  them must only show.
- "Only shows" is a list of what is allowed, not of what is forbidden: showing calls, waiting, loops over results, joining
  text, tests for emptiness, and comparisons of the exit code or status. Any other word or sign, or a script that cannot
  be read, means the output stays whole.
- An output, or anything made from one, may not reach the arguments of another tool call.
- Storing an output for a later script counts as computing, because that script is not known yet.
- A command from a script that is not in the session file runs unchanged. Direct commands of other models are handled as
  before.

## Consequences
Some scripts that are harmless keep whole outputs. The list was checked by running scripts twice with stand-in tools, with
full and with shortened outputs, and comparing what they called and showed.
Results of MCP servers behind `pithio serve` can also be used by a script; the gateway cannot see the script, and this
decision does not cover them.
