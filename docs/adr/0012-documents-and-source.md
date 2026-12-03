# 12. Documents, config and source code

Status: accepted

## Decision
- Config, markup and build files pass whole when they fit (every key may matter, and an edit needs the exact text);
  otherwise an outline with line numbers, then the names of the lines it leaves out (a Makefile's targets get half the
  room).
- Documents over the budget get an outline showing what the whole document holds and which lines hold each part;
  with a focus, the passages most relevant to it. Paragraphs repeated exactly are shown once (level 2).
- Source code that is fetched, not a local file being edited, gets every definition with its line number when too
  large; a local file, a diff or search results pass whole.
