"""Tests of the Python package and its integrations (run against an installed wheel: `pytest crates/pithio-python`)."""
import asyncio
import json

import pytest

import pithio


def contract() -> str:
    paras = [f"Section {i}. The supplier shall deliver goods number {i} on schedule and invoice monthly according to "
             f"the price list in Exhibit {i}, with standard payment terms of thirty days." for i in range(40)]
    paras.insert(23, "Section 23a. Governing law. This agreement is governed by the laws of the State of Delaware, "
                     "and any dispute shall be resolved in the courts of Wilmington.")
    return "\n\n".join(paras)


def records(n=200) -> str:
    return json.dumps([{"id": i, "state": "open", "title": f"issue {i}", "url": f"https://x.test/i/{i}"} for i in range(n)])


def test_text_mode_keeps_the_answer_and_the_original_comes_back(tmp_path):
    r = pithio.compress(contract(), "Which law governs the agreement?", mode="text", keep=0.25, store_dir=str(tmp_path))
    assert "State of Delaware" in r.text and r.ratio > 2.5 and r.changed and r.handle
    assert pithio.original(r.handle, store_dir=str(tmp_path)) == contract()
    assert "Delaware" in pithio.grep(r.handle, "Delaware", store_dir=str(tmp_path))
    assert pithio.more(r.handle, 1, 3, store_dir=str(tmp_path)).startswith("Section 0.")


def test_auto_mode_and_json_items(tmp_path):
    r = pithio.compress(records(), store_dir=str(tmp_path))
    assert r.ratio > 1.5 and r.method.startswith("shaped") and r.handle and "level 1, lossless" in r.text
    assert '"issue 150"' in pithio.item(r.handle, 151, store_dir=str(tmp_path))


def test_bad_arguments_and_passthrough():
    with pytest.raises(ValueError):
        pithio.compress("x", mode="fast")
    with pytest.raises(ValueError):
        pithio.compress("x", keep=0)
    with pytest.raises(ValueError):
        pithio.compress_many(["a", "b"], ["q"])
    r = pithio.compress("short text")
    assert (r.text, r.ratio, r.changed) == ("short text", 1.0, False)
    r = pithio.compress(contract(), "governing law", mode="text", store=False)
    assert r.handle is None and "no copy kept" in r.text


def test_compress_messages_openai_and_anthropic(tmp_path):
    openai = [{"role": "user", "content": "list the open issues"},
              {"role": "assistant", "content": None, "tool_calls": [{"id": "c1", "type": "function",
                                                                       "function": {"name": "list_issues", "arguments": "{}"}}]},
              {"role": "tool", "tool_call_id": "c1", "content": records()}]
    new, done = pithio.compress_messages(openai, store_dir=str(tmp_path))
    assert len(done) == 1 and len(new[2]["content"]) < len(records()) and new[0] == openai[0]
    assert openai[2]["content"] == records()                    # the caller's list is not changed in place
    anthropic = [{"role": "user", "content": "what law applies?"},
                 {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "read_contract", "input": {}}]},
                 {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": records()}]}]
    new, done = pithio.compress_messages(anthropic, store_dir=str(tmp_path))
    assert len(done) == 1 and new[2]["content"][0]["type"] == "tool_result"
    assert len(new[2]["content"][0]["content"]) < len(records())


def test_langchain_compressor(tmp_path):
    from langchain_core.documents import Document
    from pithio.integrations.langchain import PithioCompressor
    docs = [Document(page_content=contract(), metadata={"source": "c.pdf"}), Document(page_content="tiny")]
    out = PithioCompressor(keep=0.25, store_dir=str(tmp_path)).compress_documents(docs, "Which law governs?")
    assert "Delaware" in out[0].page_content and out[0].metadata["source"] == "c.pdf"
    assert out[0].metadata["pithio"]["ratio"] > 2 and out[1].page_content == "tiny"


def test_llamaindex_postprocessor(tmp_path):
    from llama_index.core.schema import NodeWithScore, QueryBundle, TextNode
    from pithio.integrations.llamaindex import PithioNodePostprocessor
    nodes = [NodeWithScore(node=TextNode(text=contract()), score=0.9), NodeWithScore(node=TextNode(text="tiny"), score=0.1)]
    out = PithioNodePostprocessor(keep=0.25, store_dir=str(tmp_path)).postprocess_nodes(
        nodes, query_bundle=QueryBundle("Which law governs?"))
    assert "Delaware" in out[0].node.get_content() and out[0].node.metadata["pithio_ratio"] > 2
    assert out[0].score == 0.9 and out[1].node.get_content() == "tiny"
    assert nodes[0].node.get_content() == contract()           # inputs are not changed in place


def test_litellm_guardrail(tmp_path):
    from pithio.integrations.litellm import PithioGuardrail
    g = PithioGuardrail(store_dir=str(tmp_path), guardrail_name="pithio")
    data = {"model": "x", "messages": [{"role": "user", "content": "list issues"},
                                       {"role": "assistant", "tool_calls": [{"id": "c1", "function": {"name": "list", "arguments": "{}"}}]},
                                       {"role": "tool", "tool_call_id": "c1", "content": records()}]}
    out = asyncio.run(g.async_pre_call_hook(None, None, data, "acompletion"))
    assert len(out["messages"][2]["content"]) < len(records()) and out["metadata"]["pithio"]["shortened"] == 1
    untouched = {"model": "x", "prompt": "hello"}
    assert asyncio.run(g.async_pre_call_hook(None, None, untouched, "atext_completion")) == untouched


def test_compress_documents_keeps_what_matches_under_each_source(tmp_path):
    def filler(topic, n):
        return " ".join(f"The {topic} team met on day {i} to plan the {topic} budget and the {topic} schedule." for i in range(n))

    docs = [
        {"text": filler("garden", 6) + " Refunds are approved by the billing lead within two working days.", "source": "faq/billing.md"},
        {"text": filler("catering", 14), "source": "wiki/catering"},
        filler("parking", 14),
    ]
    r = pithio.compress_documents(docs, "Who approves a refund?", keep=0.3, min_tokens=100, store_dir=str(tmp_path))
    assert r.method == "documents-selected" and r.tokens_out < r.tokens_in
    assert "[source: faq/billing.md]" in r.text and "approved by the billing lead" in r.text
    assert "with nothing kept" in r.text and "document 3" in r.text
    assert r.handle and "[source: wiki/catering]" in pithio.original(r.handle, store_dir=str(tmp_path))
