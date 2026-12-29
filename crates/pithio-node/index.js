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

exports.compressDocuments = function compressDocuments(documents, question, options = {}) {
  if (!Array.isArray(documents)) throw new TypeError('documents must be an array of strings or { text, source } objects');
  checkText('question', question);
  const texts = [];
  const sources = [];
  documents.forEach((d, i) => {
    const text = typeof d === 'string' ? d : d && d.text;
    checkText('each document text', text);
    const source = typeof d === 'string' || d.source == null ? `document ${i + 1}` : String(d.source);
    texts.push(text);
    sources.push(source);
  });
  const whole = texts.join('\n') + question;
  if (!whole.isWellFormed()) return unchanged(texts.map((t, i) => `[source: ${sources[i]}]\n${t}`).join('\n\n'));
  return native.compressDocuments(texts, sources, question, options);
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

function textsOf(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content.filter((b) => b && ['text', 'input_text', 'output_text'].includes(b.type)).map((b) => String(b.text ?? '')).join('\n');
  }
  return '';
}

function question(agent, call, user) {
  const parts = [(agent ?? '').trim().slice(0, 800), (call ?? '').trim().slice(0, 1000), (user ?? '').trim().slice(0, 1000)];
  return parts.filter((p) => p).join('\n') || null;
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
      const said = textsOf(m.content);
      for (const c of m.tool_calls ?? []) calls.set(c.id ?? '', [said, `${c.function?.name ?? ''} ${c.function?.arguments ?? ''}`.trim()]);
      if (Array.isArray(m.content)) {
        for (const b of m.content) if (b && b.type === 'tool_use') calls.set(b.id ?? '', [said, `${b.name ?? ''} ${JSON.stringify(b.input ?? {})}`]);
      }
    } else if (m.role === 'tool') {
      const text = textOf(m.content);
      if (text == null) return;
      const r = compressCached(text, question(...(calls.get(m.tool_call_id ?? '') ?? ['', '']), lastUserText(out, i)), o);
      if (r.tokensOut < r.tokensIn) { m.content = r.text; done.push(r); }
    } else if (m.role === 'user' && Array.isArray(m.content)) {
      m.content = m.content.map((b) => {
        if (!b || b.type !== 'tool_result') return b;
        const text = textOf(b.content);
        if (text == null) return b;
        const r = compressCached(text, question(...(calls.get(b.tool_use_id ?? '') ?? ['', '']), lastUserText(out, i)), o);
        if (r.tokensOut < r.tokensIn) { done.push(r); return { ...b, content: r.text }; }
        return b;
      });
    }
  });
  return { messages: out, done };
};

const DESCRIPTION = "Return text that pithio removed from a shortened tool result. Use the handle from a "
  + "'[pithio: ... pithio_more(handle=...)]' note. Page through it by lines (start_line, max_lines), get the lines "
  + "containing a text (query), get the left-out paragraphs of a shortened document that best match a few words "
  + "(about; try it before paging a document), or take item number N of a JSON list (item, 1 = the first; path such as '$.items' "
  + 'for a nested list). For exact counts, sums, filters or lookups over a JSON, JSON Lines or table result, give sql '
  + 'instead: a SQL query (SELECT ..., FROM optional) or count <condition>, find <column> = <value>, grep <text>, '
  + 'computed over all its rows; an empty sql lists the columns.';
const SCHEMA = { type: 'object', properties: {
  handle: { type: 'string' }, query: { type: 'string' }, about: { type: 'string' }, sql: { type: 'string' }, item: { type: 'integer', minimum: 1 }, path: { type: 'string' },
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
    if (a.about) return native.about(handle, String(a.about), storeDir);
    if (a.query) return native.grep(handle, String(a.query), storeDir);
    if (a.item) return native.item(handle, Number(a.item), null, a.path ?? null, storeDir);
    const out = native.more(handle, Number(a.start_line ?? 1), Number(a.max_lines ?? 200), storeDir);
    return out ?? `pithio: nothing stored under handle '${handle}' (expired or never stored; originals are kept 7 days by default).`;
  } catch (e) {
    return `pithio: ${e.message}`;
  }
};

