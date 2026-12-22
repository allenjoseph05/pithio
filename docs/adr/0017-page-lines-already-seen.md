# 17. Lines of a page the subagent already has

Status: accepted

## Context
A documentation site repeats its menu, header and footer on every page, and a subagent that reads several pages of one
site gets them again each time. A subagent without a shell cannot fetch anything back, so level 3 views are not given to
it and its pages passed whole.

## Decision
- A run of at least 4 lines and 600 characters that is in another page this subagent fetched, word for word and in the
  same order, is replaced by one line naming the lines, the result they are in and its address. The rest of the page is
  unchanged. This is level 2: nothing is left out that the model does not already have.
- The other page is read from the subagent's own transcript, so it is compared as the model saw it, shortened or not.
  pithio keeps no record of its own.
- "Already has" must be certain. The other page came in the last 30 minutes; since then there was no compaction and no
  request with a smaller context than the one before; the last request was under 100,000 tokens. Claude Code can clear old
  results from a full context without recording it, and these limits stay well away from that.
- Only subagents. In the main conversation a rewind takes results out of the context, and the hook cannot see that.
- Fetching the same address again gives the page again: the agent asked for it. Of two results for one address only the
  later one is named.
- The frame Claude Code puts around an untrusted page is never hidden or crossed, and a page whose frame is not one
  opening and one closing line passes whole. The note never quotes the page. An address that is not plain, or looks like
  it holds a secret, is not named.
- Between this and the engine's own view of a page, the shorter one is given.

## Consequences
The same page can give a different view later in a conversation, as with a rerun command (0011); a result already in the
context never changes. `pithio audit` checks that every other line is there unchanged and that the numbers in each note
fit. It cannot check the other page, which is only in the transcript.
