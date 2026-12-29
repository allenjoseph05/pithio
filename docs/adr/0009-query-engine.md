# 9. Exact queries over stored outputs (`pithio q`)

Status: accepted

## Decision
- Outputs become frames: tables with typed columns and an address per row (`line N`, a JSON path). A frame is used only
  if its values are found again in the original (the round-trip check).
- Queries run in SQLite, in memory and read-only: an authorizer allows reading and functions only; values up to 10 MB,
  SQL up to 1 MB, 3 seconds per query. Inputs over 16 MB build no tables.
- Names are forgiving: exact, then case-insensitive, then a unique prefix, then a unique dotted suffix; an ambiguous name
  lists its candidates.
- Shortcuts: `count <condition>`, `find <column> = <value>`, `grep <text>`, `search <words>` (documents: a ranking, a best
  guess); `<column> contains <text>` works in any condition. Text comparison is NUL-safe and ASCII case-insensitive.
- A blank CSV cell is NULL, and comparing its column with `''` finds it too: a CSV does not say which one it means.
- Results keep the original order and carry their addresses; the note shows the query as understood.
- `pithio grep [HANDLE] TEXT` is a direct command; without a handle it searches the newest stored output and names it.
