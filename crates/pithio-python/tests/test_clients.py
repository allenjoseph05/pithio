"""pithio.wrap against the real anthropic and openai SDKs, with a fake HTTP transport (no network)."""
import asyncio
import json

import httpx
import pytest

import pithio

anthropic = pytest.importorskip("anthropic")
openai = pytest.importorskip("openai")
try:                                     # newer anthropic SDKs use httpx2 (same API), older ones httpx
    import httpx2 as ahttp
except ImportError:
    ahttp = httpx


def records(n=300) -> str:
    return json.dumps([{"id": i, "state": "open", "title": f"issue {i}", "url": f"https://x.test/i/{i}"} for i in range(n)])


ANTHROPIC_REPLY = {"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
                   "content": [{"type": "text", "text": "done"}], "stop_reason": "end_turn", "stop_sequence": None,
                   "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 900,
                             "cache_creation_input_tokens": 100}}
OPENAI_REPLY = {"id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "gpt-test",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "done"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1000, "completion_tokens": 7, "total_tokens": 1007,
                          "prompt_tokens_details": {"cached_tokens": 600}}}
STREAM = ("event: message_start\ndata: " + json.dumps({"type": "message_start", "message": {**ANTHROPIC_REPLY, "content": [],
          "usage": {"input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 900, "cache_creation_input_tokens": 100}}})
          + "\n\nevent: content_block_start\ndata: " + json.dumps({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
          + "\n\nevent: content_block_delta\ndata: " + json.dumps({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "done"}})
          + "\n\nevent: content_block_stop\ndata: " + json.dumps({"type": "content_block_stop", "index": 0})
          + "\n\nevent: message_delta\ndata: " + json.dumps({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 42}})
          + "\n\nevent: message_stop\ndata: " + json.dumps({"type": "message_stop"}) + "\n\n")


def transport(seen, reply=None, stream=False, lib=httpx):
    def handler(request):
        seen.append(json.loads(request.content))
        if stream:
            return lib.Response(200, headers={"content-type": "text/event-stream"}, content=STREAM.encode())
        return lib.Response(200, json=reply)
    return handler


def anthropic_messages():
    return [{"role": "user", "content": "list the open issues and tell me which mention payments"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "list_issues", "input": {"state": "open"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": records()}]}]


TOOLS = [{"name": "list_issues", "description": "List issues", "input_schema": {"type": "object", "properties": {}}}]


def lines(path):
    return [json.loads(l) for l in path.read_text().splitlines()]


def test_anthropic_requests_are_shortened_the_reply_untouched_and_the_bill_recorded(tmp_path):
    seen = []
    client = anthropic.Anthropic(api_key="k", http_client=ahttp.Client(transport=ahttp.MockTransport(transport(seen, ANTHROPIC_REPLY, lib=ahttp))))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log))
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert out.id == "msg_1" and out.content[0].text == "done"
    sent = seen[0]["messages"][2]["content"][0]["content"]
    assert len(sent) < len(records()) / 2 and "pithio_more(handle=" in sent
    assert [t["name"] for t in seen[0]["tools"]] == ["list_issues", "pithio_more"]
    rec = lines(log)[0]
    assert rec["usage"] == {"input": 10.0, "w5": 100.0, "w1": 0.0, "read": 900.0, "output": 5.0}
    assert rec["client"] == "pithio-python" and "payments" not in json.dumps(rec)
    client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert seen[0] == seen[1]
    handle = sent.split("pithio_more(handle='")[1].split("'")[0]
    assert '"issue 250"' in pithio.handle_tool_call("pithio_more", {"handle": handle, "item": 251}, store_dir=str(tmp_path))
    assert "issue 7" in pithio.handle_tool_call("pithio_more", json.dumps({"handle": handle, "query": "issue 7\""}), store_dir=str(tmp_path))
    sql = pithio.handle_tool_call("pithio_more", {"handle": handle, "sql": "SELECT COUNT(*) WHERE id >= 250"}, store_dir=str(tmp_path))
    assert "over: all 300 rows" in sql and sql.rstrip().endswith("50")
    assert "$[299]	issue 299" in pithio.handle_tool_call("pithio_more", {"handle": handle, "sql": "SELECT title WHERE id = 299"}, store_dir=str(tmp_path))
    assert "columns:" in pithio.handle_tool_call("pithio_more", {"handle": handle, "sql": ""}, store_dir=str(tmp_path))
    assert "no column" in pithio.handle_tool_call("pithio_more", {"handle": handle, "sql": "SELECT nope"}, store_dir=str(tmp_path))
    assert pithio.handle_tool_call("list_issues", {}) is None


def test_anthropic_streams_pass_through_and_are_recorded_at_the_end(tmp_path):
    seen = []
    client = anthropic.Anthropic(api_key="k", http_client=ahttp.Client(transport=ahttp.MockTransport(transport(seen, stream=True, lib=ahttp))))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log))
    stream = client.messages.create(model="claude-opus-5-5", max_tokens=100, stream=True, tools=TOOLS, messages=anthropic_messages())
    kinds = [ev.type for ev in stream]
    assert kinds[0] == "message_start" and kinds[-1] == "message_stop"
    rec = lines(log)[0]
    assert rec["stream"] is True and rec["usage"]["output"] == 42.0 and rec["id"] == "msg_1"


def test_openai_chat_completions(tmp_path):
    seen = []
    client = openai.OpenAI(api_key="k", http_client=httpx.Client(transport=httpx.MockTransport(transport(seen, OPENAI_REPLY))))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log))
    tools = [{"type": "function", "function": {"name": "list_issues", "parameters": {"type": "object", "properties": {}}}}]
    messages = [{"role": "user", "content": "which open issues mention payments?"},
                {"role": "assistant", "content": None, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "list_issues", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": records()}]
    out = client.chat.completions.create(model="gpt-test", messages=messages, tools=tools)
    assert out.choices[0].message.content == "done"
    assert len(seen[0]["messages"][2]["content"]) < len(records()) / 2
    assert seen[0]["tools"][-1]["function"]["name"] == "pithio_more"
    rec = lines(log)[0]
    assert rec["usage"] == {"input": 400.0, "w5": 0.0, "w1": 0.0, "read": 600.0, "output": 7.0}
    assert [p[0] for p in rec["parts"]] == ["fixed", "user", "own", "tool:other tools"]


def test_async_anthropic(tmp_path):
    seen = []

    async def handler(request):
        return transport(seen, ANTHROPIC_REPLY, lib=ahttp)(request)

    client = anthropic.AsyncAnthropic(api_key="k", http_client=ahttp.AsyncClient(transport=ahttp.MockTransport(handler)))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log))
    out = asyncio.run(client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages()))
    assert out.id == "msg_1" and len(lines(log)) == 1


