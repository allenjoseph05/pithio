"""pithio for the official Anthropic and OpenAI Python SDKs.

    import anthropic, pithio
    client = pithio.wrap(anthropic.Anthropic())         # or openai.OpenAI(), or their async clients

    out = pithio.handle_tool_call(block.name, block.input)
    if out is not None: ...                              # send `out` back as that tool call's result

Every request to `messages.create` (Anthropic), `chat.completions.create` or `responses.create` (OpenAI) has its tool
results shortened
with pithio's methods (the tool call that produced each is its query); the rest of the request is untouched. The same
input always gives the same bytes, so the provider's prompt cache keeps working. Requests that carry tools get the
`pithio_more` tool, through which the model fetches anything that was removed (`handle_tool_call` answers it). Each
call's usage and the request's make-up (token counts, no text) are added to ~/.pithio/calls.jsonl for
`pithio diagnose --source api` and the dashboard. Replies, streamed or not, come back unchanged. Any failure inside
pithio leaves the request as it was.

Not covered: the SDKs' `messages.stream()` / `responses.stream()` helpers (requests pass through unshortened).
"""
from __future__ import annotations

import inspect
import json
import time
from typing import Any, Callable, Optional

from . import _native

_DESCRIPTION = ("Return text that pithio removed from a shortened tool result. Use the handle from a "
                "'[pithio: ... pithio_more(handle=...)]' note. Page through it by lines (start_line, max_lines), get "
                "the lines containing a text (query), or take item number N of a JSON list (item, 1 = the first; path "
                "such as '$.items' for a nested list). For exact counts, sums, filters or lookups over a JSON, JSON "
                "Lines or table result, give sql instead: a SQL query (SELECT ..., FROM optional) or count <condition>, "
                "find <column> = <value>, grep <text>, computed over all its rows; an empty sql lists the columns.")
_SCHEMA = {"type": "object", "properties": {
    "handle": {"type": "string"}, "query": {"type": "string"}, "sql": {"type": "string"}, "item": {"type": "integer", "minimum": 1},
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
    from . import _compress_cached
    if not isinstance(items, list):
        return items
    calls: dict = {}
    out = []
    for x in items:
        if isinstance(x, dict) and x.get("type") == "function_call":
            calls[x.get("call_id", "")] = f"{x.get('name', '')} {x.get('arguments', '')}".strip()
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
        if args.get("query"):
            return _native.grep(handle, str(args["query"]), store_dir)
        if args.get("item"):
            return _native.item(handle, int(args["item"]), None, args.get("path"), store_dir)
        out = _native.more(handle, int(args.get("start_line", 1)), int(args.get("max_lines", 200)), store_dir)
        return out if out is not None else f"pithio: nothing stored under handle {handle!r} (originals are kept for one day)."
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
         keep: float = 0.5, min_tokens: int = 300, store: bool = True, store_dir: Optional[str] = None,
         log_path: Optional[str] = None) -> Any:
    """Add pithio to an Anthropic or OpenAI client (sync or async); returns the same client."""
    for kind, res in _resources(client):
        _wrap_one(kind, res, shorten, record, add_recovery_tool, keep, min_tokens, store, store_dir, log_path)
    return client


def _wrap_one(kind: str, res: Any, shorten: bool, record: bool, add_recovery_tool: bool, keep: float, min_tokens: int,
              store: bool, store_dir: Optional[str], log_path: Optional[str]) -> None:
    from . import compress_messages

    orig = res.create
    if getattr(orig, "_pithio", False):
        return

    def prepare(kwargs: dict) -> dict:
        kw = dict(kwargs)
        try:
            if shorten and isinstance(kw.get("messages"), list):
                kw["messages"], _ = compress_messages(kw["messages"], keep=keep, min_tokens=min_tokens, store=store,
                                                      store_dir=store_dir)
            if shorten and kind == "openai-responses" and isinstance(kw.get("input"), list):
                kw["input"] = compress_input(kw["input"], keep=keep, min_tokens=min_tokens, store=store,
                                             store_dir=store_dir)
            if add_recovery_tool and store and isinstance(kw.get("tools"), list) and kw["tools"] \
                    and not any(_tool_name(t) == "pithio_more" for t in kw["tools"]):
                kw["tools"] = list(kw["tools"]) + [recovery_tool(kind)]
        except Exception:                                    # never break a request
            return dict(kwargs)
        return kw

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
        kw = prepare(kwargs)
        started = time.monotonic()
        out = orig(*args, **kw)
        if inspect.isawaitable(out):                         # async clients (their create returns an awaitable)
            async def later() -> Any:
                return finish(kw, await out, started)
            return later()
        return finish(kw, out, started)

    create._pithio = True                                    # type: ignore[attr-defined]
    create.__doc__ = orig.__doc__
    res.create = create
