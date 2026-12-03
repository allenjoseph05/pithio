# 3. Prompt-cache safety and determinism

Status: accepted

## Decision
- Only the newest tool result is changed; system prompts, tool definitions, earlier turns and thinking blocks are
  forwarded untouched, byte for byte. No headers are added upstream.
- The same input gives the same bytes: no times, counters or random ids in a view. Handles are content hashes
  (SHA-256 of the original, first 16 hex characters), so a repeated output gets the same handle.

## Consequences
Provider prompt caches keep hitting; reruns are byte-identical, which the identical-rerun note relies on.
