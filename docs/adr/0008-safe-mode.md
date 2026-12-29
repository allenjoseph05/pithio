# 8. Safe mode: secrets are never stored

Status: accepted

## Decision
- An output that looks like it holds a secret is not stored. Lines that look like secrets are shown exactly; the rest
  is shortened as usual, with a stored copy in which those lines are replaced by a marker. When the shortened view would
  leave such a line out, it comes at the end with its line number. A multi-line secret (a private key), or an output
  mostly of secrets, passes whole.
- Web pages and JSON responses are still shortened without storing the original (the source can be fetched again).
- In GitHub Actions logs, where GitHub masks registered secrets as `***`, only the strong rules run.
- After a pre-step (CI prefixes removed, progress redraws resolved) the inner text is checked again: removing a prefix
  can reveal a credential line.
