# 22. Looking up the saved conversation

Status: accepted

## Context
When a conversation gets long, the agent replaces it with a summary. Exact details are then gone from its context: an error message, a
number, a line of code, what the user decided. The agent guesses, or does the work again. Yet nothing is lost on disk: Claude
Code, Codex, Cursor and OpenCode keep the whole conversation in their own session files and only mark where the summary was made.

## Decision
- **`pithio recall "question"`** returns the passages of the saved conversation that match best, word for word, in about 2,000
  tokens. Each names its entry, time, speaker and lines. `--entry N` reads an entry in full, page by page; `--grep` lists every
  line with a text; `--sessions` lists the conversations of a folder.
- **No index and no copy.** Every look-up reads the session file. Nothing can be out of date, and nothing private is kept twice.
- **One model, one reader per agent.** A reader turns a session into numbered entries: user, agent, call, result, notice,
  summary. Numbers follow the order in the file, which only grows, so a number never changes. Lines that cannot be
  read are passed over: the last one may be half written.
- **Which conversation:** the one named with `--session`, else the running one (from the agent's environment), else the newest of
  the folder, and then the answer says so. A running conversation that is not saved is an error, never a reason to answer from
  another one. An id is letters, digits, `-` and `_`, never a path, because the command runs without a permission prompt.
- **What is searched:** only what the last summary replaced; the rest is still in the agent's context. `--all` adds it. Earlier look-ups
  are copies and are left out. An output pithio shortened is searched in its stored original, and one the agent moved to a file
  beside its session in that file. No other path found in a text is opened.
- **Ranking:** shared words and exact names (files, identifiers, words in backticks or quotes) first, then nearness in meaning. Results count
  more than talk about them, unless the question asks what the user said or what was decided. Of a text seen several times the
  latest is taken. A name that occurs nowhere is reported as absent.
- **Who is speaking stays visible.** Notices from programs and other agents are never shown as the user's words. A short reply ("ok") comes with
  the question it answers. A message the user went back from is marked. The answer calls itself a record, not a new request.
- **The agent is told once, right after a summary**: by the session-start hook in Claude Code and Codex, by the request for the
  summary in OpenCode. Cursor has no such place; there the command works without the note. The note depends only on the
  session id and stands at the end of what was sent, so the provider's prompt cache keeps working ([0003](0003-cache-safety-and-determinism.md)). It is
  not given when pithio is paused or the conversation is not saved.

## Consequences
- pithio reads the agents' own files, whose format may change. An unknown format gives a clear message or fewer entries, never an error
  in the agent.
- The answer can hold anything the conversation held, secrets included: the agent has seen it before, and pithio stores none of it.
- Codex runs the new hook only after the user has approved it, like the first one.
- Cursor's session files hold messages and calls but no tool results, so only those can be found there.
