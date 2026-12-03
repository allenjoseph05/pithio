'use strict';

const fs = require('node:fs');
const path = require('node:path');

function loadNative() {
  const local = path.join(__dirname, 'pithio.node');
  if (fs.existsSync(local)) return require(local);
  const pkg = `@pithio/node-${process.platform}-${process.arch}`;
  try {
    return require(`${pkg}/pithio.node`);
  } catch (err) {
    throw new Error(`pithio: no native build for ${process.platform} ${process.arch}; supported: Windows x64, macOS (Apple Silicon, Intel), Linux x64 and ARM64 with glibc (${err.message})`);
  }
}

const native = loadNative();

function checkText(name, value) {
  if (typeof value !== 'string') throw new TypeError(`${name} must be a string`);
}

function unchanged(text) {
  return { text, tokensIn: 0, tokensOut: 0, ratio: 1, method: 'passthrough(not well-formed UTF-16)', handle: null };
}

exports.compress = function compress(text, options = {}) {
  checkText('text', text);
  if (options.query != null) checkText('query', options.query);
  if (!text.isWellFormed() || (options.query != null && !options.query.isWellFormed())) return unchanged(text);
  return native.compress(text, options);
};

exports.compressMany = function compressMany(texts, queries = null, options = {}) {
  if (!Array.isArray(texts)) throw new TypeError('texts must be an array of strings');
  texts.forEach((t) => checkText('each text', t));
  if (queries != null && (!Array.isArray(queries) || queries.length !== texts.length)) {
    throw new TypeError('queries must be an array with one entry (string or null) per text');
  }
  return native.compressMany(texts, queries, options);
};

exports.more = function more(handle, startLine = 1, maxLines = 200, storeDir = null) {
  checkText('handle', handle);
  for (const value of [startLine, maxLines]) {
    if (!Number.isInteger(value) || value < 1 || value > 0xffffffff) {
      throw new RangeError('startLine and maxLines must be positive 32-bit integers');
    }
  }
  return native.more(handle, startLine, maxLines, storeDir);
};

exports.query = function query(handle, sql, storeDir = null) {
  checkText('handle', handle);
  checkText('sql', sql);
  return native.query(handle, sql, storeDir);
};

exports.grep = function grep(handle, text, storeDir = null) {
  checkText('handle', handle);
  checkText('text', text);
  return native.grep(handle, text, storeDir);
};

exports.original = function original(handle, storeDir = null) {
  checkText('handle', handle);
  return native.original(handle, storeDir);
};

exports.item = function item(handle, k, options = {}) {
  checkText('handle', handle);
  if (!Number.isInteger(k) || k < 1 || k > 0xffffffff) throw new RangeError('k must be a positive 32-bit integer');
  return native.item(handle, k, options.field ?? null, options.path ?? null, options.storeDir ?? null);
};


function textOf(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content) && content.length && content.every((b) => b && typeof b === 'object' && b.type === 'text')) {
    return content.map((b) => b.text ?? '').join('\n');
  }
  return null;
}

function lastUserText(messages, before) {
  for (let i = before - 1; i >= 0; i--) {
    const m = messages[i];
    if (m && m.role === 'user') {
      const t = textOf(m.content);
      if (t && t.trim()) return t;
    }
  }
  return null;
}

const CACHE = new Map();
function compressCached(text, query, o) {
  const key = JSON.stringify([text, query, o.keep, o.minTokens, o.store, o.storeDir]);
  let hit = CACHE.get(key);
  if (!hit) {
    hit = exports.compress(text, { query, keep: o.keep, minTokens: o.minTokens, store: o.store, storeDir: o.storeDir });
    if (CACHE.size > 4096) CACHE.clear();
    CACHE.set(key, hit);
  }
  return hit;
}

