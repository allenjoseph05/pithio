//! Native module of the `pithio` Node package: the library API of `pithio_core::api` plus the recovery calls. The
//! checked JavaScript layer is `index.js`.

use napi::bindgen_prelude::*;
use napi_derive::napi;
use pithio_core::api::{self, Mode};
use pithio_core::store::Store;
use pithio_core::usage::bill;
use std::path::PathBuf;

#[napi(object)]
pub struct CompressOptions {
    /// What the text is needed for (the user's question, the tool call).
    pub query: Option<String>,
    /// "auto" (detect the kind of text) or "text" (documents, retrieved passages).
    pub mode: Option<String>,
    /// Share of the text to keep where the method is question-aware (0.5 is about 2x, 0.25 about 4x); a long text is also held to about 6,000 tokens.
    pub keep: Option<f64>,
    pub min_tokens: Option<u32>,
    pub store: Option<bool>,
    pub store_dir: Option<String>,
}

#[napi(object)]
pub struct Compressed {
    pub text: String,
    pub tokens_in: u32,
    pub tokens_out: u32,
    pub ratio: f64,
    pub method: String,
    pub handle: Option<String>,
}

fn options(o: Option<CompressOptions>) -> Result<api::Options> {
    let o = o.unwrap_or(CompressOptions {
        query: None,
        mode: None,
        keep: None,
        min_tokens: None,
        store: None,
        store_dir: None,
    });
    let mode = match o.mode.as_deref().unwrap_or("auto") {
        "auto" => Mode::Auto,
        "text" => Mode::Text,
        other => return Err(Error::new(Status::InvalidArg, format!("mode must be 'auto' or 'text', not {other:?}"))),
    };
    let keep = o.keep.unwrap_or(0.5);
    if !(keep > 0.0 && keep <= 1.0) {
        return Err(Error::new(Status::InvalidArg, "keep must be in (0, 1]: the share of the text to keep"));
    }
    Ok(api::Options {
        mode,
        query: o.query,
        keep,
        min_tokens: o.min_tokens.unwrap_or(300) as usize,
        store: o.store.unwrap_or(true),
        store_dir: o.store_dir.map(PathBuf::from),
    })
}

fn to_js(c: api::Compressed) -> Compressed {
    Compressed {
        text: c.text,
        tokens_in: c.tokens_in as u32,
        tokens_out: c.tokens_out as u32,
        ratio: c.ratio,
        method: c.method,
        handle: c.handle,
    }
}

fn store(dir: Option<String>) -> Result<Store> {
    Store::new(&dir.map(PathBuf::from).unwrap_or_else(Store::home))
        .map_err(|e| Error::new(Status::GenericFailure, format!("cannot open the store: {e}")))
}

#[napi]
pub fn compress(text: String, options_: Option<CompressOptions>) -> Result<Compressed> {
    let o = options(options_)?;
    Ok(to_js(api::compress(&text, &o)))
}

#[napi(js_name = "compressDocuments")]
pub fn compress_documents(
    texts: Vec<String>,
    sources: Vec<String>,
    question: String,
    options_: Option<CompressOptions>,
) -> Result<Compressed> {
    if sources.len() != texts.len() {
        return Err(Error::new(Status::InvalidArg, "sources must have one entry per text"));
    }
    let o = options(options_)?;
    let docs: Vec<api::Document> =
        texts.into_iter().zip(sources).map(|(text, source)| api::Document { source, text }).collect();
    Ok(to_js(api::compress_documents(&docs, &question, &o)))
}

#[napi(js_name = "compressMany")]
pub fn compress_many(
    texts: Vec<String>,
    queries: Option<Vec<Option<String>>>,
    options_: Option<CompressOptions>,
) -> Result<Vec<Compressed>> {
    if queries.as_ref().is_some_and(|q| q.len() != texts.len()) {
        return Err(Error::new(Status::InvalidArg, "queries must have one entry per text"));
    }
    let o = options(options_)?;
    Ok(api::compress_many(&texts, queries.as_deref(), &o).into_iter().map(to_js).collect())
}

#[napi]
pub fn more(
    handle: String,
    start_line: Option<u32>,
    max_lines: Option<u32>,
    store_dir: Option<String>,
) -> Result<Option<String>> {
    Ok(store(store_dir)?.get(&handle, start_line.unwrap_or(1) as usize, max_lines.unwrap_or(200) as usize))
}

#[napi]
pub fn grep(handle: String, text: String, store_dir: Option<String>) -> Result<String> {
    store(store_dir)?.search(&handle, &text).map_err(|e| Error::new(Status::InvalidArg, e))
}

#[napi]
pub fn about(handle: String, text: String, store_dir: Option<String>) -> Result<String> {
    store(store_dir)?.about(&handle, &text).map_err(|e| Error::new(Status::InvalidArg, e))
}

/// An answer computed over a stored original's tables: SQL or count / find / grep; empty `sql` gives the map.
#[napi]
pub fn query(handle: String, sql: String, store_dir: Option<String>) -> Result<String> {
    store(store_dir)?.query(&handle, &sql).map_err(|e| Error::new(Status::InvalidArg, e))
}

#[napi]
pub fn original(handle: String, store_dir: Option<String>) -> Result<Option<String>> {
    Ok(store(store_dir)?.original_text(&handle))
}

/// Item `k` (1 = the first) of the main list of a stored JSON original, or of the list at `path` ('$.items').
#[napi]
pub fn item(
    handle: String,
    k: u32,
    field: Option<Vec<String>>,
    path: Option<String>,
    store_dir: Option<String>,
) -> Result<String> {
    let f = field.unwrap_or_default();
    let refs: Vec<&str> = f.iter().map(String::as_str).collect();
    store(store_dir)?
        .item_in(&handle, path.as_deref(), k as usize, &refs)
        .map_err(|e| Error::new(Status::InvalidArg, e))
}

/// Append one call record (`pithio_core::usage::bill`: the provider's usage and the request's make-up, no text) for a
/// request and the provider's reply, both JSON. False when either is not JSON or the file cannot be written.
#[napi(js_name = "recordCall")]
pub fn record_call(
    request: String,
    reply: String,
    client: Option<String>,
    ms: Option<u32>,
    stream: Option<bool>,
    path: Option<String>,
) -> bool {
    let (Ok(req), Ok(rep)) = (serde_json::from_str(&request), serde_json::from_str(&reply)) else { return false };
    let path = path.map(PathBuf::from).unwrap_or_else(bill::log_path);
    let client = client.unwrap_or_else(|| "pithio-node".into());
    let info = bill::CallInfo {
        client: &client,
        status: 200,
        ms: ms.unwrap_or(0) as u64,
        stream: stream.unwrap_or(false),
        betas: "",
    };
    bill::append(&path, &bill::record(&req, &rep, &info)).is_ok()
}
