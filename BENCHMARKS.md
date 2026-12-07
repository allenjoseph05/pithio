# Benchmarks

Every result here comes from [benchmarks/benchmarks.json](benchmarks/benchmarks.json); the charts and tables are
generated from it by [benchmarks/build.py](benchmarks/build.py), and `python benchmarks/build.py --check` fails if any of
them disagrees with the data. Each benchmark has a per-question file with both scores, tokens and cost.

## Method

- **Public data only.** Each workload comes from a public dataset or public GitHub data, sampled by fixed rules.
- **Frozen before running.** Questions, the sample and the scoring were fixed, and the data files' checksums recorded,
  before pithio or the model saw them. Each set was run once and nothing was tuned on it afterwards. Earlier rounds
  that went worse are reported below, not replaced.
- **Same run, same questions.** pithio is always compared with the full original on the same questions in the same
  run. Answers vary between runs, so differences across runs are not meaningful.
- **Model.** Claude Haiku through Claude Code (`claude -p`), pithio connected as it is for users: the model reads the
  shortened output and may run `pithio more`, `pithio grep` and `pithio q` on the stored original.
- **Scoring.** Each dataset's own measure (exact match, multiple-choice accuracy, Qasper's yes/no accuracy and span F1).
- **Ranges.** Paired bootstrap, 2,000 resamples, 95%: over questions, or over whole outputs where one model call
  answered several questions about the same output (developer tool output, system logs), since those questions
  are not independent. *Level* means the range of the accuracy difference
  crosses zero; *more correct* means the whole range is above zero.
- **Tokens and cost.** Tokens are the input tokens each call reported, cache included, summed over all turns. Cost is in
  input-token equivalents at Anthropic's list-price ratios: input 1, cache write 1.25 (5 minutes) or 2 (1 hour, what
  Claude Code uses), cache read 0.1, output 5. Each call starts a new session, so the original pays to write the whole
  output to the cache, and a fetch turn mostly reads from it.

## Results

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/forest-dark.svg">
  <img src="assets/forest-light.svg" alt="Accuracy difference and cost saved against the full original, with 95% ranges" width="100%">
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

<!-- generated:sections -->
### Long documents

