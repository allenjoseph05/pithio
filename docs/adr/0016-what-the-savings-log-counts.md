# 16. What the savings log counts

Status: accepted

## Context
`pithio stats`, `pithio gain` and the dashboard add up the savings log, so one large output that no agent read can
change the total more than a week of work. Test events piped into `pithio hook` by hand were counted like real
sessions, and some of the engine's own tests opened the developer's real store.

## Decision
- A Claude Code event is recorded only when it carries a session id, a transcript path or a tool use id. An event with
  none of them was not sent by a session. It is still shortened, and its original can still be fetched.
- Any one of the three is enough: losing real use from the log would be worse than counting a test.
- The other agents' events are recorded as before. We have not seen enough of their real events to know which ids are
  always there.
- Commands run through cargo in this repository use `target/dev-home` as pithio's home, so the tests never touch the
  developer's own store or log.

## Consequences
Rows already in a log stay. A test event that carries a made-up session id is counted, so tests set `PITHIO_HOME`.
