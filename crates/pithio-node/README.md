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
fetch anything left out. In your tool loop, answer it first:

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

Supported systems: Windows x64, macOS (Apple Silicon and Intel), Linux x64 and ARM64 (glibc). Originals are kept
locally for one day; nothing is sent anywhere.
