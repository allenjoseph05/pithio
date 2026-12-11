//! Native module of the `pithio` Python package (`pithio._native`): the library API of `pithio_core::api` plus the
//! recovery calls. The typed Python layer is `python/pithio/__init__.py`.

use pithio_core::api::{self, Mode, Options};
use pithio_core::store::Store;
use pithio_core::usage::bill;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::path::PathBuf;

fn options(
    query: Option<String>,
    mode: &str,
    keep: f64,
    min_tokens: usize,
    store: bool,
    store_dir: Option<String>,
) -> PyResult<Options> {
    let mode = match mode {
        "auto" => Mode::Auto,
        "text" => Mode::Text,
        other => return Err(PyValueError::new_err(format!("mode must be 'auto' or 'text', not {other:?}"))),
    };
    if !(keep > 0.0 && keep <= 1.0) {
        return Err(PyValueError::new_err("keep must be in (0, 1]: the share of the text to keep (0.5 is about 2x)"));
    }
    Ok(Options { mode, query, keep, min_tokens, store, store_dir: store_dir.map(PathBuf::from) })
}

fn as_dict<'py>(py: Python<'py>, c: &api::Compressed) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("text", &c.text)?;
    d.set_item("tokens_in", c.tokens_in)?;
    d.set_item("tokens_out", c.tokens_out)?;
    d.set_item("ratio", c.ratio)?;
    d.set_item("method", &c.method)?;
    d.set_item("handle", c.handle.as_deref())?;
    Ok(d)
}

fn store(store_dir: Option<String>) -> PyResult<Store> {
    Store::new(&store_dir.map(PathBuf::from).unwrap_or_else(Store::home))
        .map_err(|e| PyValueError::new_err(format!("cannot open the store: {e}")))
}

#[pyfunction(signature = (text, query=None, mode="auto", keep=0.5, min_tokens=300, store=true, store_dir=None))]
#[allow(clippy::too_many_arguments)]
fn compress<'py>(
    py: Python<'py>,
    text: &str,
    query: Option<String>,
    mode: &str,
    keep: f64,
    min_tokens: usize,
    store: bool,
    store_dir: Option<String>,
) -> PyResult<Bound<'py, PyDict>> {
    let o = options(query, mode, keep, min_tokens, store, store_dir)?;
    let c = py.detach(|| api::compress(text, &o));
    as_dict(py, &c)
}

#[pyfunction(signature = (texts, sources, question, keep=0.5, min_tokens=300, store=true, store_dir=None))]
#[allow(clippy::too_many_arguments)]
fn compress_documents<'py>(
    py: Python<'py>,
    texts: Vec<String>,
    sources: Vec<String>,
    question: String,
    keep: f64,
    min_tokens: usize,
    store: bool,
    store_dir: Option<String>,
) -> PyResult<Bound<'py, PyDict>> {
    if sources.len() != texts.len() {
        return Err(PyValueError::new_err("sources must have one entry per text"));
    }
    let o = options(None, "text", keep, min_tokens, store, store_dir)?;
    let docs: Vec<api::Document> =
        texts.into_iter().zip(sources).map(|(text, source)| api::Document { source, text }).collect();
    let c = py.detach(|| api::compress_documents(&docs, &question, &o));
    as_dict(py, &c)
}

#[pyfunction(signature = (texts, queries=None, mode="auto", keep=0.5, min_tokens=300, store=true, store_dir=None))]
#[allow(clippy::too_many_arguments)]
fn compress_many<'py>(
    py: Python<'py>,
    texts: Vec<String>,
    queries: Option<Vec<Option<String>>>,
    mode: &str,
    keep: f64,
    min_tokens: usize,
    store: bool,
    store_dir: Option<String>,
) -> PyResult<Vec<Bound<'py, PyDict>>> {
    if queries.as_ref().is_some_and(|q| q.len() != texts.len()) {
        return Err(PyValueError::new_err("queries must have one entry per text"));
    }
    let o = options(None, mode, keep, min_tokens, store, store_dir)?;
    let out = py.detach(|| api::compress_many(&texts, queries.as_deref(), &o));
    out.iter().map(|c| as_dict(py, c)).collect()
}

#[pyfunction(signature = (handle, start_line=1, max_lines=200, store_dir=None))]
fn more(
    py: Python<'_>,
    handle: &str,
    start_line: usize,
    max_lines: usize,
    store_dir: Option<String>,
) -> PyResult<Option<String>> {
    let s = store(store_dir)?;
    Ok(py.detach(|| s.get(handle, start_line, max_lines)))
}

#[pyfunction(signature = (handle, text, store_dir=None))]
fn grep(py: Python<'_>, handle: &str, text: &str, store_dir: Option<String>) -> PyResult<String> {
    let s = store(store_dir)?;
    py.detach(|| s.search(handle, text)).map_err(PyValueError::new_err)
}

#[pyfunction(signature = (handle, text, store_dir=None))]
fn about(py: Python<'_>, handle: &str, text: &str, store_dir: Option<String>) -> PyResult<String> {
    let s = store(store_dir)?;
    py.detach(|| s.about(handle, text)).map_err(PyValueError::new_err)
}

#[pyfunction(signature = (handle, sql, store_dir=None))]
fn query(py: Python<'_>, handle: &str, sql: &str, store_dir: Option<String>) -> PyResult<String> {
    let s = store(store_dir)?;
    py.detach(|| s.query(handle, sql)).map_err(PyValueError::new_err)
}

#[pyfunction(signature = (handle, k, field=None, path=None, store_dir=None))]
fn item(
    py: Python<'_>,
    handle: &str,
    k: usize,
    field: Option<Vec<String>>,
    path: Option<String>,
    store_dir: Option<String>,
) -> PyResult<String> {
    let s = store(store_dir)?;
    let f: Vec<String> = field.unwrap_or_default();
    py.detach(|| {
        let refs: Vec<&str> = f.iter().map(String::as_str).collect();
        s.item_in(handle, path.as_deref(), k, &refs)
    })
    .map_err(PyValueError::new_err)
}

#[pyfunction(signature = (handle, store_dir=None))]
fn original(py: Python<'_>, handle: &str, store_dir: Option<String>) -> PyResult<Option<String>> {
    let s = store(store_dir)?;
    Ok(py.detach(|| s.original_text(handle)))
}

#[pyfunction(signature = (request, reply, client="pithio-python", ms=0, stream=false, path=None))]
fn record_call(
    py: Python<'_>,
    request: &str,
    reply: &str,
    client: &str,
    ms: u64,
    stream: bool,
    path: Option<String>,
) -> bool {
    let (Ok(req), Ok(rep)) = (serde_json::from_str(request), serde_json::from_str(reply)) else { return false };
    let path = path.map(PathBuf::from).unwrap_or_else(bill::log_path);
    py.detach(|| {
        let info = bill::CallInfo { client, status: 200, ms, stream, betas: "" };
        bill::append(&path, &bill::record(&req, &rep, &info)).is_ok()
    })
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(compress, module)?)?;
    module.add_function(wrap_pyfunction!(compress_many, module)?)?;
    module.add_function(wrap_pyfunction!(compress_documents, module)?)?;
    module.add_function(wrap_pyfunction!(more, module)?)?;
    module.add_function(wrap_pyfunction!(grep, module)?)?;
    module.add_function(wrap_pyfunction!(about, module)?)?;
    module.add_function(wrap_pyfunction!(query, module)?)?;
    module.add_function(wrap_pyfunction!(item, module)?)?;
    module.add_function(wrap_pyfunction!(original, module)?)?;
    module.add_function(wrap_pyfunction!(record_call, module)?)
}