def test_wrap_is_safe_to_repeat_and_rejects_other_objects(tmp_path):
    client = anthropic.Anthropic(api_key="k")
    assert pithio.wrap(pithio.wrap(client)) is client
    with pytest.raises(TypeError):
        pithio.wrap(object())


def test_openai_responses_api(tmp_path):
    seen = []
    reply = {"id": "resp_1", "object": "response", "created_at": 1, "model": "gpt-test", "status": "completed",
             "output": [{"type": "message", "id": "m1", "role": "assistant", "status": "completed",
                         "content": [{"type": "output_text", "text": "done", "annotations": []}]}],
             "parallel_tool_calls": True, "tool_choice": "auto", "tools": [],
             "usage": {"input_tokens": 1000, "output_tokens": 9, "total_tokens": 1009,
                       "input_tokens_details": {"cached_tokens": 700}, "output_tokens_details": {"reasoning_tokens": 0}}}
    client = openai.OpenAI(api_key="k", http_client=httpx.Client(transport=httpx.MockTransport(transport(seen, reply))))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log))
    tools = [{"type": "function", "name": "list_issues", "parameters": {"type": "object", "properties": {}}}]
    items = [{"role": "user", "content": "which open issues mention payments?"},
             {"type": "function_call", "call_id": "c1", "name": "list_issues", "arguments": "{}"},
             {"type": "function_call_output", "call_id": "c1", "output": records()}]
    out = client.responses.create(model="gpt-test", input=items, tools=tools)
    assert out.id == "resp_1"
    assert len(seen[0]["input"][2]["output"]) < len(records()) / 2
    assert seen[0]["tools"][-1] == pithio.recovery_tool("openai-responses")
    rec = lines(log)[0]
    assert rec["usage"] == {"input": 300.0, "w5": 0.0, "w1": 0.0, "read": 700.0, "output": 9.0}
    assert [p[0] for p in rec["parts"]] == ["fixed", "user", "own", "tool:other tools"]