exports.compressInput = function compressInput(items, options = {}) {
  if (!Array.isArray(items)) return items;
  const o = { keep: options.keep ?? 0.5, minTokens: options.minTokens ?? 300, store: options.store ?? true, storeDir: options.storeDir ?? null };
  const calls = new Map();
  let said = '';
  let user = '';
  return items.map((x) => {
    if (x?.role === 'user' && textsOf(x.content).trim()) { user = textsOf(x.content); said = ''; }
    if (x?.role === 'assistant') said = textsOf(x.content);
    if (x?.type === 'function_call') calls.set(x.call_id ?? '', question(said, `${x.name ?? ''} ${x.arguments ?? ''}`.trim(), user));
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

const ROUNDS = 4;
const clean = (o) => JSON.parse(JSON.stringify(o, (k, v) => (v === null ? undefined : v)));

function callsOf(kind, out) {
  if (kind === 'anthropic') {
    if (out?.stop_reason !== 'tool_use') return [];
    return (out.content ?? []).filter((b) => b?.type === 'tool_use').map((b) => [b.id, b.name, b.input]);
  }
  if (kind === 'openai') {
    if (!Array.isArray(out?.choices) || out.choices.length !== 1) return [];
    return (out.choices[0].message?.tool_calls ?? []).filter((c) => c?.function).map((c) => [c.id, c.function.name, c.function.arguments]);
  }
  return (out?.output ?? []).filter((x) => x?.type === 'function_call').map((x) => [x.call_id, x.name, x.arguments]);
}

function strip(kind, out) {
  const notMore = (x) => !((x?.type === 'tool_use' || x?.type === 'function_call') && x.name === 'pithio_more');
  if (kind === 'anthropic') out.content = out.content.filter(notMore);
  else if (kind === 'openai') {
    const m = out.choices[0].message;
    const left = (m.tool_calls ?? []).filter((c) => c.function?.name !== 'pithio_more');
    if (left.length) m.tool_calls = left; else delete m.tool_calls;
  } else out.output = out.output.filter(notMore);
}

function followUp(kind, body, out, answers, last) {
  const b = { ...body };
  if (kind === 'anthropic') {
    b.messages = [...b.messages, { role: 'assistant', content: clean(out.content) },
      { role: 'user', content: answers.map(([id, a]) => ({ type: 'tool_result', tool_use_id: id, content: a })) }];
  } else if (kind === 'openai') {
    const m = out.choices[0].message;
    b.messages = [...b.messages, { role: 'assistant', content: m.content ?? null, tool_calls: clean(m.tool_calls) },
      ...answers.map(([id, a]) => ({ role: 'tool', tool_call_id: id, content: a }))];
  } else {
    const outputs = answers.map(([id, a]) => ({ type: 'function_call_output', call_id: id, output: a }));
    if (b.conversation) b.input = outputs;
    else if (b.store !== false) Object.assign(b, { previous_response_id: out.id, input: outputs });
    else {
      const prior = typeof b.input === 'string' ? [{ role: 'user', content: b.input }] : [...(b.input ?? [])];
      b.input = [...prior, ...clean(out.output), ...outputs];
    }
  }
  if (last) b.tool_choice = kind === 'anthropic' ? { type: 'none' } : 'none';
  return b;
}

function addCounts(total, more) {
  for (const [k, v] of Object.entries(more ?? {})) {
    if (Number.isInteger(v)) total[k] = (total[k] ?? 0) + v;
    else if (v && typeof v === 'object' && !Array.isArray(v)) addCounts(total[k] ??= {}, v);
  }
}

function addUsage(out, earlier) {
  if (!out?.usage) return;
  for (const e of earlier) addCounts(out.usage, e?.usage);
}

function wrapOne(kind, res, o) {
  const orig = res.create;
  if (orig._pithio) return;
  const prepare = (body) => {
    try {
      const b = { ...body };
      let shortened = false;
      if (o.shorten && Array.isArray(b.messages)) {
        const r = exports.compressMessages(b.messages, o);
        b.messages = r.messages;
        shortened = r.done.length > 0;
      }
      if (o.shorten && kind === 'openai-responses' && Array.isArray(b.input)) {
        const before = b.input;
        b.input = exports.compressInput(before, o);
        shortened = shortened || b.input.some((x, i) => x !== before[i]);
      }
      const tools = Array.isArray(b.tools) ? b.tools : [];
      const answering = o.answerRecovery && shortened && !b.stream;
      const ours = o.addRecoveryTool && o.store && (tools.length > 0 || answering)
        && !tools.some((t) => (t?.name ?? t?.function?.name) === 'pithio_more');
      if (ours) b.tools = [...tools, exports.recoveryTool(kind)];
      return [b, ours && o.answerRecovery && !b.stream];
    } catch {
      return [body, false];
    }
  };
  const step = (body, out, last) => {
    try {
      const calls = callsOf(kind, out);
      const mine = calls.filter((c) => c[1] === 'pithio_more');
      if (!mine.length) return null;
      if (mine.length < calls.length) { strip(kind, out); return null; }
      const answers = mine.map(([id, name, args]) => [id, exports.handleToolCall(name, args, o.storeDir)]);
      return followUp(kind, body, out, answers, last);
    } catch {
      return null;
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
  const answer = async (body, out, requestOptions) => {
    const earlier = [];
    for (let n = 0; n < ROUNDS; n++) {
      const next = step(body, out, n === ROUNDS - 1);
      if (!next) break;
      earlier.push(out);
      body = next;
      const started = Date.now();
      out = await orig.call(res, body, requestOptions);
      if (out && typeof out === 'object') log(body, out, started, false);
    }
    try {
      if (callsOf(kind, out).some((c) => c[1] === 'pithio_more')) strip(kind, out);
      addUsage(out, earlier);
    } catch {
      return out;
    }
    return out;
  };
  const create = function (body, requestOptions) {
    const [b, answering] = prepare(body);
    const started = Date.now();
    const p = orig.call(res, b, requestOptions);
    p.then((out) => {
      if (b.stream && out && typeof out[Symbol.asyncIterator] === 'function') tap(out, b, started);
      else if (out && typeof out === 'object') log(b, out, started, false);
    }, () => {});
    return answering ? p.then((out) => answer(b, out, requestOptions)) : p;
  };
  create._pithio = true;
  res.create = create;
}

exports.wrap = function wrap(client, options = {}) {
  const o = { shorten: true, record: true, addRecoveryTool: true, answerRecovery: true, keep: 0.5, minTokens: 300, store: true, storeDir: null, logPath: null, ...options };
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
      let user = '';
      const prompt = params.prompt.map((m) => {
        if (m.role === 'user') {
          const t = typeof m.content === 'string' ? m.content : (m.content ?? []).filter((p) => p.type === 'text').map((p) => p.text).join('\n');
          if (t.trim()) user = t;
          return m;
        }
        if (m.role === 'assistant') {
          const said = (m.content ?? []).filter((p) => p.type === 'text').map((p) => p.text).join('\n');
          for (const p of m.content ?? []) if (p.type === 'tool-call') calls.set(p.toolCallId, question(said, `${p.toolName} ${JSON.stringify(p.input ?? {})}`, user));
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
