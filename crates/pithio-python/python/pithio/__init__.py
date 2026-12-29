"""pithio: shorter context for AI applications, without losing the answer.

    import pithio

    r = pithio.compress(contract_text, "Which law governs the agreement?", mode="text", keep=0.5)
    r.text, r.ratio, r.tokens_in, r.tokens_out   # shortened text, achieved ratio, o200k token counts
    pithio.more(r.handle)                        # the removed parts come back (stored on this machine)

Agents on the official SDKs: `client = pithio.wrap(anthropic.Anthropic())` (or `openai.OpenAI()`) shortens tool
results in every request and records each call's bill; see `pithio.clients`.

Modes: "text" keeps the paragraphs of a document most relevant to the query, verbatim; "auto" detects the kind of
text (JSON, CSV, logs, test runs, web pages, prose) and uses its method, as pithio's agent hooks do. Everything runs
locally; originals are kept in ~/.pithio for 7 days by default unless store=False. Never longer than the input; on any failure
the input comes back unchanged.
"""
from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Any, Iterable, Optional, Sequence

from . import _native

__all__ = ["Compressed", "compress", "compress_many", "compress_documents", "compress_messages", "more", "grep", "item",
           "original", "wrap", "recovery_tool", "handle_tool_call", "compress_input"]


@dataclass(frozen=True)
class Compressed:
    text: str
    tokens_in: int
    tokens_out: int
    ratio: float
    method: str
    handle: Optional[str]

    @property
    def changed(self) -> bool:
        return self.tokens_out < self.tokens_in


def compress(text: str, query: Optional[str] = None, *, mode: str = "auto", keep: float = 0.5, min_tokens: int = 300,
             store: bool = True, store_dir: Optional[str] = None) -> Compressed:
    """Shorten one text. `query`: what it is needed for (the user's question, the tool call); `keep`: the share to
    keep where the method is question-aware (0.5 is about 2x, 0.25 about 4x); a long text is also held to about 6,000
    tokens."""
    return Compressed(**_native.compress(text, query, mode, keep, min_tokens, store, store_dir))


def compress_many(texts: Sequence[str], queries: Optional[Sequence[Optional[str]]] = None, *, mode: str = "auto",
                  keep: float = 0.5, min_tokens: int = 300, store: bool = True,
                  store_dir: Optional[str] = None) -> list[Compressed]:
    """`compress` for many texts, one query per text (or none)."""
    rows = _native.compress_many(list(texts), list(queries) if queries is not None else None, mode, keep, min_tokens,
                                 store, store_dir)
    return [Compressed(**r) for r in rows]


def compress_documents(documents: Sequence[Any], question: str, *, keep: float = 0.5, min_tokens: int = 300,
                       store: bool = True, store_dir: Optional[str] = None) -> Compressed:
    """Shorten a set of documents for one question (retrieved chunks, search results, files) under one budget: the
    passages that best match the question are kept under each document's source, text repeated across documents is
    shown once, and the whole set is kept so left-out passages can be fetched (`more`, `grep`, `about`). Each document
    is a string or a dict with "text" and an optional "source" (a file name, URL or id; default "document N")."""
    texts: list[str] = []
    sources: list[str] = []
    for i, d in enumerate(documents):
        if isinstance(d, str):
            texts.append(d)
            sources.append(f"document {i + 1}")
        else:
            texts.append(str(d["text"]))
            sources.append(str(d.get("source") or f"document {i + 1}"))
    return Compressed(**_native.compress_documents(texts, sources, question, keep, min_tokens, store, store_dir))


def more(handle: str, start_line: int = 1, max_lines: int = 200, store_dir: Optional[str] = None) -> Optional[str]:
    """Lines of a stored original, with a trailer saying what comes next; None if it expired or never existed."""
    return _native.more(handle, start_line, max_lines, store_dir)


def grep(handle: str, text: str, store_dir: Optional[str] = None) -> str:
    """The lines of a stored original that contain `text`."""
    return _native.grep(handle, text, store_dir)


