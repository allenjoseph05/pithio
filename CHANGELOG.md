# Changelog

## Unreleased

- **`pithio proxy --shrink` keeps results short for the whole conversation.** A shortened result went back to its full
  size on the next call, which lost the saving and made the provider's prompt cache miss from there on. The proxy now
  sends the same shortened text every time, also after a restart. It keeps that text in `~/.pithio/originals/views`; an
  output that looks like it holds a secret is not kept and so passes whole. The call log counts results sent again
  (`replayed_results`, `replayed_tokens_saved`) apart from new savings.
- **The Codex and Gemini hook leaves commands that change something alone.** `git branch -D`, `gh api -X DELETE`, `sed -i` or
  `make deploy` were rewritten and, in Codex, answered with "allow"; your own Codex rules for them no longer matched. The
  arguments are now checked too, and a program with a "prompt" or "forbidden" Codex rule is left to Codex. On macOS the
  command also keeps the PATH that Codex set up, so an active virtual environment stays active.
- **The gateway no longer mixes up tools with long names.** Two names that were the same up to 64 characters became one tool,
  and a call for the second ran the first. A long name now ends in a short mark, so an agent permission for the old name
  needs an update.
- **`pithio proxy` survives a request with an impossible size** and accepts plain http only for this computer, not for hosts
  whose name merely starts with `localhost` or `127.0.0.1`.
- **Long text without spaces no longer takes many seconds.** 300,000 letters took 16 seconds and now take 0.1.
- **One line that looks like a secret no longer stops a whole log from being shortened.** The line is shown as it is, with its
  number, and is still never stored. This also holds for `pithio run`, which Codex and Cursor use for shell commands.
- **Secrets that the check missed are no longer stored.** A password printed in colour, one behind a file name and line number
  as in search results, one inside a web address or other quoted text, and one repeated in another line without its name
  could end up in `~/.pithio/originals`. They are now recognised, and every line with the same value stays out of the stored
  copy. Older originals are deleted after 7 days by default; `pithio forget` deletes them at once.
- **`pithio q`: `count note = ''` finds the blank cells of a CSV.**
- **Setup and removal leave your files as they were.** Removing Kimi keeps the AGENTS.md block of other agents, no blank line
  or empty setting stays behind, and a second setup no longer makes a backup that already holds pithio. Aider's setup says
  how to load the file it writes. Oh My Pi has its own name in the savings log and can be paused on its own.
- **The Python and Node clients add up cached and reasoning tokens** when they answer a `pithio_more` call, not only the totals.
- **Commands say what is wrong.** `pithio more` refuses a line number it cannot read and says when a line does not exist,
  `pithio grep -i TEXT` no longer searches for "-i", `pithio doctor` names a damaged `config.json`, and line counts no longer
  include an empty last line. Without HOME, pithio asks the system for your home folder instead of using the current one.
- **The dashboard shows what the proxy saves on later calls.** `pithio proxy --shrink` keeps a result short in every call, but
  only the first one was visible. The tokens saved when it is sent again now appear under "Tokens saved", counted apart.
- **Savings of the MCP gateway no longer go missing with `PITHIO_HOME`.** Without a `store_dir` in its config the gateway
  always used `~/.pithio`, which the dashboard then did not read.

## 0.1.10 (2026-12-24)

- **`pithio recall "question"`: exact details survive a summary.** When a long conversation is summarised, the agent loses error
  messages, numbers and decisions that the summary leaves out. The agent's own session file still holds them. `pithio recall`
  finds the matching passages and returns them word for word, with who said it and when; `--entry N` reads one in full,
  `--grep TEXT` lists every line with a text. It works with Claude Code, Codex, Cursor and OpenCode. In Claude Code, Codex and
  OpenCode the agent is told about it right after a summary. Nothing is copied or sent anywhere.
  After the update run `pithio setup` once; Codex asks you to approve the new hook (`/hooks`, SessionStart).
- **`pithio more HANDLE --about "question"` works on every kind of output and stays short.** On a log, a table or JSON it
  returned the whole original, however large. It now gives the best-matching lines, rows or records in about 1,200
  tokens, each with its line number or the number `--item` takes. For a stored web page the line numbers now lead to
  the right place in the stored HTML. Very long originals take a second or two instead of half a minute.
