# 1. Every shortened output states its contract level

Status: accepted

## Context
An agent cannot tell from a shortened output what was left out. Small models in particular guess a value they were not
shown (item 535 after "showing only the first 30") instead of fetching it.

## Decision
Every shortened output opens with a note naming one of three levels:
1. **Lossless**: the same data written more compactly (tables for JSON lists, regrouped table columns, search results
   grouped by file, aligned tables without padding). Decoding gives back every value; formatting changes are declared.
2. **Repeats only**: every distinct value or kind of line is shown; repeats are counted exactly.
3. **Focused**: parts are left out; the note says what, how much, and that it is not shown ("do not guess them, fetch
   the one you need").
When in doubt a view states the lower level. The full original is stored and named by a handle; `pithio more`,
`pithio q` and `pithio grep` recover any part of it. `pithio audit` checks each stored output against its level.

## Consequences
Outputs carry a short note. Level 3 views are safe only with recovery available, so integrations that cannot offer
recovery (a plain proxy) use levels 1 and 2 only.
