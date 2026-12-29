"""pithio for the official Anthropic and OpenAI Python SDKs.

    import anthropic, pithio
    client = pithio.wrap(anthropic.Anthropic())         # or openai.OpenAI(), or their async clients

Every request to `messages.create` (Anthropic), `chat.completions.create` or `responses.create` (OpenAI) has its tool
results shortened with pithio's methods (the tool call that produced each is its query); the rest of the request is
untouched. The same input always gives the same bytes, so the provider's prompt cache keeps working. Requests that
carry tools, or have a shortened tool result, get the `pithio_more` tool, through which the model fetches anything
that was removed. When the model calls it, the wrapper answers it and asks the model again (at most 4 rounds), so the
app only sees the final reply; its usage is the sum over those calls. If the same reply also calls the app's own
tools, the `pithio_more` calls are removed from it and the app runs its tools as usual. Each call's usage and the
request's make-up (token counts, no text) are added to ~/.pithio/calls.jsonl for `pithio diagnose --source api` and
the dashboard. Any failure inside pithio leaves the request as it was.

Streamed requests (`stream=True`) are shortened and recorded, and get `pithio_more` only when they carry tools; the
app answers it there with `pithio.handle_tool_call(name, arguments)`. Not covered: the SDKs' `messages.stream()` /
`responses.stream()` helpers (requests pass through unshortened).
"""
from __future__ import annotations

import inspect
import json
import time
from typing import Any, Callable, Optional

from . import _native

_DESCRIPTION = ("Return text that pithio removed from a shortened tool result. Use the handle from a "
                "'[pithio: ... pithio_more(handle=...)]' note. Page through it by lines (start_line, max_lines), get "
                "the lines containing a text (query), get the left-out paragraphs of a shortened document that best match "
                "a few words (about; try it before paging a document), or take item number N of a JSON list (item, 1 = the first; path "
                "such as '$.items' for a nested list). For exact counts, sums, filters or lookups over a JSON, JSON "
                "Lines or table result, give sql instead: a SQL query (SELECT ..., FROM optional) or count <condition>, "
                "find <column> = <value>, grep <text>, computed over all its rows; an empty sql lists the columns.")
_SCHEMA = {"type": "object", "properties": {
    "handle": {"type": "string"}, "query": {"type": "string"}, "about": {"type": "string"}, "sql": {"type": "string"}, "item": {"type": "integer", "minimum": 1},
    "path": {"type": "string"}, "start_line": {"type": "integer", "minimum": 1},
    "max_lines": {"type": "integer", "minimum": 1}}, "required": ["handle"]}


def recovery_tool(format: str = "anthropic") -> dict:
    """The `pithio_more` tool definition: "anthropic", "openai" (Chat Completions) or "openai-responses"."""
    if format == "anthropic":
        return {"name": "pithio_more", "description": _DESCRIPTION, "input_schema": _SCHEMA}
    if format == "openai":
        return {"type": "function", "function": {"name": "pithio_more", "description": _DESCRIPTION, "parameters": _SCHEMA}}
    if format == "openai-responses":
        return {"type": "function", "name": "pithio_more", "description": _DESCRIPTION, "parameters": _SCHEMA}
    raise ValueError("format must be 'anthropic', 'openai' or 'openai-responses'")


def compress_input(items: Any, *, keep: float = 0.5, min_tokens: int = 300, store: bool = True,
                   store_dir: Optional[str] = None) -> Any:
    """Shorten the function call outputs in an OpenAI Responses `input` list; everything else is returned untouched."""
    from . import _compress_cached, _question, _texts
    if not isinstance(items, list):
        return items
    calls: dict = {}
    out = []
    said, user = "", ""
    for x in items:
        if isinstance(x, dict) and x.get("role") == "user" and _texts(x.get("content")).strip():
            user, said = _texts(x.get("content")), ""
        if isinstance(x, dict) and x.get("role") == "assistant":
            said = _texts(x.get("content"))
        if isinstance(x, dict) and x.get("type") == "function_call":
            calls[x.get("call_id", "")] = _question(said, f"{x.get('name', '')} {x.get('arguments', '')}".strip(), user)
        if isinstance(x, dict) and x.get("type") == "function_call_output" and isinstance(x.get("output"), str):
            r = _compress_cached(x["output"], calls.get(x.get("call_id", "")), keep, min_tokens, store, store_dir)
            if r.changed:
                x = {**x, "output": r.text}
        out.append(x)
    return out


