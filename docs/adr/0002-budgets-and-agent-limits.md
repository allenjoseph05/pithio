# 2. Views fit the agent's own output limits

Status: accepted

## Context
Agents cut or store long tool results: Claude Code keeps Bash results up to about 30,000 characters in context and MCP
text up to about 50,000. A view over those limits is shown as a preview of a file, which defeats the shortening.

## Decision
- A complete view (level 1, or level 2 with every item or kind shown) is used whenever it fits `full_view_tokens`
  (6,000 by default); only larger outputs get a level 3 view.
- The hook targets 25,000 characters for Bash and PowerShell and 40,000 for MCP tools. A view over that is tightened
  (fewer items, shorter previews, fewer rows) in fixed steps; an output many times the limit goes to the tightest step
  at once, since each pass over megabytes takes seconds.
- A result still over the limit after every step is not sent as a view: the output is left to the agent's own handling.
- Where the reader has no output limit (the SDK, the proxy), a complete JSON view is also used when it is at most 40 %
  of the original and 40,000 tokens.
- Output is never longer than the input and never empty for a non-empty input.