def item(handle: str, k: int, field: Optional[Iterable[str]] = None, path: Optional[str] = None,
         store_dir: Optional[str] = None) -> str:
    """Item k (1 = the first) of a stored JSON list (the main one, or the list at `path` such as '$.items')."""
    return _native.item(handle, k, list(field) if field else None, path, store_dir)


def original(handle: str, store_dir: Optional[str] = None) -> Optional[str]:
    """The whole stored original."""
    return _native.original(handle, store_dir)



_CACHE: dict = {}


def _compress_cached(text: str, query: Optional[str], keep: float, min_tokens: int, store: bool,
                     store_dir: Optional[str]) -> Compressed:
    """`compress`, remembered for this process: an agent sends the same tool results again on every call."""
    key = (text, query, keep, min_tokens, store, store_dir)
    hit = _CACHE.get(key)
    if hit is None:
        hit = compress(text, query, keep=keep, min_tokens=min_tokens, store=store, store_dir=store_dir)
        if len(_CACHE) > 4096:
            _CACHE.clear()
        _CACHE[key] = hit
    return hit


def _text_of(content: Any) -> Optional[str]:
    if isinstance(content, str):
        return content
    if isinstance(content, list) and content and all(isinstance(b, dict) and b.get("type") == "text" for b in content):
        return "\n".join(b.get("text", "") for b in content)
    return None


def _texts(content: Any) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "\n".join(str(b.get("text", "")) for b in content
                         if isinstance(b, dict) and b.get("type") in ("text", "input_text", "output_text"))
    return ""


def _question(agent: Optional[str], call: Optional[str], user: Optional[str]) -> Optional[str]:
    parts = [(agent or "").strip()[:800], (call or "").strip()[:1000], (user or "").strip()[:1000]]
    return "\n".join(p for p in parts if p) or None


def _last_user_text(messages: Sequence[dict], before: int) -> Optional[str]:
    for m in reversed(messages[:before]):
        if m.get("role") == "user":
            t = _text_of(m.get("content"))
            if t and t.strip():
                return t
    return None


def compress_messages(messages: Sequence[dict], *, keep: float = 0.5, min_tokens: int = 300, store: bool = True,
                      store_dir: Optional[str] = None) -> tuple[list[dict], list[Compressed]]:
    """Shorten the tool results in a chat request (OpenAI `role: tool` messages and Anthropic `tool_result` blocks);
    everything else is returned untouched. The query for each result is what the model wrote in the turn that made
    the call, the call itself (its name and arguments) and the user's last request before it. Returns the new message
    list and what was done per result."""
    out = [dict(m) for m in messages]
    calls: dict[str, tuple[str, str]] = {}
    done: list[Compressed] = []
    for i, m in enumerate(out):
        role = m.get("role")
        if role == "assistant":
            said = _texts(m.get("content"))
            for c in m.get("tool_calls") or []:                 # OpenAI
                fn = c.get("function") or {}
                calls[c.get("id", "")] = (said, f"{fn.get('name', '')} {fn.get('arguments', '')}".strip())
            if isinstance(m.get("content"), list):              # Anthropic
                for b in m["content"]:
                    if isinstance(b, dict) and b.get("type") == "tool_use":
                        calls[b.get("id", "")] = (said, f"{b.get('name', '')} {json.dumps(b.get('input', {}), ensure_ascii=False)}")
        elif role == "tool":
            text = _text_of(m.get("content"))
            if text is None:
                continue
            q = _question(*calls.get(m.get("tool_call_id", ""), ("", "")), _last_user_text(out, i))
            r = _compress_cached(text, q, keep, min_tokens, store, store_dir)
            if r.changed:
                m["content"] = r.text
                done.append(r)
        elif role == "user" and isinstance(m.get("content"), list):
            blocks = []
            for b in m["content"]:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    text = _text_of(b.get("content"))
                    if text is not None:
                        q = _question(*calls.get(b.get("tool_use_id", ""), ("", "")), _last_user_text(out, i))
                        r = _compress_cached(text, q, keep, min_tokens, store, store_dir)
                        if r.changed:
                            b = {**b, "content": r.text}
                            done.append(r)
                blocks.append(b)
            m["content"] = blocks
    return out, done


from .clients import compress_input, handle_tool_call, recovery_tool, wrap  # noqa: E402
