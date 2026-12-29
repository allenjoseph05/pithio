# 23. The proxy sends the same shortened text again

Status: accepted (extends [0003](0003-cache-safety-and-determinism.md) and
[0015](0015-what-is-stored-and-for-how-long.md))

## Context
An agent behind `pithio proxy --shrink` never sees that a result was shortened: its history holds the original and every
request sends it again. Only the newest result was shortened, so each one went back to full size on the next call. The
saving lasted one call, and the provider's prompt cache missed from that result on.

## Decision
- The text sent in place of a result is kept in `originals/views`, named by the original's handle and a hash of the tool
  call id and the number of the text part. Every later request with that call and that original gets the kept text.
- An older result is never computed again: a focused view depends on the user's last question, and a new version of
  pithio may word a view differently. The newest result is shortened for the question asked now, even if a text is kept
  for its call id: some models use the same ids in every conversation. If it is sent whole, that kept text is removed.
- A result without a kept text is shortened only while it is the newest. An older one was sent whole before, and
  changing it now would cause the cache miss this avoids.
- A result is shortened only if its text can be kept. If writing fails, or the original or the view looks like it holds
  a secret, the original is sent.
- Without a shell tool the original is still not stored, but the shortened text is. Keeping it in memory only would
  change the bytes after a restart of the proxy.
- Kept texts follow the retention time, the size limit and `pithio forget`. Use renews them. If the original a view
  refers to is gone, it is stored again from the request.
- The savings log records a result once, when it is shortened. The call log counts the results sent again separately.
  The dashboard shows them beside the tokens saved and never adds them to it: most of those tokens would have been
  cache reads, which cost a fraction of new input.

## Consequences
Outputs that look like they hold a secret now pass whole through the proxy; some were shortened for one call before. A
conversation left idle for longer than the retention time, or continued after `pithio forget`, sends its older results
whole again. That can be more than the model accepts; start a new conversation then.

A request that offers no shell tool, such as one for a summary, still carries the focused views of earlier results,
although the model cannot fetch what they leave out. This is an exception to [0001](0001-contract-levels.md): sending
those results whole could go over the model's limit.
