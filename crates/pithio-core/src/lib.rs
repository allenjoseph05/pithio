//! pithio engine: detects the shape of a tool output, shortens it with the handler for that shape, stores the
//! original for recovery and says in a note what was removed. Output is deterministic and never larger than the input.

pub mod api;
pub mod audit;
pub mod bill;
pub mod bm25;
pub mod cfgframe;
pub mod cmdout;
pub mod codeview;
pub mod detect;
pub mod fields;
pub mod frame;
pub mod doctree;
pub mod embed;
pub mod hook;
pub mod html;
pub mod meter;
pub mod pipeline;
pub mod prose;
pub mod query;
pub mod rerun;
pub mod csv;
pub mod json;
pub mod num;
pub mod text;
pub mod value;
pub mod safety;
pub mod search;
pub mod shape;
pub mod structure;
pub mod store;
pub mod tabula;
pub mod tokens;

/// Compress one tool result with the engine defaults. If recovery storage or
/// the handler fails, callers can still deliver the original to their reader.
pub fn compress(text: &str, focus: Option<&str>) -> String {
    let settings = pipeline::Settings::default();
    if text.len() < settings.min_tokens {
        return text.to_owned();
    }
    let Ok(store) = store::Store::new(&store::Store::home()) else {
        return text.to_owned();
    };
    match pipeline::process(text, &store, &settings, focus) {
        Ok(result) => result.text,
        Err(_) => text.to_owned(),
    }
}

/// Resolve the recovery note emitted by the engine using the CLI's line paging.
pub fn pithio_more(handle: &str, start_line: u32, max_lines: u32) -> Option<String> {
    let store = store::Store::new(&store::Store::home()).ok()?;
    store.get(handle, start_line as usize, max_lines as usize)
}
