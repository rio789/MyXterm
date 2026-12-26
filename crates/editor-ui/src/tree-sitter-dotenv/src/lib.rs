//! Rust binding for the vendored upstream dotenv grammar.

use tree_sitter_language::LanguageFn;

extern "C" {
    fn tree_sitter_dotenv() -> *const ();
}

pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_dotenv) };