exports.compressMessages = function compressMessages(messages, options = {}) {
  const o = { keep: options.keep ?? 0.5, minTokens: options.minTokens ?? 300, store: options.store ?? true, storeDir: options.storeDir ?? null };
  const out = messages.map((m) => (m && typeof m === 'object' ? { ...m } : m));
  const calls = new Map();
  const done = [];
  out.forEach((m, i) => {
    if (!m || typeof m !== 'object') return;
    if (m.role === 'assistant') {
      for (const c of m.tool_calls ?? []) calls.set(c.id ?? '', `${c.function?.name ?? ''} ${c.function?.arguments ?? ''}`.trim());
      if (Array.isArray(m.content)) {
        for (const b of m.content) if (b && b.type === 'tool_use') calls.set(b.id ?? '', `${b.name ?? ''} ${JSON.stringify(b.input ?? {})}`);
      }
    } else if (m.role === 'tool') {
      const text = textOf(m.content);
      if (text == null) return;
      const r = compressCached(text, calls.get(m.tool_call_id ?? '') || lastUserText(out, i), o);
      if (r.tokensOut < r.tokensIn) { m.content = r.text; done.push(r); }
    } else if (m.role === 'user' && Array.isArray(m.content)) {
      m.content = m.content.map((b) => {
        if (!b || b.type !== 'tool_result') return b;
        const text = textOf(b.content);
        if (text == null) return b;
        const r = compressCached(text, calls.get(b.tool_use_id ?? '') || lastUserText(out, i), o);
        if (r.tokensOut < r.tokensIn) { done.push(r); return { ...b, content: r.text }; }
        return b;
      });
    }
  });
  return { messages: out, done };
};

const DESCRIPTION = "Return text that pithio removed from a shortened tool result. Use the handle from a "
  + "'[pithio: ... pithio_more(handle=...)]' note. Page through it by lines (start_line, max_lines), get the lines "
  + "containing a text (query), or take item number N of a JSON list (item, 1 = the first; path such as '$.items' "
  + 'for a nested list). For exact counts, sums, filters or lookups over a JSON, JSON Lines or table result, give sql '
  + 'instead: a SQL query (SELECT ..., FROM optional) or count <condition>, find <column> = <value>, grep <text>, '
  + 'computed over all its rows; an empty sql lists the columns.';
const SCHEMA = { type: 'object', properties: {
  handle: { type: 'string' }, query: { type: 'string' }, sql: { type: 'string' }, item: { type: 'integer', minimum: 1 }, path: { type: 'string' },
  start_line: { type: 'integer', minimum: 1 }, max_lines: { type: 'integer', minimum: 1 } }, required: ['handle'] };

exports.recoveryTool = function recoveryTool(format = 'anthropic') {
  if (format === 'anthropic') return { name: 'pithio_more', description: DESCRIPTION, input_schema: SCHEMA };
  if (format === 'openai') return { type: 'function', function: { name: 'pithio_more', description: DESCRIPTION, parameters: SCHEMA } };
  if (format === 'openai-responses') return { type: 'function', name: 'pithio_more', description: DESCRIPTION, parameters: SCHEMA };
  if (format === 'ai-sdk') return { type: 'function', name: 'pithio_more', description: DESCRIPTION, inputSchema: SCHEMA };
  throw new TypeError("format must be 'anthropic', 'openai', 'openai-responses' or 'ai-sdk'");
};
exports.RECOVERY_DESCRIPTION = DESCRIPTION;
exports.RECOVERY_SCHEMA = SCHEMA;

exports.handleToolCall = function handleToolCall(name, args, storeDir = null) {
  if (name !== 'pithio_more') return null;
  try {
    const a = typeof args === 'string' ? JSON.parse(args) : { ...(args ?? {}) };
    const handle = String(a.handle ?? '');
    if (a.sql != null) return native.query(handle, String(a.sql), storeDir);
    if (a.query) return native.grep(handle, String(a.query), storeDir);
    if (a.item) return native.item(handle, Number(a.item), null, a.path ?? null, storeDir);
    const out = native.more(handle, Number(a.start_line ?? 1), Number(a.max_lines ?? 200), storeDir);
    return out ?? `pithio: nothing stored under handle '${handle}' (originals are kept for one day).`;
  } catch (e) {
    return `pithio: ${e.message}`;
  }
};

exports.compressInput = function compressInput(items, options = {}) {
  if (!Array.isArray(items)) return items;
  const o = { keep: options.keep ?? 0.5, minTokens: options.minTokens ?? 300, store: options.store ?? true, storeDir: options.storeDir ?? null };
  const calls = new Map();
  return items.map((x) => {
    if (x?.type === 'function_call') calls.set(x.call_id ?? '', `${x.name ?? ''} ${x.arguments ?? ''}`.trim());
    if (x?.type === 'function_call_output' && typeof x.output === 'string') {
      const r = compressCached(x.output, calls.get(x.call_id ?? '') ?? null, o);
      if (r.tokensOut < r.tokensIn) return { ...x, output: r.text };
    }
    return x;
  });
};

