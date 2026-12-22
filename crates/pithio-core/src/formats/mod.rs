//! Formats read and written with Python's exact rules: JSON, CSV, values, numbers, strings, o200k tokens, the tabula codec, web pages and rich-text document trees.

pub mod csv;
pub mod doctree;
pub mod html;
pub mod json;
pub mod num;
pub mod patterns;
pub mod repeats;
pub mod tabula;
pub mod text;
pub mod tokens;
pub mod value;
