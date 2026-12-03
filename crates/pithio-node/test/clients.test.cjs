// pithio.wrap against the real @anthropic-ai/sdk and openai packages, with a fake fetch (no network).
// Run: node --test crates/pithio-node/test/clients.test.cjs  (with both SDKs resolvable, e.g. NODE_PATH pointing at their node_modules)
'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const pithio = require('..');
const Anthropic = require('@anthropic-ai/sdk').default ?? require('@anthropic-ai/sdk');
const OpenAI = require('openai').default ?? require('openai');

const records = JSON.stringify(Array.from({ length: 300 }, (_, i) => ({ id: i, state: 'open', title: `issue ${i}`, url: `https://x.test/i/${i}` })));
const tmp = () => fs.mkdtempSync(path.join(os.tmpdir(), 'pithio-node-'));
const lines = (f) => fs.readFileSync(f, 'utf8').trim().split('\n').map((l) => JSON.parse(l));
const waitFor = async (f) => { for (let i = 0; i < 100 && !fs.existsSync(f); i++) await new Promise((r) => setTimeout(r, 10)); };

const ANTHROPIC_REPLY = { id: 'msg_1', type: 'message', role: 'assistant', model: 'claude-opus-5-5', content: [{ type: 'text', text: 'done' }],
  stop_reason: 'end_turn', stop_sequence: null, usage: { input_tokens: 10, output_tokens: 5, cache_read_input_tokens: 900, cache_creation_input_tokens: 100 } };