function record(body, reply, started, stream, client, logPath) {
  try {
    native.recordCall(JSON.stringify(body), JSON.stringify(reply), client, Math.round(Date.now() - started), stream, logPath);
  } catch { /* never break a call */ }
}

function resourcesOf(client) {
  if (client?.messages && typeof client.messages.create === 'function' && !client.chat) return [['anthropic', client.messages]];
  if (client?.chat?.completions && typeof client.chat.completions.create === 'function') {
    const out = [['openai', client.chat.completions]];
    if (client.responses && typeof client.responses.create === 'function') out.push(['openai-responses', client.responses]);
    return out;
  }
  throw new TypeError('pithio.wrap takes a client of @anthropic-ai/sdk or openai');
}

function wrapOne(kind, res, o) {
  const orig = res.create;
  if (orig._pithio) return;
  const prepare = (body) => {
    try {
      const b = { ...body };
      if (o.shorten && Array.isArray(b.messages)) b.messages = exports.compressMessages(b.messages, o).messages;
      if (o.shorten && kind === 'openai-responses' && Array.isArray(b.input)) b.input = exports.compressInput(b.input, o);
      if (o.addRecoveryTool && o.store && Array.isArray(b.tools) && b.tools.length
          && !b.tools.some((t) => (t?.name ?? t?.function?.name) === 'pithio_more')) {
        b.tools = [...b.tools, exports.recoveryTool(kind)];
      }
      return b;
    } catch {
      return body;
    }
  };
  const log = (body, reply, started, stream) => { if (o.record) record(body, reply, started, stream, 'pithio-node', o.logPath); };
  const tap = (stream, body, started) => {
    const reply = { id: '', model: '', usage: {} };
    const see = (ev) => {
      try {
        if (kind === 'anthropic') {
          if (ev.type === 'message_start') { Object.assign(reply, { id: ev.message.id, model: ev.message.model }); Object.assign(reply.usage, ev.message.usage); }
          if (ev.type === 'message_delta' && ev.usage) for (const [k, v] of Object.entries(ev.usage)) if (v != null) reply.usage[k] = v;
        } else if (kind === 'openai-responses') {
          if (ev.type === 'response.created' || ev.type === 'response.completed') {
            Object.assign(reply, { id: ev.response.id, model: ev.response.model });
            if (ev.response.usage) reply.usage = ev.response.usage;
          }
        } else {
          if (ev.id) Object.assign(reply, { id: ev.id, model: ev.model ?? '' });
          if (ev.usage) reply.usage = ev.usage;
        }
      } catch { /* keep streaming */ }
    };
    const inner = stream[Symbol.asyncIterator].bind(stream);
    stream[Symbol.asyncIterator] = async function* () {
      try {
        for await (const ev of inner()) { see(ev); yield ev; }
      } finally {
        log(body, reply, started, true);
      }
    };
    return stream;
  };
  const create = function (body, requestOptions) {
    const b = prepare(body);
    const started = Date.now();
    const p = orig.call(res, b, requestOptions);
    p.then((out) => {
      if (b.stream && out && typeof out[Symbol.asyncIterator] === 'function') tap(out, b, started);
      else if (out && typeof out === 'object') log(b, out, started, false);
    }, () => {});
    return p;
  };
  create._pithio = true;
  res.create = create;
}

exports.wrap = function wrap(client, options = {}) {
  const o = { shorten: true, record: true, addRecoveryTool: true, keep: 0.5, minTokens: 300, store: true, storeDir: null, logPath: null, ...options };
  for (const [kind, res] of resourcesOf(client)) wrapOne(kind, res, o);
  return client;
};


function outputText(output) {
  if (!output || typeof output !== 'object') return null;
  if (output.type === 'text' || output.type === 'error-text') return typeof output.value === 'string' ? output.value : null;
  if (output.type === 'json' || output.type === 'error-json') return JSON.stringify(output.value);
  return null;
}

