# pithio for Python

Shorter context for AI applications, without losing the answer. Runs on your machine; whatever is removed can be
fetched back.

```python
import pithio

r = pithio.compress(document, "Which law governs the agreement?", mode="text", keep=0.5)
print(r.ratio, r.tokens_in, r.tokens_out)   # achieved compression and o200k token counts
print(r.text)                               # the most relevant paragraphs, verbatim; removed parts marked
pithio.more(r.handle)                       # the original, page by page
```

- `mode="text"`: documents and retrieved passages; keeps the paragraphs most relevant to the query.
- `mode="auto"`: detects JSON, CSV, logs, test runs, web pages and prose, and uses the method made for each.
- `compress_messages(messages)`: shortens the tool results inside an OpenAI or Anthropic chat request.
- `compress_documents(chunks, question, keep=0.5)`: the chunks a retriever returned for one question, under one
  budget. Each chunk is a string or `{"text": ..., "source": ...}`; the passages that best match the question are kept
  under their source, text repeated between overlapping chunks is shown once, and whatever is left out can be fetched
  (`pithio.more`, or `about` / `grep` on the handle). Use it after your reranker, not instead of one.

## Agents on the Anthropic or OpenAI SDK: one line

```python
import anthropic, pithio

client = pithio.wrap(anthropic.Anthropic())      # also openai.OpenAI() and the async clients
```

Every `messages.create`, `chat.completions.create` and `responses.create` request has its tool results shortened (the tool call that
produced each is its query); nothing else in the request changes, and the same input always gives the same bytes, so
the provider's prompt cache keeps working. When a result was shortened, the model gets a `pithio_more` tool through
which it fetches anything that was removed. The wrapper answers those calls itself and asks the model again (at most
4 rounds), so your code only sees the final reply, with usage added up over those calls. If the model calls your own
tools in the same reply, its `pithio_more` calls are taken out and your loop runs as usual. Each call's usage and the
request's make-up (token counts, never text) go to `~/.pithio/calls.jsonl`: `pithio diagnose --source api` and the
dashboard's Bill tab show where the money goes.

Streamed requests (`stream=True`) are shortened too; there the model gets `pithio_more` only if the request has
tools, and your loop answers it first with `pithio.handle_tool_call(block.name, block.input)`, which returns None for
any other tool. `wrap(client, answer_recovery=False)` gives that behaviour for every request. Not covered yet: the
SDKs' `messages.stream()` / `responses.stream()` helpers.

Integrations: `pithio.integrations.langchain.PithioCompressor` (a document compressor for retrievers),
`pithio.integrations.llamaindex.PithioNodePostprocessor`, `pithio.integrations.litellm.PithioGuardrail` (a LiteLLM
proxy hook that shortens tool results before each model call).