- **`pithio more --help` and `pithio q --help` print their usage** instead of looking for an original of that name.
- **File lists are grouped by folder even with a heading or an error message in them.** One line that was not a path left
  the full path on every line. `rg --files` and `grep -rl` are now grouped too: they print names, not file contents.
- **Short pytest runs are shortened too.** Wide separator lines, padding and the start-up lines on plugins and the cache are
  left out. Platform, random seed, root folder, configuration file, warnings, results and failures stay.
- **`pithio audit` no longer fails a pytest view because its separator lines were shortened.**
- **Web pages and failing test runs are no longer outlined as source code.** A fetched page with many links, or a pytest
  failure, could be cut to a few unimportant lines. Pages are now shortened as documents and test failures as logs. Such
  outputs save less than before.
- **Files read with line numbers are recognised.** They were taken for a table with two columns.
- **Long logs keep their stack traces.** Every different line of a trace is shown, repeated traces once. If they do not
  fit, the note says how many lines are missing. Single hidden lines are shown instead of a note about them.
  The note also says how many long lines were cut, and an output of a few huge lines passes whole.
- **Line numbers in shortened CI and build logs lead to the right lines.** They counted the lines after pithio had removed
  prefixes and routine lines, so `pithio more HANDLE --start LINE` returned a different part of the log.
- **Very large search results count every match.** Matches in files without an extension (`LICENSE`, `Makefile`) and error
  lines of the search tool were left out without a word.
- **Notes say what is true for the view.** A view that shows everything says so, instead of "parts may be left out". Query
  examples appear only for larger tables. Notes also count correctly ("1 match in 1 file") and say each thing once.
- **`pithio audit` separates "not checked" from "wrong".** It failed correct views it had no check for. It now also
  verifies search results, commits, outlines, and JSON after other lines, and notices a wrong line number.
- **Rows of data are no longer folded as repeated log lines.** A printed table, a list of metrics, hashes or file names
  could be shortened to its first row and "more lines of the kinds shown above (other numbers)", although the numbers
  were the answer. Only log events, passing tests and progress lines are folded now, and never across a different
  decimal, version or status code. An error is folded only into the same error at another time.
- **`pithio audit` checks folds by the same rule**, so a stored view that hid rows of data fails. It also verifies
  progress redraws, diffs, cut log lines and listed search matches against the original instead of failing correct
  views. Views stored by an earlier version may fail until their originals expire.
- **Codex: a script that computes with an output gets all of it.** Newer Codex models run commands inside scripts. A
  script that counted, searched or stored an output was given the shortened text and could come to a wrong result. pithio
  now shortens only in scripts that do no more than show their outputs.
- **Claude Code subagents: a site's menu is shown once.** When a subagent reads several pages of one site, long blocks it
  already has word for word from another page (menus, headers, footers) become one line that says where they are. The
  rest of the page is unchanged. It applies only while the earlier page is certainly still in the subagent's context.
- **Only originals the agent can ask for are stored.** pithio also kept a copy of outputs it ended up passing whole, and
  of every longer command output in case the command ran again. An original is now written only when the text given to
  the agent names its handle, and a command run is remembered as a hash, not as its output.
- **Originals stored from an agent's sandbox expire and count toward the size limit** like all others, and old records
  of commands run are removed. pithio deletes only files it named itself, and never through a link.
- **The savings log counts agent sessions only.** An event piped into `pithio hook` by hand, as a test, was counted as
  savings, and a few large ones could change the total. An event without any session, transcript or tool use id is
  still shortened but no longer recorded.
- **Faster hooks on Windows with many stored originals.** Cleanup is meant to run once an hour, but on Windows its time
  stamp never moved, so every hook call read the whole store. The stamp now moves.
- **`pithio doctor` says when an agent has put its own files in `~/.pithio/sandbox`.** pithio neither counts nor deletes
  them.
