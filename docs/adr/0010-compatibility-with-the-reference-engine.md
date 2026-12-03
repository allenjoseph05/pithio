# 10. Behaviours kept from the reference engine

Status: accepted

## Context
The engine was first written in Python and ported to Rust byte for byte, with differential tests on every input.

## Decision
The Rust engine keeps the reference behaviours where outputs depend on them: float formatting (shortest round-trip
digits), insertion-ordered maps with first position kept, Python's `isdigit` set and `\s` class, the csv module's
excel dialect (QUOTE_MINIMAL writer, `\r` and field-size errors), and its sentence and paragraph splitting. Deep
nesting ends in a clean error, never a stack overflow (stacks grow on demand; walks are iterative).
