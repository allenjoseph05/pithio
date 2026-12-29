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


def test_about_returns_the_paragraphs_on_a_topic(tmp_path):
    doc = "".join(f"Note {i}: the pump {i} was serviced on schedule.\n\n" for i in range(20)) + "The valve gasket was replaced with a new oil seal.\n"
    c = pithio.compress(doc, query="pump schedule", mode="text", keep=0.3, min_tokens=0, store_dir=str(tmp_path))
    handle = c.text.split("pithio_more(handle='")[1].split("'")[0]
    out = pithio.handle_tool_call("pithio_more", {"handle": handle, "about": "valve oil seal"}, store_dir=str(tmp_path))
    assert "gasket" in out and "best match" in out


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


def handle_in(text):
    return text.split("pithio_more(handle='")[1].split("'")[0]


def anthropic_tool_reply(*blocks, id="msg_t"):
    return {**ANTHROPIC_REPLY, "id": id, "content": list(blocks), "stop_reason": "tool_use"}


def more_call(seen, id="m1", **args):
    return {"type": "tool_use", "id": id, "name": "pithio_more",
            "input": {"handle": handle_in(seen[0]["messages"][2]["content"][0]["content"]), **args}}


def scripted(seen, replies, lib):
    def handler(request):
        seen.append(json.loads(request.content))
        r = replies[len(seen) - 1]
        return lib.Response(200, json=r(seen) if callable(r) else r)
    return handler


def anthropic_client(seen, replies, tmp_path, **options):
    client = anthropic.Anthropic(api_key="k", http_client=ahttp.Client(transport=ahttp.MockTransport(scripted(seen, replies, ahttp))))
    log = tmp_path / "calls.jsonl"
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(log), **options)
    return client, log


def test_anthropic_pithio_more_is_answered_by_the_wrapper_and_the_app_sees_only_the_final_reply(tmp_path):
    seen = []
    client, log = anthropic_client(seen, [lambda s: anthropic_tool_reply({"type": "text", "text": "checking"}, more_call(s, item=251)),
                                          ANTHROPIC_REPLY], tmp_path)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert out.id == "msg_1" and out.content[0].text == "done"
    assert len(seen) == 2 and seen[1]["messages"][:3] == seen[0]["messages"] and seen[1]["tools"] == seen[0]["tools"]
    assert [b["type"] for b in seen[1]["messages"][3]["content"]] == ["text", "tool_use"]
    result = seen[1]["messages"][4]["content"][0]
    assert result["tool_use_id"] == "m1" and '"issue 250"' in result["content"]
    assert "tool_choice" not in seen[1]
    assert out.usage.input_tokens == 20 and out.usage.output_tokens == 10 and out.usage.cache_read_input_tokens == 1800
    assert len(lines(log)) == 2


def test_anthropic_request_without_tools_still_gets_pithio_more_when_a_result_was_shortened(tmp_path):
    seen = []
    client, _ = anthropic_client(seen, [lambda s: anthropic_tool_reply(more_call(s, query="issue 7\"")), ANTHROPIC_REPLY], tmp_path)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, messages=anthropic_messages())
    assert out.content[0].text == "done"
    assert [t["name"] for t in seen[0]["tools"]] == ["pithio_more"]
    assert "issue 7" in seen[1]["messages"][4]["content"][0]["content"]


def test_a_reply_that_also_calls_the_apps_tools_goes_to_the_app_without_the_pithio_more_call(tmp_path):
    seen = []
    app_call = {"type": "tool_use", "id": "t2", "name": "list_issues", "input": {"state": "closed"}}
    client, _ = anthropic_client(seen, [lambda s: anthropic_tool_reply(more_call(s, item=3), app_call)], tmp_path)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert len(seen) == 1 and [b.name for b in out.content] == ["list_issues"] and out.stop_reason == "tool_use"


def test_the_model_is_asked_at_most_four_times_then_told_to_answer(tmp_path):
    seen = []
    client, log = anthropic_client(seen, [lambda s, n=n: anthropic_tool_reply(more_call(s, id=f"m{n}", item=n + 1)) for n in range(5)], tmp_path)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert len(seen) == 5 and all("tool_choice" not in r for r in seen[:4]) and seen[4]["tool_choice"] == {"type": "none"}
    assert out.content == [] and len(lines(log)) == 5


def test_no_answering_when_switched_off_for_streams_or_when_the_app_brings_its_own_pithio_more(tmp_path):
    seen = []
    client, _ = anthropic_client(seen, [lambda s: anthropic_tool_reply(more_call(s))], tmp_path, answer_recovery=False)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages())
    assert len(seen) == 1 and out.content[0].name == "pithio_more"
    seen = []
    client, _ = anthropic_client(seen, [lambda s: anthropic_tool_reply(more_call(s))], tmp_path)
    out = client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS + [pithio.recovery_tool()], messages=anthropic_messages())
    assert len(seen) == 1 and out.content[0].name == "pithio_more"
    seen = []
    client = anthropic.Anthropic(api_key="k", http_client=ahttp.Client(transport=ahttp.MockTransport(transport(seen, stream=True, lib=ahttp))))
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(tmp_path / "s.jsonl"))
    list(client.messages.create(model="claude-opus-5-5", max_tokens=100, stream=True, messages=anthropic_messages()))
    assert "tools" not in seen[0]


