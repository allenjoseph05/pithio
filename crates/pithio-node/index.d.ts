export interface CompressOptions {
  /** What the text is needed for (the user's question, the tool call). */
  query?: string | null;
  /** "auto" detects the kind of text (JSON, logs, test runs, web pages, prose); "text" is for documents. */
  mode?: 'auto' | 'text';
  /** Share of the text to keep where the method is question-aware (0.5 is about 2x, 0.25 about 4x); a long text is also held to about 6,000 tokens. */
  keep?: number;
  /** Texts shorter than this many tokens come back unchanged (default 300). */
  minTokens?: number;
  /** Keep the original so removed parts can be fetched (default true). */
  store?: boolean;
  /** Where originals are kept (default ~/.pithio). */
  storeDir?: string | null;
}

export interface Compressed {
  text: string;
  tokensIn: number;
  tokensOut: number;
  /** tokensIn / tokensOut (1 when unchanged). */
  ratio: number;
  method: string;
  /** The stored original's handle, when something was removed and storing is on. */
  handle: string | null;
}

export function compress(text: string, options?: CompressOptions): Compressed;
export function compressMany(texts: string[], queries?: (string | null)[] | null, options?: CompressOptions): Compressed[];
/**
 * A set of documents for one question (retrieved chunks, search results, files) under one budget: the passages that
 * best match the question are kept under each document's source, text repeated across documents is shown once, and
 * the whole set is kept so left-out passages can be fetched. A document is a string or `{ text, source }` (a file
 * name, URL or id; default "document N"). `options.keep` is the share of the set's tokens to keep.
 */
export function compressDocuments(documents: (string | { text: string; source?: string | null })[], question: string, options?: CompressOptions): Compressed;
export function more(handle: string, startLine?: number, maxLines?: number, storeDir?: string | null): string | null;
export function grep(handle: string, text: string, storeDir?: string | null): string;
/** An answer computed over a stored original's tables: SQL or count / find / grep; an empty sql gives the map. */
export function query(handle: string, sql: string, storeDir?: string | null): string;
export function original(handle: string, storeDir?: string | null): string | null;
export function item(handle: string, k: number, options?: { field?: string[] | null; path?: string | null; storeDir?: string | null }): string;

export interface MessagesOptions {
  keep?: number;
  minTokens?: number;
  store?: boolean;
  storeDir?: string | null;
}
/** Shorten the tool results in a chat request (OpenAI `role: "tool"` messages, Anthropic `tool_result` blocks). */
export function compressMessages<M>(messages: M[], options?: MessagesOptions): { messages: M[]; done: Compressed[] };
/** The `pithio_more` tool definition in the Anthropic or OpenAI (Chat Completions) shape. */
export function recoveryTool(format?: 'anthropic' | 'openai' | 'openai-responses' | 'ai-sdk'): Record<string, unknown>;
export const RECOVERY_DESCRIPTION: string;
export const RECOVERY_SCHEMA: Record<string, unknown>;
/** Shorten the function call outputs in an OpenAI Responses `input` list. */
export function compressInput<I>(items: I[], options?: MessagesOptions): I[];
/** The result of a `pithio_more` call; null for any other tool. */
export function handleToolCall(name: string, args: unknown, storeDir?: string | null): string | null;

export interface WrapOptions extends MessagesOptions {
  /** Shorten tool results in each request (default true). */
  shorten?: boolean;
  /** Record each call's bill in ~/.pithio/calls.jsonl, counts only (default true). */
  record?: boolean;
  /** Add the pithio_more tool to requests that carry tools or have a shortened tool result (default true). */
  addRecoveryTool?: boolean;
  /**
   * Answer the model's pithio_more calls inside the wrapper and ask it again, at most 4 rounds, so the app only sees
   * the final reply, with usage summed over those calls (default true). Not for streamed requests. Such a request
   * returns a plain Promise, without the SDK's `withResponse()`.
   */
  answerRecovery?: boolean;
  logPath?: string | null;
}
/** Add pithio to an @anthropic-ai/sdk or openai client (Chat Completions and Responses); returns the same client. */
export function wrap<C>(client: C, options?: WrapOptions): C;

/** Vercel AI SDK (ai 7) middleware: `wrapLanguageModel({ model, middleware: aiSdkMiddleware() })`. */
export function aiSdkMiddleware(options?: Omit<WrapOptions, 'addRecoveryTool'>): {
  specificationVersion: 'v4';
  transformParams: (o: { params: any }) => Promise<any>;
  wrapGenerate: (o: { doGenerate: () => Promise<any>; params: any; model: any }) => Promise<any>;
  wrapStream: (o: { doStream: () => Promise<any>; params: any; model: any }) => Promise<any>;
};
/** The pithio_more tool for AI SDK apps; pass `tool` and `jsonSchema` from 'ai'. */
export function aiSdkRecoveryTool(ai: { tool: (t: any) => any; jsonSchema: (s: any) => any }, storeDir?: string | null): any;
