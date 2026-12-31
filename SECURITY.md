# Security

## Reporting a vulnerability

Please report security issues privately through the repository's **Security → Report a vulnerability** page (GitHub
private vulnerability reporting), not in a public issue. Include the version (`pithio --version`), the system, and
steps to reproduce. You will get an answer within a few days.

## What pithio stores, where, and for how long

pithio runs entirely on your machine and sends nothing anywhere.

- **Originals.** When pithio shortens an output, the full output is saved in `~/.pithio/originals/<handle>.txt`
  (or under `PITHIO_HOME`), so the agent can fetch what was removed. Originals are deleted after
  7 days by default (1, 7 or 30 in the settings);
  `pithio forget` deletes them all at once. On Linux and macOS the folder is readable by your user only (0700, files
  0600); on Windows it inherits your user profile's permissions.
- **Shortened results of the proxy.** `pithio proxy --shrink` saves the shortened text it sent in
  `~/.pithio/originals/views`, so it can send the same text again. This also happens when the model has no shell tool
  and the original itself is not saved. The retention time, the size limit, `pithio forget` and the rule on secrets
  apply to it as they do to originals.
- **Savings log.** `~/.pithio/savings.jsonl` records, per shortened output, the tool name, token counts, the method
  used and the handle. It holds no output content.
- **Secrets.** An output that looks like it holds a secret (private keys, provider tokens, passwords in URLs,
  credential lines, long random values) is never stored. Either it passes through whole, or the lines that look
  secret, and all others with the same value, are shown as they are and the stored copy has those lines removed.
- **Debug recording.** Only when you set `PITHIO_HOOK_RECORD` does the hook save the raw events it receives, and it
  skips events that look like they hold a secret.

## How pithio fails

The hooks fail open: if anything goes wrong (an input pithio cannot handle, a bug, an event larger than its limit),
the hook prints nothing and the agent receives its original output unchanged. pithio never makes an output larger
and never returns an empty one for a non-empty input.

## Known limits

- In GitHub Actions logs, GitHub replaces registered secrets with `***`; there pithio applies only its strongest
  rules (key formats, credential lines), so an unregistered secret in no known format on no credential line is not
  detected.
- The store is not encrypted; it has the protection of your user account.