- **The installers check the download.** `install.sh` and `install.ps1` compare the archive with the release's `SHA256SUMS`
  before unpacking it, and install nothing if it does not match. Contributed by [ojassug](https://github.com/ojassug)
  (#14, fixes #5).

## 0.1.9 (2026-12-14)

- **`pithio audit` no longer fails a correct level 2 JSON view.** When pithio removed empty fields (null, "", [] or {})
  from a JSON list and showed every item, the audit failed the view with "distinct kinds and counts unverified". It
  now checks the rows, the removal note, the item count and the value counts against the original, and still rejects
  a missing, added or changed row and a wrong count. Reported with an exact reproduction (#8) and fixed by
  [stan270](https://github.com/stan270) (#9).
- **`pithio audit` counts numbered log lines.** A level 3 log digest shows kept lines as `N: text`, and the audit
  reported every error line in it as missing. It now credits a numbered line only when the text matches line N of
  the original, so a wrong number, or a numbered display line standing in for a different original line, still fails.
  Reported with a reproduction (#10) and fixed by [stan270](https://github.com/stan270) (#11).
- **`pithio diagnose --html FILE`** writes the token report as one self-contained page (no script, font or network
  request) that prints to PDF, to send to a manager. `--hide-projects` leaves project folder names out. With the default
  source it adds a Codex section when Codex sessions exist.
- **Codex on Windows: the hook works under both `cmd.exe` and PowerShell.** The hook command was written for
  `cmd.exe`, and the same command is a syntax error in PowerShell, so Codex reported "hook exited with code 1" and
  pithio did nothing in that session. `pithio setup codex` now writes `pithio codex-hook`, which both shells run when
  pithio is the first `pithio` on PATH, and `pithio doctor` checks a Codex hook under both shells. Run
  `pithio setup codex` again and approve the new hook in Codex with `/hooks`.
- **`pithio doctor` notices a Codex approval made stale by a hook change.** `pithio setup` records the approval it
  replaced, and doctor fails until you approve the new hook in Codex.
- **Antigravity.** `pithio setup antigravity` adds a hook to `~/.gemini/config/hooks.json` (or the project's
  `.agents/hooks.json` with `--project`). After each shell command, pithio shortens the output for the user's
  request before the model reads it and keeps the original for `pithio more`; `pithio doctor` runs the hook the way
  Antigravity does.
- **Codex: pithio now works inside Codex's sandbox.** Codex can run commands in a sandbox that may not write
  pithio's folder; pithio then passed every output through unchanged and saved nothing, silently. A pithio process
  that cannot write its folder now keeps its originals and log in `~/.pithio/sandbox`, which holds data only, and
  everything that reads them (recovery, stats, audit, the dashboard) reads both places. `pithio setup codex` adds
  that one folder to Codex's `writable_roots` and changes nothing else in Codex's config; settings such as
  `config.json` stay read-only to the sandbox. `pithio doctor` fails while Codex's sandbox cannot keep what pithio
  shortens. Run `pithio setup codex` again.
- **Cursor on Windows: any read-only command is shortened, not only a few exact ones.** Cursor runs commands in
  Windows PowerShell; pithio now runs each read-only command there through `pithio run`, as it does for Codex, and
  `pithio doctor` checks Cursor with a command outside the old fixed list.
- **`pithio doctor` and the dashboard no longer report the same hook twice.** Run from your home folder, the
  "this project" hook file is the same file as the one for all projects, and Codex stores its approval under one of
  them, so the second report said "not approved" for a hook that was approved.
- Package keywords and homepage links on PyPI, npm and crates.io; `mcpName` in the npm package and a `server.json` so
  `pithio serve` can be listed in the Official MCP Registry.
- Contributing: there is nothing to sign. Contributions are licensed under Apache 2.0, and the contributor license
  agreement is removed.

## 0.1.8 (2026-12-11)

- **Claude Code on Windows: the hook did nothing when pithio's path had no space in it.** The path was written
  unquoted, and Claude Code runs hooks with Git Bash, which reads the backslashes as escapes. The path is now always
  quoted. Run `pithio setup claude-code` again. (Found by the new test that sets up every agent and runs each hook the
  way its agent does.)
- **Question-aware shortening for Codex** (and any command-hook agent that passes its session file): the hook
  reads the user's last request and the agent's last words from the session, and `pithio run` shortens for them.
- Long sessions keep the user's request in the question: the session file was read only in its last 512 KB, which in
  long Claude Code or Codex sessions could leave the request out.
- **Copilot CLI: no more before-command hook.** Copilot denies a command when a `preToolUse` hook fails, so a missing
  pithio could have blocked every shell command; the after-tool hook already shortens shell, file, search and web
  results. Setup now installs only the after-tool hook and a prompt hook (so results are shortened for the user's
  request) and removes the old one. Run `pithio setup copilot` again.
- Pi gets question-aware shortening; `pithio doctor` checks that Hermes has enabled the plugin.
- **Subagents that cannot run a shell get the full output.** A shortened view is only safe when the agent can
  fetch the rest with `pithio more`; a Claude Code subagent without Bash (by its definition's `tools:` line, or a
  built-in such as `web-fetch`) could not, and lost the content. Such subagents now get the output whole when the
  view would cut content (lossless and repeats-only views still apply); unknown subagent types are treated the same.
- **`pithio proxy --shrink` for every agent that lets you set its API address.** It now reads OpenAI Chat
  Completions and Responses requests as well as Anthropic Messages, and when the model is offered a shell tool it
  shortens the newest tool outputs like the hooks do (focused on the user's last request, the original kept,
  `pithio more` to fetch the rest). Without a shell tool it still only writes outputs more compactly, losing nothing.
- **Codex in the token report.** `pithio diagnose` adds a Codex section when Codex sessions exist (or
  `--agent codex`), and the dashboard's Usage tab has a "Codex sessions" source: cost by part, cache rebuilds (also
  for providers that report only cache reads), large outputs carried after use, repeats, and cost by model, priced at
  OpenAI's list prices (long prompts over 272K tokens at OpenAI's long-context rates).
- `pithio diagnose --from FILE`: the same report from a gateway's or tracing tool's log, read locally (LiteLLM
  payloads, OpenTelemetry GenAI spans in OTLP JSON, or JSON Lines of `{"request", "response"}`). Models without a
  known price are priced from the cost the log records. LiteLLM's Anthropic cache writes are priced as writes.
- **Codex on Windows: pithio's hook never ran.** It was written in PowerShell syntax, and Codex runs hook commands with
  `cmd.exe` on Windows, where it failed every time without a message. Run `pithio setup codex` again, then approve
  the hook in Codex (below).
- **Codex: approve the hook once.** Codex skips hooks the user has not approved, silently. In Codex type `/hooks`,
  press Enter on PreToolUse, select the pithio hook and press `t`. `pithio setup` now shows these steps and waits for
  the approval.
- **Two installed copies no longer switch the hooks off.** The Codex, Cursor, Copilot and Gemini hooks rewrite a
  command to `pithio run` and only do so when they are the `pithio` first on PATH; setup registered the copy that ran
  setup, so with two copies installed the hooks did nothing. Setup now registers the copy first on PATH.
- When `pithio` is not on PATH, the recovery command in each note (`.../pithio.exe more HANDLE`) runs in PowerShell,
  cmd and bash alike; before, it failed in PowerShell, and `pithio run` printed `pithio more`, which could not run.
- `pithio doctor` runs each installed hook the way its agent runs it (Claude Code: Git Bash on Windows; Codex:
  `cmd.exe`; Cursor: PowerShell; Copilot: directly) and fails with the reason when it does nothing, including a Codex
  hook that is not approved. `pithio gain` and the dashboard list the same problems.

## 0.1.7 (2026-12-11)

- `compress_documents` (Python) and `compressDocuments` (Node): shorten the chunks retrieved for one question under one
  budget. Passages of every chunk are scored against the question on one scale, kept under their `[source: ...]`
  label, text repeated between overlapping chunks is shown once, and the whole set is stored, so `more --about`,
  `--grep` and paging reach whatever was left out. On HotpotQA it keeps every supporting sentence slightly more often
  than keeping the best whole chunks at about the same number of tokens; it does not replace a reranker.
- A tree too long to show in full (`npm ls`, `cargo tree`, `pnpm list`, `tree`) is shown as an outline: every
  top-level item, each with the line range of the items nested under it, fetched with `--start LINE --lines COUNT`.
  Before, such trees were read as a table or a log.
- Release builds use one macOS job for both Mac binaries, so a release waits for one macOS machine instead of two.

## 0.1.6 (2026-12-10)

- Stored originals are kept for 7 days by default (was 1 day); the dashboard's Settings still offer 1, 7 or 30 days.
  Storing the same output again renews its time, so a handle the agent was just given no longer expires early.
- The store has a size limit, 500 MB by default (`settings.store_max_mb` in the store's `config.json`, at least 10).
  Above it, the hourly cleanup deletes the originals closest to expiry first; originals stored or renewed in the last
  hour are kept. `pithio doctor` shows the store's size against the limit.
- Long logs: when a log has more kinds of problem lines than fit, errors and failures (`error:`, `ERROR`, `FAILED`,
  panics, exceptions, tracebacks, non-zero exit codes, `Killed`, `Segmentation fault`) are shown before warnings, and
  the last one is always shown. A shown error keeps the line under it that gives its location (`--> file:line`,
  `at ...`, `File "...", line N`). `exit code 1`, pytest `E   ...` lines, `Killed` and `Segmentation fault` now count
  as problems.
- JSON lists cut to their first items name every kind of failed item, with how many there are and the first one's
  position, for example `46 items have a status saying they failed, by kind: lint failure x4 (first: item 54)`. An
  item counts as failed when a field such as `status`, `state`, `conclusion` or `result` says so (`failure`,
  `startup_failure`, `timed_out`, `error`, `crashed`, ...) or it has a non-empty `error` field.
- `pithio more HANDLE --item N` reads item N of the same list the view counts, including maps keyed by name (such as
  npm versions or PyPI releases), JSON Lines and JSON after a preamble line; before, it could read another list. The
  hook mentions `--item` whenever a view counts a list.
- `--grep` shows the 2 lines before and the 3 lines after each match when there are 10 matches or fewer. When the
  text matches nothing, it tries again with runs of spaces counted as one, then lines that hold every word, and
  otherwise says what to try next.
- Recovery messages say why and what to do: an unknown handle explains that stored outputs expire, can be deleted,
  and stay on the machine that stored them; `--record` with several matches says how many and how to pick one;
  `--item` past the end says how many items there are.
- A test run too long for its own view is shown as a log digest with its failures first (a `go test` run could be
  shown as a table and hide them); output whose lines carry `[INFO]` / `[ERROR]` tags is read as a log, not a
  configuration file; a list of paths is no longer taken for XML.
- Lossless views say when only the formatting changed: JSON key order or whitespace, a final line break, Windows
  line endings. `pithio audit` accepts such a change only when the view states it, and now also checks views of
  output with Windows line endings and of JSON Lines.
- A shortened view of an output that looks like it holds a secret is never larger than the output.
- `pithio doctor` reports outputs of the last 7 days that could not be shortened because of an engine error, by kind
  of error (never their text); such outputs are passed to the agent unchanged, as before. Hook failures are recorded
  in the usage log, and an output is no longer counted as shortened when another part of it failed.
- The engine's code is organised into modules (formats, detection, selection, pipeline, queries, hook, store), and
  CI also checks formatting and known security advisories in dependencies.
- Security updates of dependencies: PyO3 0.29 for the Python package (RUSTSEC-2026-0176, RUSTSEC-2026-0177),
  serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659) and serde 1.0.230 (1.0.229 was
  withdrawn by its authors).

## 0.1.5 (2026-12-07)

- `pithio.wrap` (Python and Node) answers the model's `pithio_more` calls itself and asks the model again, at most
  4 rounds, so the app only sees the final reply and needs no code of its own for recovery. Requests that have a
  shortened tool result get `pithio_more` even when they carry no tools. When the model calls the app's tools in the
  same reply, the `pithio_more` calls are taken out of it. Streamed requests keep the previous behaviour, and
  `answer_recovery=False` (Node: `answerRecovery: false`) turns it off.
- Documents (prose, Markdown, web pages) are shortened by what is being asked: each paragraph is scored against the
  question with BM25 and a small built-in embedding model (potion-base-8M, MIT licence, 15 MB, runs locally, no
  download), and the best ones are kept in their original order. Manual pages and usage texts also keep their opening.
  The coding-agent hook takes the question from the session (the user's last request, the agent's last sentence and
  the tool call). JSON, tables, logs and code are unchanged.
- The SDKs (`wrap`, `compress_messages` / `compressMessages`, the Responses API input, the AI SDK middleware) shorten
  each document by the same question as the hook: what the model wrote in the turn that made the call, the call
  itself and the user's last request. Before, only the call's name and arguments were used.
- Fetched pages bigger than the agent's own size limit are shortened to fit instead of passed through unchanged, and
  their paragraphs are scored once instead of on every retry (a 2 MB page: about 3 s, before passed through after
  3.4 s).
- `pithio more HANDLE --about "WHAT YOU NEED"` (and `about` in the `pithio_more` tool of the gateway and the SDKs)
  returns only the left-out paragraphs of a shortened document that best match the words, about 1,200 tokens, instead
  of paging through the whole original. The hook's note points the agent to it first.
- Fetching from a stored original wastes fewer turns: a search such as `pithio more HANDLE --grep "beach|shore"`
  matches either word when the literal text matches nothing, `pithio grep HANDLE --grep TEXT` searches for TEXT, and
  `--about` together with `--start` no longer fails.
- Benchmarks: [BENCHMARKS.md](BENCHMARKS.md) and the README report five public benchmarks (LongBench v2, QuALITY,
  Qasper, Loghub, public GitHub outputs) against the full original, with 95% ranges, priced cost and every question
  in `benchmarks/`; the charts and tables are generated from `benchmarks/benchmarks.json` and checked in CI.
- Question-aware selection of documents keeps paragraphs whole up to 400 tokens (was 200), so the paragraph that
  holds an answer is less often cut in half.
- Test runs: separator lines such as `===== test session starts =====` that run across the terminal are shortened to
  10 characters per run (about 2 % of what the hook writes for test output), and the note says so.

## 0.1.4 (2026-12-05)

- Two copies of pithio (for example one from cargo or pip and one from the installer): the installers, `pithio setup`
  and `pithio doctor` now say when typing `pithio` runs another copy, which version it is, and the command that
  removes it. The Windows installer puts its folder first on the user PATH, so the copy it installs is the one that runs.

## 0.1.3 (2026-12-05)

- One command to connect pithio: `pithio setup` connects every coding agent found on the computer, for all of its
  projects; `pithio setup <agent>` connects one. `pithio remove` and `pithio remove <agent>` disconnect them. Codex,
  Cursor, Copilot CLI, Gemini CLI, Factory Droid, Devin and Mistral Vibe are now set up for all projects too (before,
  only in one project at a time); `--project DIR` still sets up a single project. `pithio init --agent ...` and
  `pithio uninstall --agent ...` keep working.
- `pithio doctor` checks every agent's settings for all projects as well as the current project, and lists agents
  that are installed but not connected.
- The dashboard's Setup page shows the same commands.
- Output that looks like it holds a secret is no longer written to disk by the repeat-command check or the copy of
  the shortened view.
- The answers of `pithio q` and `pithio grep` are no longer shortened again.
- An output is left unchanged when shortening it would save less than the note pithio adds.
- A page of `pithio more` is at most 20,000 characters, and says how to get the rest.
- Dashboard: Activity shows shortened outputs by default ("Show unchanged" switch), and an average-cut card.

## 0.1.2 (2026-12-03)

- pithio is now licensed under the Apache License 2.0 (it was FSL-1.1-ALv2). Versions 0.1.0 and 0.1.1 are also
  available under the Apache License 2.0.

## 0.1.1 (2026-12-03)

- Node SDK on npm: `npm install @pithio/node` (`wrap`, `compress`, `query`, `more`, Vercel AI SDK middleware), with a
  native module for Windows x64, macOS (Apple Silicon and Intel) and Linux x64 and ARM64.
- Releases publish to PyPI and npm from GitHub with trusted publishing (no stored tokens).

## 0.1.0 (2026-12-03)

First public release.

- Shortens the tool output of coding agents before the model reads it: JSON from APIs and MCP connectors (compact
  numbered tables; every item when the result fits 6,000 tokens, otherwise capped lists with value counts over every
  item), CSV, logs and GitHub Actions logs, test runners,
  compiler diagnostics, git log and diff, stack traces, web pages (main content as Markdown), browser accessibility
  snapshots. Source code and short outputs are left alone.
- Tables (CSV, SQL results) whose columns repeat over consecutive rows are written once per group of rows, losslessly:
  every value stays visible, checked by decoding before use; a table too large to show whole names every group with
  its rows. Every shortened output states its level: lossless, every item or kind shown, or focused.
- Long documents (web pages, Markdown, plain text) too large to show whole get an outline: every heading and every
  paragraph by its first sentence, with the lines that hold the rest; with a focus, the most relevant paragraphs.
- Large source files read but not edited (fetched from a repository or a URL) get an outline: every definition with
  its exact line number. Local files the agent may edit, diffs and search results always pass whole.
- Space-aligned tables (`kubectl get`, `docker ps`, `tasklist`, PowerShell tables, right-aligned numbers included)
  and JSON Lines are read as tables and records; CSV exports with title lines above the header and fully quoted
  fields are grouped exactly. A table too large to show whole lists the rows not shown by name, and its short view
  fits the same budget as everything else.
- A log too large for its repeats-only view gets a digest within the budget: every line naming a problem, the first
  line of every kind of line (or, for very long lines, every kind as a template with its count and lines), the
  addresses in what is not shown, and line numbers for every gap.
- Deeply nested JSON (SBOMs, package metadata, GeoJSON) fits the budget too: lists inside the data and large keyed
  collections are cut to the most entries that fit, each cut saying how many were left out and how to fetch them;
  records keep every field unless nothing else fits.
- Config, markup and build files (YAML, TOML, INI, XML, Makefiles) are recognised by their own syntax and never folded
  like logs: whole when they fit, otherwise every line down to the indentation that fits, with its line number.
- Field-structured lines (access logs, `ls -l` listings) are never folded like logs: whole when they fit, otherwise
  exact counts of every value per field, every problem line and every line with a rare value (rarest first), and the
  addresses and names of the lines not shown.
- Search results (`grep -rn`, `git grep -n`, `rg -n`): grouped by file losslessly (each path once); when too large,
  every file with its match count and line numbers and the first matches of each.
- Stores the full output locally for one day; the agent fetches what was removed with `pithio more` (an item, a
  record, a field, matching lines, or a page; lists inside the data with `--path`).
- Hooks for Claude Code, GitHub Copilot CLI, Codex CLI, Gemini CLI and Cursor (`pithio init --agent ...`); an MCP
  gateway for any MCP client (`pithio init`, `pithio serve`); `pithio run` for any shell command; `pithio rules`
  for agents without hooks.
- `pithio doctor` checks the installation; `pithio stats` shows what was shortened; `pithio forget` deletes the
  stored originals.
- `pithio show` lists recent shortened outputs and shows one next to what was removed (`--original` for the full
  output); `pithio audit` checks the stored outputs: answer lines kept, tables decode exactly, same input gives the
  same output, originals intact.
- `pithio dashboard`: a page on this computer only: tokens saved over time by source, every shortened output next to
  its original, model usage and spend, agent setup commands, a pause switch, how long originals are kept (1, 7 or 30
  days), and a button to delete stored originals.
- `pithio off` / `pithio on` pause and resume shortening for every agent, or one with `--agent`; `pithio status`; `pithio uninstall
  --agent NAME` removes an agent's hook and keeps the user's settings.
- Safe mode: outputs that look like they hold a secret are never stored.
- `pithio q HANDLE QUERY`: exact answers over a stored output (SQL, or `count`, `find`, `grep`, `contains`), for JSON,
  CSV, logs, search results, config files and documents; `pithio grep [HANDLE] TEXT` for matching lines.
- A command run again with byte-identical output gets one line pointing to the earlier run instead of the output again.
- Prebuilt binaries for Windows x64, macOS (Apple Silicon and Intel) and Linux (x64 and ARM64).

- `pithio diagnose` and the dashboard's Usage page: where an agent's tokens and money go (exact bill from Claude Code's
  session files at list prices, split by part) and the waste in it (cache rebuilds by cause, outputs pithio would
  shorten, large outputs carried after use, repeats, possible loops).
- Fixed: recovery output (`pithio more`) is never shortened again; source files read inside compound shell commands
  are recognised as source.
- `pithio proxy`: a local pass-through proxy for the Anthropic API that records each call's exact bill and what the
  request was made of (counts only); with `--shrink` it also shortens complete and repeats-only tool results in the
  newest turn. `pithio diagnose --source api` and the Usage page show its calls.
- `pithio.wrap(client)` for the Anthropic and OpenAI SDKs in Python and Node: shortens tool results in every request,
  adds the `pithio_more` recovery tool, records each call's bill. Node also gains `compressMessages`, `item`,
  `recoveryTool` and `handleToolCall`. Call records (proxy and libraries) now go to `~/.pithio/calls.jsonl`;
  `pithio diagnose --source api` reads them.
- OpenAI Responses API in `wrap` (Python and Node); Vercel AI SDK middleware `aiSdkMiddleware()` with
  `aiSdkRecoveryTool` (Node).