def test_async_anthropic_answers_pithio_more(tmp_path):
    seen = []
    replies = [lambda s: anthropic_tool_reply(more_call(s, item=2)), ANTHROPIC_REPLY]

    async def handler(request):
        return scripted(seen, replies, ahttp)(request)

    client = anthropic.AsyncAnthropic(api_key="k", http_client=ahttp.AsyncClient(transport=ahttp.MockTransport(handler)))
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(tmp_path / "calls.jsonl"))
    out = asyncio.run(client.messages.create(model="claude-opus-5-5", max_tokens=100, tools=TOOLS, messages=anthropic_messages()))
    assert out.id == "msg_1" and '"issue 1"' in seen[1]["messages"][4]["content"][0]["content"]


def test_openai_chat_completions_answers_pithio_more(tmp_path):
    seen = []

    def call(s):
        handle = handle_in(s[0]["messages"][2]["content"])
        msg = {"role": "assistant", "content": None, "tool_calls": [{"id": "c9", "type": "function", "function": {
            "name": "pithio_more", "arguments": json.dumps({"handle": handle, "item": 251})}}]}
        return {**OPENAI_REPLY, "id": "chatcmpl-0", "choices": [{"index": 0, "message": msg, "finish_reason": "tool_calls"}]}

    client = openai.OpenAI(api_key="k", http_client=httpx.Client(transport=httpx.MockTransport(scripted(seen, [call, OPENAI_REPLY], httpx))))
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(tmp_path / "calls.jsonl"))
    messages = [{"role": "user", "content": "which open issues mention payments?"},
                {"role": "assistant", "content": None, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "list_issues", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": records()}]
    out = client.chat.completions.create(model="gpt-test", messages=messages)
    assert out.choices[0].message.content == "done" and out.usage.prompt_tokens == 2000
    assert out.usage.prompt_tokens_details.cached_tokens == 1200
    assert seen[1]["messages"][3]["tool_calls"][0]["id"] == "c9"
    assert seen[1]["messages"][4]["role"] == "tool" and '"issue 250"' in seen[1]["messages"][4]["content"]


def test_openai_responses_answers_pithio_more_on_the_stored_response(tmp_path):
    seen = []
    done = {"id": "resp_2", "object": "response", "created_at": 1, "model": "gpt-test", "status": "completed",
            "output": [{"type": "message", "id": "m1", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "text": "done", "annotations": []}]}],
            "parallel_tool_calls": True, "tool_choice": "auto", "tools": [],
            "usage": {"input_tokens": 1000, "output_tokens": 9, "total_tokens": 1009,
                      "input_tokens_details": {"cached_tokens": 700}, "output_tokens_details": {"reasoning_tokens": 0}}}

    def call(s):
        handle = handle_in(s[0]["input"][2]["output"])
        return {**done, "id": "resp_1", "output": [{"type": "function_call", "id": "fc1", "call_id": "k1", "name": "pithio_more",
                                                     "arguments": json.dumps({"handle": handle, "item": 251}), "status": "completed"}]}

    client = openai.OpenAI(api_key="k", http_client=httpx.Client(transport=httpx.MockTransport(scripted(seen, [call, done], httpx))))
    pithio.wrap(client, store_dir=str(tmp_path), log_path=str(tmp_path / "calls.jsonl"))
    items = [{"role": "user", "content": "which open issues mention payments?"},
             {"type": "function_call", "call_id": "c1", "name": "list_issues", "arguments": "{}"},
             {"type": "function_call_output", "call_id": "c1", "output": records()}]
    out = client.responses.create(model="gpt-test", input=items)
    assert out.id == "resp_2" and out.usage.input_tokens == 2000
    assert out.usage.input_tokens_details.cached_tokens == 1400
    assert seen[1]["previous_response_id"] == "resp_1"
    assert seen[1]["input"][0]["call_id"] == "k1" and '"issue 250"' in seen[1]["input"][0]["output"]


def test_compress_messages_uses_the_users_request_not_only_the_tool_call(tmp_path):
    words = ["river", "morning", "survey", "heron", "willow", "gravel", "lantern", "harbour", "meadow", "copper", "orchard", "thunder", "quiet", "northern", "season", "ledger", "window", "valley", "signal", "garden"]
    paras = []
    for i in range(120):
        w = [words[(i * 7 + j * 3) % 20] for j in range(15 + i % 11)]
        a, b = words[(2 * i) % 20] + words[(2 * i // 20) % 20], words[(2 * i + 1) % 20] + words[((2 * i + 1) // 20) % 20]
        paras.append((a + " " + " ".join(w[:8]) + ".\n" + b + " " + " ".join(w[8:])).capitalize() + ".")
    paras.insert(60, "The engine valve was replaced because it leaked oil near the stern.")
    doc = "\n\n".join(paras)
    messages = [
        {"role": "user", "content": "Why was the engine valve replaced?"},
        {"role": "assistant", "content": [{"type": "text", "text": "I will read the ship's log."},
                                          {"type": "tool_use", "id": "t1", "name": "read_file", "input": {"path": "log.md"}}]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": doc}]},
    ]
    out, done = pithio.compress_messages(messages, keep=0.1, store_dir=str(tmp_path))
    sent = out[2]["content"][0]["content"]
    assert done and len(sent) < len(doc) / 3 and "valve was replaced" in sent