def handle_tool_call(name: str, arguments: Any, store_dir: Optional[str] = None) -> Optional[str]:
    """The result of a `pithio_more` call (arguments as a dict or a JSON string); None for any other tool."""
    if name != "pithio_more":
        return None
    try:
        args = json.loads(arguments) if isinstance(arguments, str) else dict(arguments or {})
        handle = str(args.get("handle", ""))
        if "sql" in args:
            return _native.query(handle, str(args.get("sql") or ""), store_dir)
        if args.get("about"):
            return _native.about(handle, str(args["about"]), store_dir)
        if args.get("query"):
            return _native.grep(handle, str(args["query"]), store_dir)
        if args.get("item"):
            return _native.item(handle, int(args["item"]), None, args.get("path"), store_dir)
        out = _native.more(handle, int(args.get("start_line", 1)), int(args.get("max_lines", 200)), store_dir)
        return out if out is not None else f"pithio: nothing stored under handle {handle!r} (expired or never stored; originals are kept 7 days by default)."
    except Exception as e:                                   # the model gets the reason, the app keeps running
        return f"pithio: {e}"


def _jsonable(o: Any) -> Any:
    if hasattr(o, "model_dump"):
        return o.model_dump()
    return str(o)


def _tool_name(t: Any) -> str:
    if isinstance(t, dict):
        return t.get("name") or (t.get("function") or {}).get("name") or ""
    return getattr(t, "name", "") or ""


class _Recorded:
    """A streamed reply, passed through event by event; its usage is recorded when the stream ends."""

    def __init__(self, inner: Any, kind: str, done: Callable[[dict], None]):
        self._inner, self._kind, self._done = inner, kind, done
        self._reply: dict = {"id": "", "model": "", "usage": {}}
        self._fired = False
        self._it = None

    def _see(self, ev: Any) -> None:
        try:
            if self._kind == "anthropic":
                t = getattr(ev, "type", None)
                if t == "message_start":
                    m = ev.message
                    self._reply.update(id=m.id, model=m.model)
                    self._reply["usage"].update(m.usage.model_dump())
                elif t == "message_delta" and getattr(ev, "usage", None) is not None:
                    self._reply["usage"].update({k: v for k, v in ev.usage.model_dump().items() if v is not None})
            elif self._kind == "openai-responses":
                if getattr(ev, "type", None) in ("response.created", "response.completed"):
                    r = ev.response
                    self._reply.update(id=r.id, model=r.model)
                    if getattr(r, "usage", None) is not None:
                        self._reply["usage"] = r.usage.model_dump()
            else:
                if getattr(ev, "id", None):
                    self._reply.update(id=ev.id, model=getattr(ev, "model", "") or "")
                if getattr(ev, "usage", None) is not None:
                    self._reply["usage"] = ev.usage.model_dump()
        except Exception:
            pass

    def _finish(self) -> None:
        if not self._fired:
            self._fired = True
            self._done(self._reply)

    def __iter__(self):
        try:
            for ev in self._inner:
                self._see(ev)
                yield ev
        finally:
            self._finish()

    def __next__(self):
        if self._it is None:
            self._it = iter(self)
        return next(self._it)

    async def _aiter(self):
        try:
            async for ev in self._inner:
                self._see(ev)
                yield ev
        finally:
            self._finish()

    def __aiter__(self):
        return self._aiter()

    async def __anext__(self):
        if self._it is None:
            self._it = self._aiter()
        return await self._it.__anext__()

    def __enter__(self):
        self._inner.__enter__()
        return self

    def __exit__(self, *a):
        self._finish()
        return self._inner.__exit__(*a)

    async def __aenter__(self):
        await self._inner.__aenter__()
        return self

    async def __aexit__(self, *a):
        self._finish()
        return await self._inner.__aexit__(*a)

    def __getattr__(self, name: str) -> Any:
        return getattr(self._inner, name)


_ROUNDS = 4


def _dump(o: Any) -> Any:
    return o.model_dump(exclude_none=True) if hasattr(o, "model_dump") else o


