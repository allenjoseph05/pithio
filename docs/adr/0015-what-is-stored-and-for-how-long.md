# 15. What is stored, and for how long

Status: accepted (extends [0011](0011-store-and-recovery.md) and [0013](0013-sandboxed-agents.md))

## Context
An original is worth keeping only when the agent was given a handle to it. Originals used to be written while a view was
still being tried, so every view dropped for saving nothing left a copy behind, and every shell output of 2,000
characters or more was stored in case its command ran again. Most stored originals had no view. Cleanup and the size
limit looked at the home's folder only: originals stored from a sandbox never expired, and the records of commands run
were never removed.

## Decision
- The engine holds originals in memory while it decides (`Store::draft`) and writes one when, and only when, its handle
  is in the text about to be given (`keep_named`). If that write fails, the output passes whole.
- A run of a command is recorded as a SHA-256 of its output and a time, never the output. The original is stored when a
  rerun note refers to it. Records older than the two hours in which they can match are removed.
- Expiry, the size and the size limit cover the sandbox folder too. The home does this; a sandboxed process cleans only
  its own folder, and the home's originals do not count against it.
- An original stored in both folders lasts until the later of its two expiries, and each copy has its own.
- An agent's sandbox can write to the sandbox folder, so cleaning it is strict: only files named exactly as pithio names
  them (16 hex digits, then `.txt`, `.shown.txt` or `.exp`) are deleted, and nothing is deleted when the folder is a
  link to somewhere else.
- Agents do use that folder for work of their own. pithio does not count or delete such files, and `pithio doctor` names
  them.

## Consequences
The disk holds what a view can lead back to and nothing else, so less of the user's output is kept. An output that
passed whole has no handle, as before, and no stored copy.
