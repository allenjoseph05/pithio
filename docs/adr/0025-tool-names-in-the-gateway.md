# 25. Tool names in the gateway

Status: accepted

## Context
The gateway shows each tool as `server__tool`, and agents accept at most 64 characters. Longer names were cut at 64, so
two long names that start the same became one, and a call for the second ran the first.

## Decision
- A name of up to 64 characters stays as it is.
- A longer name keeps its start and ends in `_` and eight hex digits made from the server and tool names. The same tool
  gets the same name in every session.
- When two servers give the same name in another way (`a__b` with `c`, and `a` with `b__c`), the later one gets the mark
  too.

## Consequences
A tool with a long name has a new name, so a permission rule in the agent that names the cut form needs an update.