def _calls(kind: str, out: Any) -> list:
    if kind == "anthropic":
        if getattr(out, "stop_reason", None) != "tool_use":
            return []
        return [(b.id, b.name, b.input) for b in out.content if getattr(b, "type", None) == "tool_use"]
    if kind == "openai":
        choices = getattr(out, "choices", None) or []
        if len(choices) != 1:
            return []
        return [(c.id, c.function.name, c.function.arguments) for c in (choices[0].message.tool_calls or [])
                if getattr(c, "function", None) is not None]
    return [(o.call_id, o.name, o.arguments) for o in (getattr(out, "output", None) or [])
            if getattr(o, "type", None) == "function_call"]


def _strip(kind: str, out: Any) -> None:
    if kind == "anthropic":
        out.content = [b for b in out.content if not (getattr(b, "type", None) == "tool_use" and b.name == "pithio_more")]
    elif kind == "openai":
        m = out.choices[0].message
        m.tool_calls = [c for c in (m.tool_calls or []) if c.function.name != "pithio_more"] or None
    else:
        out.output = [o for o in out.output if not (getattr(o, "type", None) == "function_call" and o.name == "pithio_more")]


def _follow_up(kind: str, kw: dict, out: Any, answers: list, last: bool) -> dict:
    kw = dict(kw)
    if kind == "anthropic":
        kw["messages"] = list(kw["messages"]) + [
            {"role": "assistant", "content": [_dump(b) for b in out.content]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": i, "content": a} for i, a in answers]}]
    elif kind == "openai":
        m = out.choices[0].message
        kw["messages"] = list(kw["messages"]) + [
            {"role": "assistant", "content": m.content, "tool_calls": [_dump(c) for c in m.tool_calls]}] + [
            {"role": "tool", "tool_call_id": i, "content": a} for i, a in answers]
    else:
        outputs = [{"type": "function_call_output", "call_id": i, "output": a} for i, a in answers]
        if kw.get("conversation"):
            kw["input"] = outputs
        elif kw.get("store", True) is not False:
            kw.update(previous_response_id=out.id, input=outputs)
        else:
            prior = kw.get("input")
            prior = [{"role": "user", "content": prior}] if isinstance(prior, str) else list(prior or [])
            kw["input"] = prior + [_dump(o) for o in out.output] + outputs
    if last:
        kw["tool_choice"] = {"type": "none"} if kind == "anthropic" else "none"
    return kw


def _add_counts(total: Any, more: Any) -> None:
    def get(x: Any, k: str) -> Any:
        return x.get(k) if isinstance(x, dict) else getattr(x, k, None)

    for k, v in (_dump(more) or {}).items():
        have = get(total, k)
        if isinstance(v, dict) and have is not None:
            _add_counts(have, get(more, k))
            continue
        if isinstance(v, dict):
            v = get(more, k)
        elif isinstance(v, int) and not isinstance(v, bool):
            v = (have or 0) + v
        else:
            continue
        if isinstance(total, dict):
            total[k] = v
        else:
            setattr(total, k, v)


def _add_usage(out: Any, earlier: list) -> None:
    usage = getattr(out, "usage", None)
    if usage is None:
        return
    for e in earlier:
        _add_counts(usage, getattr(e, "usage", None))


def _resources(client: Any) -> list:
    mod = type(client).__module__
    if mod.startswith("anthropic") and hasattr(client, "messages"):
        return [("anthropic", client.messages)]
    if mod.startswith("openai") and hasattr(client, "chat"):
        out = [("openai", client.chat.completions)]
        if hasattr(client, "responses"):
            out.append(("openai-responses", client.responses))
        return out
    raise TypeError("pithio.wrap takes a client of the anthropic or openai package")


def wrap(client: Any, *, shorten: bool = True, record: bool = True, add_recovery_tool: bool = True,
         answer_recovery: bool = True, keep: float = 0.5, min_tokens: int = 300, store: bool = True,
         store_dir: Optional[str] = None, log_path: Optional[str] = None) -> Any:
    """Add pithio to an Anthropic or OpenAI client (sync or async); returns the same client."""
    for kind, res in _resources(client):
        _wrap_one(kind, res, shorten, record, add_recovery_tool, answer_recovery, keep, min_tokens, store, store_dir,
                  log_path)
    return client


def _wrap_one(kind: str, res: Any, shorten: bool, record: bool, add_recovery_tool: bool, answer_recovery: bool,
              keep: float, min_tokens: int, store: bool, store_dir: Optional[str], log_path: Optional[str]) -> None:
    from . import compress_messages

    orig = res.create
    if getattr(orig, "_pithio", False):
        return

    def prepare(kwargs: dict) -> tuple:
        kw = dict(kwargs)
        try:
            shortened = False
            if shorten and isinstance(kw.get("messages"), list):
                kw["messages"], done = compress_messages(kw["messages"], keep=keep, min_tokens=min_tokens, store=store,
                                                         store_dir=store_dir)
                shortened = bool(done)
            if shorten and kind == "openai-responses" and isinstance(kw.get("input"), list):
                before = kw["input"]
                kw["input"] = compress_input(before, keep=keep, min_tokens=min_tokens, store=store, store_dir=store_dir)
                shortened = shortened or any(a is not b for a, b in zip(kw["input"], before))
            tools = kw.get("tools") if isinstance(kw.get("tools"), list) else []
            answering = answer_recovery and shortened and not kw.get("stream")
            ours = add_recovery_tool and store and (bool(tools) or answering) \
                and not any(_tool_name(t) == "pithio_more" for t in tools)
            if ours:
                kw["tools"] = list(tools) + [recovery_tool(kind)]
        except Exception:                                    # never break a request
            return dict(kwargs), False
        return kw, ours and answer_recovery and not kw.get("stream")

    def step(kw: dict, out: Any, last: bool) -> Optional[dict]:
        try:
            calls = _calls(kind, out)
            mine = [c for c in calls if c[1] == "pithio_more"]
            if not mine:
                return None
            if len(mine) < len(calls):
                _strip(kind, out)
                return None
            answers = [(i, handle_tool_call(name, args, store_dir)) for i, name, args in mine]
            return _follow_up(kind, kw, out, answers, last)
        except Exception:
            return None

    def settle(out: Any, earlier: list) -> Any:
        try:
            if any(c[1] == "pithio_more" for c in _calls(kind, out)):
                _strip(kind, out)
            _add_usage(out, earlier)
        except Exception:
            pass
        return out

    def answer(args: tuple, kw: dict, out: Any) -> Any:
        earlier: list = []
        for n in range(_ROUNDS):
            nxt = step(kw, out, n == _ROUNDS - 1)
            if nxt is None:
                break
            earlier.append(out)
            kw, started = nxt, time.monotonic()
            out = finish(kw, orig(*args, **kw), started)
        return settle(out, earlier)

    async def answer_async(args: tuple, kw: dict, out: Any) -> Any:
        earlier: list = []
        for n in range(_ROUNDS):
            nxt = step(kw, out, n == _ROUNDS - 1)
            if nxt is None:
                break
            earlier.append(out)
            kw, started = nxt, time.monotonic()
            out = finish(kw, await orig(*args, **kw), started)
        return settle(out, earlier)

    def log(kw: dict, reply: dict, started: float, stream: bool) -> None:
        if not record:
            return
        try:
            _native.record_call(json.dumps(kw, default=_jsonable), json.dumps(reply, default=_jsonable),
                                "pithio-python", int((time.monotonic() - started) * 1000), stream, log_path)
        except Exception:
            pass

    def finish(kw: dict, out: Any, started: float) -> Any:
        if kw.get("stream"):
            return _Recorded(out, kind, lambda reply: log(kw, reply, started, True))
        try:
            log(kw, out.model_dump(), started, False)
        except Exception:
            pass
        return out

    def create(*args: Any, **kwargs: Any) -> Any:
        kw, answering = prepare(kwargs)
        started = time.monotonic()
        out = orig(*args, **kw)
        if inspect.isawaitable(out):                         # async clients (their create returns an awaitable)
            async def later() -> Any:
                first = finish(kw, await out, started)
                return await answer_async(args, kw, first) if answering else first
            return later()
        first = finish(kw, out, started)
        return answer(args, kw, first) if answering else first

    create._pithio = True                                    # type: ignore[attr-defined]
    create.__doc__ = orig.__doc__
    res.create = create
