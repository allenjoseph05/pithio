<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.svg">
    <img src="assets/wordmark-light.svg" alt="pithio" width="300">
  </picture>
</p>

<p align="center"><strong>Local context compression for AI agents.<br>Same answers from a fraction of the reading, with every detail one command away.</strong></p>

<p align="center">
  <a href="https://github.com/allenjoseph05/pithio/actions/workflows/ci.yml"><img src="https://github.com/allenjoseph05/pithio/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/allenjoseph05/pithio/releases"><img src="https://img.shields.io/github/v/release/allenjoseph05/pithio?color=1f5fcc" alt="Release"></a>
  <a href="https://pypi.org/project/pithio-sdk/"><img src="https://img.shields.io/pypi/v/pithio-sdk?label=pypi&color=1f5fcc" alt="PyPI"></a>
  <a href="https://www.npmjs.com/package/@pithio/node"><img src="https://img.shields.io/npm/v/@pithio/node?label=npm&color=1f5fcc" alt="npm"></a>
  <a href="BENCHMARKS.md"><img src="https://img.shields.io/badge/benchmarks-public%20%C2%B7%20reproducible-1f5fcc" alt="Benchmarks"></a>
  <a href="LICENSE.md"><img src="https://img.shields.io/badge/license-Apache%202.0-1f5fcc" alt="License: Apache 2.0"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/headline-dark.svg">
    <img src="assets/headline-light.svg" alt="pithio on public benchmarks: lower cost at level accuracy on long documents, stories and papers and developer tool output; more correct answers on system logs" width="100%">
  </picture>
</p>

pithio shortens what your agents read from terminals, APIs, web pages and connected tools, before the model reads it.
It keeps the parts that matter to the question being asked, says what it left out, and stores the full original on
your machine: when the agent needs a detail, it fetches exactly that part.

## Shortened by the question being asked

pithio looks at what the agent is working on (your request, the agent's reason for the call and the tool's arguments)
and keeps the parts of a document that answer it. A small embedding model built into pithio scores every paragraph,
locally, with nothing to download. Code, logs, tables and test runs keep their own exact rules.

| Same document (this README), shortened to about a third | Kept for this question |
|---|---|
| "How do I install it on Windows?" | `irm https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.ps1 \| iex` |
| "Does pithio send my data anywhere?" | "Everything runs on your machine; pithio sends nothing anywhere." |

Nothing is lost: `pithio more HANDLE --about "proxy"` brings back only the left-out paragraphs that match.

## Install and set up (two commands)

```sh
# macOS and Linux
curl -fsSL https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.ps1 | iex
```

Or `pip install pithio`, `npm install -g pithio`, a file from [Releases](https://github.com/allenjoseph05/pithio/releases),
or `cargo install --git https://github.com/allenjoseph05/pithio pithio`. Then connect your agents:

```sh
pithio setup            # every coding agent on this computer, for all projects
pithio doctor           # checks the setup
```

**Codex only:** Codex skips hooks you have not approved, so approve pithio's once: in Codex type `/hooks`, press Enter
on PreToolUse, select the pithio hook and press `t`. `pithio setup` shows these steps and waits for it; `pithio doctor`
runs each installed hook the way its agent does and says if one does nothing.

From each agent's next session, its tool outputs are shortened. `pithio setup codex` (or `claude-code`, `cursor`,
`antigravity`, `opencode`) connects one agent; `pithio remove` disconnects; `pithio dashboard` shows what was saved.

## Benchmarks

Public datasets, questions frozen before any run, each run once, and every result compared with the full original on
the same questions in the same run. Every number has a 95% range and a per-question file, so you can check it yourself.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/forest-dark.svg">
  <img src="assets/forest-light.svg" alt="Accuracy difference and cost saved against the full original, with 95% ranges, for four public benchmarks" width="100%">
</picture>

