//! Terminal and JSON report renderers for ArtifactDiff.

pub mod json;
pub mod terminal;

pub use json::render_json;
pub use terminal::{escape_terminal_str, render_terminal};
