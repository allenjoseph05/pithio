# 11. Stored originals and recovery

Status: accepted

## Decision
- Originals are stored locally (`~/.pithio/originals`) for a day, written atomically, named by their handle.
- Recovery commands are read-only (`more`, `q`, `grep`); `pithio init` pre-approves exactly these for the agent and
  `pithio uninstall` removes them.
- A command run again in the same session with byte-identical output, within two hours and with no compaction since,
  gets one line naming the earlier run instead of the output again; anything unsure gives the usual view.
- A local file being read (a Read, `cat FILE`) passes whole: the agent may edit it, and an edit needs the exact text.