- **Data:** [LongBench v2](https://huggingface.co/datasets/zai-org/LongBench-v2); licence: Apache-2.0. File SHA-256 `15d61c22d92c96900b3c4948b6aeea218d3214b676a65df48e7b8555604c7fe2`.
- **Sample:** All 74 single-document questions of the short band (documents of 8,000-32,000 words); multiple choice A-D. Frozen 2026-12-07, before any run; run once.
- **Measure:** accuracy (chance is 25%). pithio 0.1.5, Claude Code hook.

| | Full original | pithio | Difference (95% range) |
|---|---:|---:|---|
| Score | 58.1% | **59.5%** | +1.4 pts (−9.5 to +12.2) |
| Input tokens per question | 36,096 | 20,164 | 44% fewer (23% to 60% fewer) |
| Cost per question (input-token equivalents) | 74,058 | **26,928** | **64% saved** (58% to 69%) |

pithio scored higher on 9 questions and lower on 8. The model fetched from the stored original for 11 of 74 questions. Per question: [benchmarks/longbench-v2.csv](benchmarks/longbench-v2.csv).

### Stories and research papers

- **Data:** [QuALITY (dev)](https://github.com/nyu-mll/quality) and [Qasper (test)](https://huggingface.co/datasets/allenai/qasper); licence: QuALITY: each article's own licence; Qasper: CC BY 4.0.
- **Sample:** 120 questions never used before (60 per set), drawn by a fixed seed from a set frozen on 2026-11-30. Frozen 2026-12-07, before any run; run once.
- **Measure:** QuALITY accuracy; Qasper yes/no accuracy and span F1 (the datasets' own measures). pithio 0.1.5, Claude Code hook.

| | Full original | pithio | Difference (95% range) |
|---|---:|---:|---|
| Score | 77.6% | **78.5%** | +0.8 pts (−4.4 to +6.3) |
| Input tokens per question | 8,719 | 10,112 | 16% more (8% to 25% more) |
| Cost per question (input-token equivalents) | 18,303 | **16,012** | **13% saved** (9% to 16%) |

pithio scored higher on 15 questions and lower on 17. The model fetched from the stored original for 10 of 120 questions. Per question: [benchmarks/quality-qasper-fresh.csv](benchmarks/quality-qasper-fresh.csv).

| Group | Questions | Full original | pithio | Difference (95% range) |
|---|---:|---:|---:|---|
| Qasper (research papers) | 60 | 71.9% | 68.6% | −3.3 (−9.1 to +1.8) |
| QuALITY (stories) | 60 | 83.3% | 88.3% | +5.0 (−3.3 to +13.3) |

### Developer tool output

- **Data:** [GitHub REST API](https://docs.github.com/en/rest); licence: public repositories, each under its own licence.
- **Sample:** 50 public outputs (REST API commit pages, failed Actions logs, code search results, READMEs) in two stages, sampled by fixed seeds; 171 questions generated by code from the originals (lookups, counts, sums, extremes, line numbers, 'does X occur', the first error line). Frozen 2026-12-02, before any run; run once.
- **Measure:** exact-match accuracy. pithio 0.1.2, Claude Code hook.

| | Full original | pithio | Difference (95% range) |
|---|---:|---:|---|
| Score | 86.5% | **91.8%** | +5.3 pts (−1.7 to +12.7) |
| Input tokens per question | 11,630 | 8,284 | 29% fewer (12% to 41% fewer) |
| Cost per question (input-token equivalents) | 26,559 | **8,046** | **70% saved** (63% to 75%) |

pithio scored higher on 15 questions and lower on 6. The model fetched from the stored original for 150 of 171 questions. Per question: [benchmarks/developer-tool-output.csv](benchmarks/developer-tool-output.csv).

| Group | Questions | Full original | pithio | Difference (95% range) |
|---|---:|---:|---:|---|
| READMEs | 33 | 81.8% | 100.0% | +18.2 (+0.0 to +36.4) |
| JSON API pages | 52 | 90.4% | 100.0% | +9.6 (+0.0 to +23.1) |
| CI logs | 47 | 74.5% | 72.3% | −2.1 (−20.0 to +11.8) |
| code search results | 39 | 100.0% | 97.4% | −2.6 (−7.7 to +0.0) |

### System logs

- **Data:** [Loghub (2,000-line samples)](https://github.com/logpai/loghub); licence: freely available for research.
- **Sample:** 15 systems (HDFS, Hadoop, Spark, Linux, OpenSSH, Windows, Zookeeper, ...); 54 questions generated by code (counts, line numbers, 'does X occur', first error line). OpenStack does not fit the model whole and is left out of the comparison. Frozen 2026-12-02, before any run; run once.
- **Measure:** exact-match accuracy. pithio 0.1.2, Claude Code hook.

| | Full original | pithio | Difference (95% range) |
|---|---:|---:|---|
| Score | 57.4% | **74.1%** | +16.7 pts (+5.9 to +26.0) |
| Input tokens per question | 38,363 | 15,329 | 60% fewer (43% to 74% fewer) |
| Cost per question (input-token equivalents) | 94,636 | **21,145** | **78% saved** (63% to 89%) |

pithio scored higher on 11 questions and lower on 2. The model fetched from the stored original for 46 of 54 questions. Per question: [benchmarks/loghub.csv](benchmarks/loghub.csv).

| Group | Questions | Full original | pithio | Difference (95% range) |
|---|---:|---:|---:|---|
| count | 14 | 92.9% | 92.9% | +0.0 (−21.4 to +21.4) |
| first error | 12 | 0.0% | 8.3% | +8.3 (+0.0 to +25.0) |
| line number | 14 | 28.6% | 85.7% | +57.1 (+21.4 to +85.7) |
| occurs | 14 | 100.0% | 100.0% | +0.0 (+0.0 to +0.0) |

### JSON and CSV lookups

- **Data:** [GitHub REST API](https://docs.github.com/en/rest); licence: public repositories, each under its own licence.
- **Sample:** 9 public outputs from repositories drawn at random (7 JSON API pages: commits, issues, releases, contributors; 2 CSV files of 50 KB-2 MB); 4 questions per output by a fixed rule (counts, filters, lookups, extremes), answers computed by Python's own JSON and CSV readers. Frozen 2026-12-01, before any run; run once.
- **Measure:** exact-match accuracy. pithio 0.1.2, Claude Code hook (pithio q allowed).

| | Full original | pithio | Difference (95% range) |
|---|---:|---:|---|
| Score | 91.7% | **100.0%** | +8.3 pts (+0.0 to +25.0) |
| Input tokens per question | 17,104 | 6,128 | 64% fewer (57% to 71% fewer) |
| Cost per question (input-token equivalents) | 37,360 | **5,758** | **85% saved** (83% to 86%) |

pithio scored higher on 3 questions and lower on 0. The model fetched from the stored original for 32 of 36 questions. Per question: [benchmarks/json-csv-lookups.csv](benchmarks/json-csv-lookups.csv).

| Group | Questions | Full original | pithio | Difference (95% range) |
|---|---:|---:|---:|---|
| JSON API pages | 28 | 100.0% | 100.0% | +0.0 (+0.0 to +0.0) |
| CSV tables | 8 | 62.5% | 100.0% | +37.5 (+0.0 to +75.0) |
<!-- /generated:sections -->

## History: documents across rounds

The same document questions were run as the document feature changed. Round 1 used a generic outline and was behind
on QuALITY; question-aware selection (round 2) and cheaper fetching on questions never used before (round 3) brought
it level.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/history-dark.svg">
  <img src="assets/history-light.svg" alt="Accuracy difference against the full document on QuALITY and Qasper across three rounds" width="100%">
</picture>

<!-- generated:history -->
| Round | Date | pithio | Questions | QuALITY: original → pithio (difference) | Qasper: original → pithio (difference) |
|---|---|---|---|---|---|
| 1 | 2026-12-02 | 0.1.3 (generic document outline) | 240 (frozen 2026-11-30) | 85.0% → 79.2% (−5.8, −14.2 to +2.5) | 57.2% → 61.7% (+4.4, −1.1 to +10.2) |
| 2 | 2026-12-07 | 0.1.5 (question-aware documents) | the same 240 | 85.8% → 85.0% (−0.8, −6.7 to +5.0) | 63.8% → 64.0% (+0.2, −3.6 to +4.5) |
| 3 | 2026-12-07 | 0.1.5 (question-aware documents, pithio more --about) | 120 never used before | 83.3% → 88.3% (+5.0, −3.3 to +13.3) | 71.9% → 68.6% (−3.3, −9.1 to +1.8) |

Round 1: QuALITY re-scored from the saved answers after the run: its answer key counts options from 1, the first scorer counted from 0; the same correction for every condition, no new model calls.
<!-- /generated:history -->

## Entry points

The same engine runs behind every entry point. Answer quality above is measured through the Claude Code hook; for the
others, the share of each document removed is measured on the same public documents and questions.

<!-- generated:entry-points -->
| Entry point | For | Question it uses | Removed: short docs | Removed: long docs | Answer quality measured |
|---|---|---|---:|---:|---|
| Coding agents (hook) | Claude Code, Codex, Cursor, Copilot, Gemini CLI and more | the user's request, the agent's reason for the call and the call | 30% | 75% | yes, with Claude Haiku |
| SDK: pithio.wrap and compress_messages (Python, Node) | your own AI apps | the user's request, the model's text in that turn and the call | 46% | 72% | same engine; share removed measured |
| MCP gateway (pithio serve), agent passes focus | MCP clients | the focus the agent passes | 26% | 72% | same engine; share removed measured |
| MCP gateway without focus, or pithio run | MCP clients, terminals | none (a generic outline) | 13% | 73% | same engine; share removed measured |
<!-- /generated:entry-points -->

## Shorter views, answers kept (no model)

What the agent reads before fetching anything, and whether the expected answers are still in it.

<!-- generated:views -->
| Workload | Tokens saved | Answers visible in the shorter view |
|---|---:|---:|
| 10 GitHub API commit pages (100 commits each) | **92%** | 27 / 27 |
| 36 fresh tool outputs (JSON, CI logs, search results, READMEs) | **84%** | 56 / 71 |
| 42 YAML and TOML config files | **32%** | 110 / 126 |
<!-- /generated:views -->

## Safety and speed

<!-- generated:checks -->
| Check | Result | Scope |
|---|---|---|
| output longer than its input | **0** | 805 development inputs, each twice with a fresh store |
| empty output for a non-empty input | **0** | the same 805 inputs |
| different output for the same input | **0** | the same 805 inputs |
| query engine disagreements with SQLite and a reference engine | **0 of 219,090 queries** | fuzzed tables |
| time per output under 8,000 tokens, 95th percentile | **161 ms** | 49 inputs frozen for the release check |
<!-- /generated:checks -->

Hook time on long fetched pages (real paragraphs, with a question; process start included):

<!-- generated:latency -->
| Page | Size | Time for the hook (median of 5) | Result |
|---|---:|---:|---|
| HTML | 0.1 MB | 231 ms | shortened |
| HTML | 0.5 MB | 840 ms | shortened |
| HTML | 1 MB | 1,408 ms | shortened |
| HTML | 2 MB | 2,722 ms | shortened |
| HTML | 4 MB | 5,419 ms | shortened |
| plain text | 0.1 MB | 302 ms | shortened |
| plain text | 0.5 MB | 1,163 ms | shortened |
| plain text | 1 MB | 1,999 ms | shortened |
| plain text | 2 MB | 3,653 ms | shortened |
| plain text | 4 MB | 5,131 ms | shortened |
<!-- /generated:latency -->