function promptAsChat(params) {
  const messages = [];
  for (const m of params.prompt ?? []) {
    if (m.role === 'system') { messages.push({ role: 'system', content: m.content }); continue; }
    if (m.role === 'tool') {
      for (const p of m.content ?? []) if (p.type === 'tool-result') messages.push({ role: 'tool', tool_call_id: p.toolCallId, content: outputText(p.output) ?? '' });
      continue;
    }
    const text = (m.content ?? []).filter((p) => p.type === 'text' || p.type === 'reasoning').map((p) => p.text).join('\n');
    const calls = (m.content ?? []).filter((p) => p.type === 'tool-call')
      .map((p) => ({ id: p.toolCallId, type: 'function', function: { name: p.toolName, arguments: JSON.stringify(p.input ?? {}) } }));
    messages.push(calls.length ? { role: m.role, content: text, tool_calls: calls } : { role: m.role, content: text });
  }
  return { model: '', tools: params.tools ?? null, messages };
}

function usageOf(u) {
  const i = u?.inputTokens ?? {};
  const read = i.cacheRead ?? 0, write = i.cacheWrite ?? 0;
  const fresh = i.noCache ?? Math.max(0, (i.total ?? 0) - read - write);
  return { input_tokens: fresh, cache_read_input_tokens: read, cache_creation_input_tokens: write, output_tokens: u?.outputTokens?.total ?? 0 };
}

exports.aiSdkMiddleware = function aiSdkMiddleware(options = {}) {
  const o = { shorten: true, record: true, keep: 0.5, minTokens: 300, store: true, storeDir: null, logPath: null, ...options };
  const transformParams = async ({ params }) => {
    if (!o.shorten || !Array.isArray(params?.prompt)) return params;
    try {
      const calls = new Map();
      const prompt = params.prompt.map((m) => {
        if (m.role === 'assistant') {
          for (const p of m.content ?? []) if (p.type === 'tool-call') calls.set(p.toolCallId, `${p.toolName} ${JSON.stringify(p.input ?? {})}`);
          return m;
        }
        if (m.role !== 'tool') return m;
        return { ...m, content: (m.content ?? []).map((p) => {
          if (p.type !== 'tool-result') return p;
          const text = outputText(p.output);
          if (text == null) return p;
          const r = compressCached(text, calls.get(p.toolCallId) ?? null, o);
          return r.tokensOut < r.tokensIn ? { ...p, output: { type: p.output.type.startsWith('error') ? 'error-text' : 'text', value: r.text } } : p;
        }) };
      });
      return { ...params, prompt };
    } catch {
      return params;
    }
  };
  const idOf = (model) => model?.modelId ?? '';
  return {
    specificationVersion: 'v4',
    transformParams,
    wrapGenerate: async ({ doGenerate, params, model }) => {
      const started = Date.now();
      const out = await doGenerate();
      if (o.record) record(promptAsChat(params), { id: out?.response?.id ?? '', model: out?.response?.modelId ?? idOf(model), usage: usageOf(out?.usage) }, started, false, 'pithio-ai-sdk', o.logPath);
      return out;
    },
    wrapStream: async ({ doStream, params, model }) => {
      const started = Date.now();
      const { stream, ...rest } = await doStream();
      if (!o.record) return { stream, ...rest };
      const reply = { id: '', model: idOf(model), usage: {} };
      const seen = new TransformStream({
        transform(part, controller) {
          try {
            if (part?.type === 'response-metadata') { if (part.id) reply.id = part.id; if (part.modelId) reply.model = part.modelId; }
            if (part?.type === 'finish') reply.usage = usageOf(part.usage);
          } catch { /* keep streaming */ }
          controller.enqueue(part);
        },
        flush() { record(promptAsChat(params), reply, started, true, 'pithio-ai-sdk', o.logPath); },
      });
      return { stream: stream.pipeThrough(seen), ...rest };
    },
  };
};

exports.aiSdkRecoveryTool = function aiSdkRecoveryTool({ tool, jsonSchema }, storeDir = null) {
  return tool({ description: DESCRIPTION, inputSchema: jsonSchema(SCHEMA), execute: async (args) => exports.handleToolCall('pithio_more', args, storeDir) });
};