<!-- generated:results -->
| Benchmark | Source | Questions | Accuracy: full original → pithio | Difference (95% range) | Input tokens | Cost saved | Per question |
|---|---|---:|---|---|---:|---:|---|
| Long documents | [LongBench v2](https://huggingface.co/datasets/zai-org/LongBench-v2) | 74 | 58.1% → **59.5%** | +1.4 pts (−9.5 to +12.2), level | 44% fewer | **64%** (58% to 69%) | [CSV](benchmarks/longbench-v2.csv) |
| Stories and research papers | [QuALITY + Qasper](https://github.com/nyu-mll/quality) | 120 | 77.6% → **78.5%** | +0.8 pts (−4.4 to +6.3), level | 16% more | **13%** (9% to 16%) | [CSV](benchmarks/quality-qasper-fresh.csv) |
| Developer tool output | [GitHub (public)](https://docs.github.com/en/rest) | 171 | 86.5% → **91.8%** | +5.3 pts (−1.7 to +12.7), level | 29% fewer | **70%** (63% to 75%) | [CSV](benchmarks/developer-tool-output.csv) |
| System logs | [Loghub](https://github.com/logpai/loghub) | 54 | 57.4% → **74.1%** | +16.7 pts (+5.9 to +26.0), **more correct** | 60% fewer | **78%** (63% to 89%) | [CSV](benchmarks/loghub.csv) |
| JSON and CSV lookups | [GitHub (public)](https://docs.github.com/en/rest) | 36 | 91.7% → **100.0%** | +8.3 pts (+0.0 to +25.0), level | 64% fewer | **85%** (83% to 86%) | [CSV](benchmarks/json-csv-lookups.csv) |
<!-- /generated:results -->

<details>
<summary><strong>How these were measured</strong></summary>

- **Model:** Claude Haiku through Claude Code (`claude -p`), with pithio connected as it is for users. With pithio,
  the model reads the shortened output and may fetch from the stored original (`pithio more`, `pithio grep`, `pithio q`).
- **Questions:** each set was frozen, and its file checksums recorded, before pithio or the model saw it. Sets were run
  once; nothing was tuned on them afterwards.
- **Ranges:** paired bootstrap (2,000 resamples) over questions, or over whole outputs where one call answered
  several questions about the same output. "Level" means the accuracy range crosses zero; "more
  correct" means the whole range is above zero.
- **Cost:** input-token equivalents from the usage each call reported, at Anthropic's list-price ratios: input 1, cache
  write 1.25 (5 minutes) or 2 (1 hour), cache read 0.1, output 5. Raw token counts are shown beside it.
- **Full method, every round including the weaker ones, and per-question results:** [BENCHMARKS.md](BENCHMARKS.md).

</details>

## Where you can use it

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/entry-points-dark.svg">
  <img src="assets/entry-points-light.svg" alt="Share of each document removed per entry point, for short and long public documents" width="100%">
</picture>

<!-- generated:entry-points -->
| Entry point | For | Question it uses | Removed: short docs | Removed: long docs | Answer quality measured |
|---|---|---|---:|---:|---|
| Coding agents (hook) | Claude Code, Codex, Cursor, Antigravity, OpenCode | the user's request, the agent's reason for the call and the call | 30% | 75% | yes, with Claude Haiku |
| SDK: pithio.wrap and compress_messages (Python, Node) | your own AI apps | the user's request, the model's text in that turn and the call | 46% | 72% | same engine; share removed measured |
| MCP gateway (pithio serve), agent passes focus | MCP clients | the focus the agent passes | 26% | 72% | same engine; share removed measured |
| MCP gateway without focus, or pithio run | MCP clients, terminals | none (a generic outline) | 13% | 73% | same engine; share removed measured |
<!-- /generated:entry-points -->

```python
import anthropic, pithio                      # pip install pithio-sdk
client = pithio.wrap(anthropic.Anthropic())   # tool results shortened; the model's fetches answered for you
```

```js
import Anthropic from '@anthropic-ai/sdk';    // npm install @pithio/node
import pithio from '@pithio/node';
const client = pithio.wrap(new Anthropic());
```

MCP: list your servers in the config and connect your client to `pithio serve --config PATH`. Any shell command:
`pithio run -- COMMAND`. Local proxy, for agents whose hooks cannot replace a result: point the agent's API address
at `http://127.0.0.1:8788` (`pithio proxy --shrink`; Anthropic Messages, OpenAI Chat Completions and Responses).
The newest tool results are shortened, and later requests carry the same shortened text, so the provider's prompt cache
keeps matching. When the model has a shell tool they are shortened with recovery, otherwise only written more compactly.

The MCP gateway is also listed on Glama, where you can browse its tools, check its quality score and try it in the MCP Inspector:

<a href="https://glama.ai/mcp/servers/allenjoseph05/pithio"><img width="380" src="https://glama.ai/mcp/servers/allenjoseph05/pithio/badges/card.svg" alt="pithio MCP server"></a>

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/how-it-works-dark.svg">
  <img src="assets/how-it-works-light.svg" alt="Tool output is split into units, scored against the question, the best kept with a note, and the original stored for fetching" width="100%">
</picture>

- **Terminals and repositories:** test runs, builds, compiler diagnostics, git log and diff, file lists.
- **Tables and structured data:** JSON API responses, CSV and delimited tables, YAML and TOML.
- **Logs and search:** application logs, failed CI jobs, code and text search matches.
- **Documents and web pages:** READMEs, docs pages, fetched pages and manuals, shortened by the question being asked,
  with a small embedding model built into the binary (no download, nothing leaves your machine).

Source files the agent is editing and short outputs are left alone. Output is never larger than the input, and the same
input always gives the same output, so prompt caches keep working.

## Every output says what it did

Each shortened output opens with a note naming its level: **lossless** (the same data, written more compactly),
**repeats only** (every distinct kind of line shown, repeats counted) or **focused** (some parts left out; the note says
which and how to get them).

```text
test sample::case_001 ... ok
[... 79 more lines of the kinds shown above (other numbers) ...]
test sample::reports_expired_session ... FAILED

[pithio: level 2, repeats only: every kind of line is shown, repeats folded with exact counts; original 1,204 tokens: kept locally as handle 3f2a9c1e8b7d6a54]
```

Anything left out comes back by its handle:

```sh
pithio more HANDLE --about "retry policy"   # the parts that best match, in any output
pithio more HANDLE --grep timeout           # matching lines
pithio q HANDLE "count status = 500"        # exact counts, sums, filters and lookups over tables
pithio more HANDLE                          # the whole original, page by page
```

### Details from before a summary

When a long conversation is summarised, exact details drop out of the agent's context, but not out of the session file your agent keeps on your
computer. pithio finds them again, word for word:

```sh
pithio recall "error of the login test"              # the earlier passages that best match
pithio recall "what did the user decide about ports" # also what you said, with the question you answered
pithio recall --grep session.rs:88                   # every line with this text
pithio recall --entry 412                            # one message or output in full
```

This works with the conversations of Claude Code, Codex, Cursor and OpenCode (Cursor saves no tool outputs, so there only messages and
calls are found). Claude Code, Codex and OpenCode are told about it right after each summary. pithio keeps no copy or index of your conversations.

And you can always see what your agent received:

```sh
pithio show        # recent shortened outputs, each next to its original
pithio audit       # checks every stored output against what its note promised
pithio gain        # tokens saved today, this week, all time
pithio dashboard   # the same in a local web page
```

## Privacy

Everything runs on your machine; pithio sends nothing anywhere. Originals, and the shortened results the proxy sent, are kept locally for 7 days by default (`~/.pithio`; 1, 7 or 30 in the dashboard's settings), within a 500 MB limit (oldest out first);
`pithio forget` deletes them. Outputs that look like they hold a secret are never stored.

## Building from source

```sh
cargo build --release -p pithio
cargo test --release -p pithio-core -p pithio
python benchmarks/build.py --check      # every chart and table matches benchmarks/benchmarks.json
```

## Contributing

Contributions are welcome, including first contributions. Issues labelled
[good first issue](https://github.com/allenjoseph05/pithio/labels/good%20first%20issue) are scoped, explain where to
look, and come with help. Start with [CONTRIBUTING.md](CONTRIBUTING.md); questions go to
[Discussions](https://github.com/allenjoseph05/pithio/discussions). Security reports: [SECURITY.md](SECURITY.md).

## Licence

[Apache License 2.0](LICENSE.md). Versions 0.1.0 and 0.1.1 were first released under FSL-1.1-ALv2; they are also
available under the Apache License 2.0. The embedded model potion-base-8M is MIT-licensed
([its licence](crates/pithio-core/assets/potion-base-8M/LICENSE.md)).