const ev = (type, data) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`;
const STREAM = ev('message_start', { message: { ...ANTHROPIC_REPLY, content: [], usage: { ...ANTHROPIC_REPLY.usage, output_tokens: 1 } } })
  + ev('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
  + ev('content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'done' } })
  + ev('content_block_stop', { index: 0 })
  + ev('message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 42 } })
  + ev('message_stop', {});

function fakeFetch(seen, reply, stream = false) {
  return async (url, init) => {
    seen.push(JSON.parse(init.body));
    if (stream) return new Response(STREAM, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    return new Response(JSON.stringify(reply), { status: 200, headers: { 'content-type': 'application/json' } });
  };
}
const TOOLS = [{ name: 'list_issues', description: 'List issues', input_schema: { type: 'object', properties: {} } }];
const messages = () => [
  { role: 'user', content: 'which open issues mention payments?' },
  { role: 'assistant', content: [{ type: 'tool_use', id: 't1', name: 'list_issues', input: { state: 'open' } }] },
  { role: 'user', content: [{ type: 'tool_result', tool_use_id: 't1', content: records }] }];

test('anthropic: shortened request, untouched reply, bill recorded, recovery works', async () => {
  const dir = tmp(); const log = path.join(dir, 'calls.jsonl'); const seen = [];
  const client = pithio.wrap(new Anthropic({ apiKey: 'k', fetch: fakeFetch(seen, ANTHROPIC_REPLY) }), { storeDir: dir, logPath: log });
  const out = await client.messages.create({ model: 'claude-opus-5-5', max_tokens: 100, tools: TOOLS, messages: messages() });
  assert.equal(out.content[0].text, 'done');
  const sent = seen[0].messages[2].content[0].content;
  assert.ok(sent.length < records.length && sent.includes("pithio_more(handle='"));
  assert.deepEqual(seen[0].tools.map((t) => t.name), ['list_issues', 'pithio_more']);
  await waitFor(log);
  const rec = lines(log)[0];
  assert.deepEqual(rec.usage, { input: 10, w5: 100, w1: 0, read: 900, output: 5 });
  assert.equal(rec.client, 'pithio-node');
  assert.ok(!JSON.stringify(rec).includes('payments'));
  await client.messages.create({ model: 'claude-opus-5-5', max_tokens: 100, tools: TOOLS, messages: messages() });
  assert.deepEqual(seen[0], seen[1], 'same request, same bytes');
  const handle = sent.split("pithio_more(handle='")[1].split("'")[0];
  assert.ok(pithio.handleToolCall('pithio_more', { handle, item: 251 }, dir).includes('"issue 250"'));
  const sql = pithio.handleToolCall('pithio_more', { handle, sql: 'count id >= 250' }, dir);
  assert.ok(sql.includes('over: all 300 rows') && sql.trimEnd().endsWith('50'), sql);
  assert.ok(pithio.handleToolCall('pithio_more', { handle, sql: 'find id = 299' }, dir).includes('$[299]'));
  assert.equal(pithio.handleToolCall('list_issues', {}), null);
});

test('anthropic: streams pass through and are recorded at the end', async () => {
  const dir = tmp(); const log = path.join(dir, 'calls.jsonl'); const seen = [];
  const client = pithio.wrap(new Anthropic({ apiKey: 'k', fetch: fakeFetch(seen, null, true) }), { storeDir: dir, logPath: log });
  const stream = await client.messages.create({ model: 'claude-opus-5-5', max_tokens: 100, stream: true, tools: TOOLS, messages: messages() });
  const kinds = [];
  for await (const e of stream) kinds.push(e.type);
  assert.equal(kinds[0], 'message_start'); assert.equal(kinds.at(-1), 'message_stop');
  await waitFor(log);
  const rec = lines(log)[0];
  assert.equal(rec.stream, true); assert.equal(rec.usage.output, 42); assert.equal(rec.id, 'msg_1');
});

test('openai: chat completions', async () => {
  const dir = tmp(); const log = path.join(dir, 'calls.jsonl'); const seen = [];
  const reply = { id: 'chatcmpl-1', object: 'chat.completion', created: 1, model: 'gpt-test',
    choices: [{ index: 0, message: { role: 'assistant', content: 'done' }, finish_reason: 'stop' }],
    usage: { prompt_tokens: 1000, completion_tokens: 7, total_tokens: 1007, prompt_tokens_details: { cached_tokens: 600 } } };
  const client = pithio.wrap(new OpenAI({ apiKey: 'k', fetch: fakeFetch(seen, reply) }), { storeDir: dir, logPath: log });
  const tools = [{ type: 'function', function: { name: 'list_issues', parameters: { type: 'object', properties: {} } } }];
  const out = await client.chat.completions.create({ model: 'gpt-test', tools, messages: [
    { role: 'user', content: 'which open issues mention payments?' },
    { role: 'assistant', content: null, tool_calls: [{ id: 'c1', type: 'function', function: { name: 'list_issues', arguments: '{}' } }] },
    { role: 'tool', tool_call_id: 'c1', content: records }] });
  assert.equal(out.choices[0].message.content, 'done');
  assert.ok(seen[0].messages[2].content.length < records.length);
  assert.equal(seen[0].tools.at(-1).function.name, 'pithio_more');
  await waitFor(log);
  assert.deepEqual(lines(log)[0].usage, { input: 400, w5: 0, w1: 0, read: 600, output: 7 });
});

test('wrap is safe to repeat and rejects other objects', () => {
  const client = new Anthropic({ apiKey: 'k' });
  assert.equal(pithio.wrap(pithio.wrap(client)), client);
  assert.throws(() => pithio.wrap({}), TypeError);
});

test('openai: responses api', async () => {
  const dir = tmp(); const log = path.join(dir, 'calls.jsonl'); const seen = [];
  const reply = { id: 'resp_1', object: 'response', created_at: 1, model: 'gpt-test', status: 'completed',
    output: [{ type: 'message', id: 'm1', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: 'done', annotations: [] }] }],
    usage: { input_tokens: 1000, output_tokens: 9, total_tokens: 1009, input_tokens_details: { cached_tokens: 700 }, output_tokens_details: { reasoning_tokens: 0 } } };
  const client = pithio.wrap(new OpenAI({ apiKey: 'k', fetch: fakeFetch(seen, reply) }), { storeDir: dir, logPath: log });
  const out = await client.responses.create({ model: 'gpt-test', tools: [{ type: 'function', name: 'list_issues', parameters: { type: 'object', properties: {} } }], input: [
    { role: 'user', content: 'which open issues mention payments?' },
    { type: 'function_call', call_id: 'c1', name: 'list_issues', arguments: '{}' },
    { type: 'function_call_output', call_id: 'c1', output: records }] });
  assert.equal(out.id, 'resp_1');
  assert.ok(seen[0].input[2].output.length < records.length);
  assert.deepEqual(seen[0].tools.at(-1), pithio.recoveryTool('openai-responses'));
  await waitFor(log);
  assert.deepEqual(lines(log)[0].usage, { input: 300, w5: 0, w1: 0, read: 700, output: 9 });
});

test('vercel ai sdk: middleware shortens tool results and records the bill (generate and stream)', async () => {
  let ai;
  try { ai = require('ai'); } catch { return; }                      // the ai package is optional for these tests
  const dir = tmp(); const log = path.join(dir, 'calls.jsonl'); const prompts = [];
  const usage = { inputTokens: { total: 1000, noCache: 100, cacheRead: 900, cacheWrite: 0 }, outputTokens: { total: 5, text: 5, reasoning: 0 } };
  const model = {
    specificationVersion: 'v4', provider: 'test', modelId: 'claude-opus-5-5', supportedUrls: {},
    async doGenerate(options) {
      prompts.push(options.prompt);
      return { content: [{ type: 'text', text: 'done' }], finishReason: { unified: 'stop', raw: 'stop' }, usage, warnings: [] };
    },
    async doStream(options) {
      prompts.push(options.prompt);
      const parts = [{ type: 'stream-start', warnings: [] }, { type: 'response-metadata', id: 'r1', modelId: 'claude-opus-5-5' },
        { type: 'text-start', id: 't' }, { type: 'text-delta', id: 't', delta: 'done' }, { type: 'text-end', id: 't' },
        { type: 'finish', finishReason: { unified: 'stop', raw: 'stop' }, usage }];
      return { stream: new ReadableStream({ start(c) { parts.forEach((p) => c.enqueue(p)); c.close(); } }) };
    },
  };
  const wrapped = ai.wrapLanguageModel({ model, middleware: pithio.aiSdkMiddleware({ storeDir: dir, logPath: log }) });
  const messages = [
    { role: 'user', content: 'which open issues mention payments?' },
    { role: 'assistant', content: [{ type: 'tool-call', toolCallId: 'c1', toolName: 'list_issues', input: {} }] },
    { role: 'tool', content: [{ type: 'tool-result', toolCallId: 'c1', toolName: 'list_issues', output: { type: 'text', value: records } }] }];
  const out = await ai.generateText({ model: wrapped, messages });
  assert.equal(out.text, 'done');
  const sent = prompts[0].find((m) => m.role === 'tool').content[0].output;
  assert.equal(sent.type, 'text');
  assert.ok(sent.value.length < records.length && sent.value.includes("pithio_more(handle='"));
  await waitFor(log);
  const rec = lines(log)[0];
  assert.deepEqual(rec.usage, { input: 100, w5: 0, w1: 0, read: 900, output: 5 });
  assert.equal(rec.model, 'claude-opus-5-5');
  assert.equal(rec.client, 'pithio-ai-sdk');
  const s = ai.streamText({ model: wrapped, messages });
  let text = '';
  for await (const t of s.textStream) text += t;
  assert.equal(text, 'done');
  for (let i = 0; i < 100 && lines(log).length < 2; i++) await new Promise((r) => setTimeout(r, 10));
  const rec2 = lines(log)[1];
  assert.equal(rec2.stream, true); assert.equal(rec2.id, 'r1'); assert.equal(rec2.usage.read, 900);
});
