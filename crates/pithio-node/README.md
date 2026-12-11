# pithio for Node

Shorter context for AI applications, without losing the answer. Runs on your machine; whatever is removed can be
fetched back.

```sh
npm install @pithio/node
```

## Agents on the Anthropic or OpenAI SDK: one line

```js
const Anthropic = require('@anthropic-ai/sdk');
const pithio = require('@pithio/node');

const client = pithio.wrap(new Anthropic());
```

Tool results in every request are shortened before they reach the model, and the model gets a `pithio_more` tool to
fetch anything left out. The wrapper answers those calls itself and asks the model again (at most 4 rounds), so your
code only sees the final reply, with usage added up over those calls. If the model calls your own tools in the same
reply, its `pithio_more` calls are taken out and your loop runs as usual. Such requests return a plain Promise
(without the SDK's `withResponse()`).

Streamed requests get `pithio_more` only if they carry tools; answer it first in your tool loop
(`wrap(client, { answerRecovery: false })` does the same for every request):

```js
const answer = pithio.handleToolCall(block.name, block.input);
if (answer !== null) { /* return it as the tool result */ }
```

## Vercel AI SDK

```js
const { wrapLanguageModel } = require('ai');
const model = wrapLanguageModel({ model: yourModel, middleware: pithio.aiSdkMiddleware() });
```

## Directly

```js
const r = pithio.compress(toolOutput);
console.log(r.tokensIn, r.tokensOut, r.method);
console.log(r.text);                         // the shortened text, with a note saying what was left out
pithio.more(r.handle);                       // the original, page by page
pithio.query(r.handle, 'count status = 500'); // exact answers over the original
```

For retrieval: `pithio.compressDocuments(chunks, question, { keep: 0.5 })` shortens the chunks returned for one
question under one budget. Each chunk is a string or `{ text, source }`; the passages that best match the question are
kept under their source, text repeated between overlapping chunks is shown once, and whatever is left out can be
fetched from the handle. Use it after your reranker, not instead of one.

Supported systems: Windows x64, macOS (Apple Silicon and Intel), Linux x64 and ARM64 (glibc). Originals are kept
locally for 7 days by default; nothing is sent anywhere.
