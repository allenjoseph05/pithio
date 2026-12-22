# Contributing

Thank you for helping. Bug reports with a reproducible example are the most useful contribution.

## Your first contribution

New to open source, or to Rust? You're welcome here.

1. Pick an issue labelled [good first issue](https://github.com/allenjoseph05/pithio/labels/good%20first%20issue).
   Each one says what to change, where to look and when it's done.
2. Comment on the issue that you'd like to work on it. It will be assigned to you, usually within a day, so two people
   don't do the same work.
3. Fork the repository, make the change on a branch, and run the checks below.
4. Open a pull request that links the issue (`Fixes #12`). A draft pull request early on is fine if you'd like
   feedback before you finish.
5. That's it. There is nothing to sign.

Stuck, or unsure about an approach? Ask in the issue or in
[Discussions](https://github.com/allenjoseph05/pithio/discussions). There are no silly questions.

## Reporting a bug

Open an issue with: the version (`pithio --version`), your system and agent, the command or tool that produced the
output, and what you expected. If pithio shortened something badly, the smallest output that shows it helps most;
remove anything private from it first.

## Changing the code

The product is Rust (`crates/pithio-core`: the engine; `crates/pithio`: the command line, hooks and MCP gateway).

```sh
cargo build --release -p pithio
cargo test --release -p pithio-core -p pithio
cargo clippy --release -p pithio-core -p pithio -- -D warnings
```

Through cargo, pithio uses `target/dev-home` instead of `~/.pithio`, so tests never touch your own store or savings log.
When you run a built `pithio` directly, set `PITHIO_HOME` to a temporary folder.

Rules every change keeps:

- **Never worse than doing nothing.** Output is never larger than the input and never empty for a non-empty input;
  an output pithio does not recognise passes through unchanged.
- **Never silent.** Whatever is removed is announced in a `[pithio: ...]` note and can be fetched back.
- **Deterministic.** The same input gives the same output, byte for byte (prompt caches depend on it).
- **Errors are kept.** Error lines, failures, file:line locations and stack frames of the user's code are never
  dropped.
- **Secrets are never stored.**

Add a test for the case you change.

## Code style

- **No comments in the code.** Names and structure say what the code does. Public items keep short `///`
  documentation of what they do for a user, and `unsafe` blocks keep a `// SAFETY:` note. Why a decision was made goes
  in an architecture decision record in [`docs/adr`](docs/adr); a known limitation is an issue. CI fails when a change
  adds comment lines (`python tools/comments/comments.py check`; policy in `tools/comments/README.md`).
- **Commit messages and pull requests** describe the change and its reason, in plain words.

## Licence of contributions

There is no agreement to sign. The project is licensed under the [Apache License 2.0](LICENSE.md), and by sending a
pull request you agree that your contribution is licensed under it too, as section 5 of that licence says. You keep
the copyright in your work.

The engine, hooks, SDKs, gateway and command line stay open source under Apache 2.0. Any paid features for teams are
separate code, not part of this repository.

## Licence

Apache License 2.0, see [LICENSE.md](LICENSE.md).
