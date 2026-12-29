# 3. Prompt-cache safety and determinism

Status: accepted

## Decision
- Only the newest tool result is shortened; system prompts, tool definitions, the rest of earlier turns and thinking
  blocks are forwarded untouched, byte for byte. A result the proxy shortened in an earlier request is sent again as it
  was sent then ([0023](0023-the-proxy-sends-the-same-text-again.md)). No headers are added upstream.
- The same input gives the same bytes: no times, counters or random ids in a view. Handles are content hashes
  (SHA-256 of the original, first 16 hex characters), so a repeated output gets the same handle.

## Consequences
Provider prompt caches keep hitting; reruns are byte-identical, which the identical-rerun note relies on.
