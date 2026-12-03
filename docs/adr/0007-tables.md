# 7. Tables

Status: accepted

## Decision
- Level 1: columns whose value stays the same over runs of consecutive rows are written once per run on a `> ` line;
  used only when decoding gives back every line exactly and it saves at least 15 %.
- A table too large to show whole shows its first rows (or the rows most relevant to a focus) with value counts over
  every column and an index of what is not shown: the rows by name when a column names every row, otherwise the groups
  of rows sharing values.
- Space-aligned tables (`kubectl get`, `docker ps`, PowerShell) are split only where every line has a space at the
  same edge, so nothing but padding is lost; right-aligned columns move an edge left, never past the previous one.
- A table is never folded like a log: its numbers and names are the data.
