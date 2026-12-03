# Comments policy

The code has no comments. Names and structure say what the code does; decisions about why live in
[`docs/adr`](../../docs/adr); known limitations are issues.

Allowed:
- `///` documentation on public items and `//!` module documentation: what a public function, type or module does
  for someone using it. No history, no references to plans, benchmarks or internal documents.
- `// SAFETY:` on `unsafe` blocks: why the block is sound.

Everything else is removed. CI runs `python tools/comments/comments.py check`, which fails when a file has more comment
lines than `baseline.json` records. The baseline only goes down: after removing comments, run
`python tools/comments/comments.py baseline` and commit it.

When you feel a comment is needed:
- it repeats the code: delete it;
- it explains a decision: write or extend an ADR in `docs/adr`;
- it apologises for a workaround: open an issue and fix the code instead;
- it describes code that has changed: delete it.

The review tool: `python tools/comments/comments.py extract [PATH]` lists every comment block (public documentation
excepted) in `tools/comments/review.jsonl`; `apply DECISIONS.json` deletes, keeps or rewrites blocks by id.
