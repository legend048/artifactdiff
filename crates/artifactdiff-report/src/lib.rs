//! Terminal, JSON, and safe HTML report renderers for ArtifactDiff.

pub mod html;
pub mod json;
pub mod terminal;

pub use html::{escape_html, render_html};
pub use json::render_json;
pub use terminal::{
    escape_terminal_str, render_terminal, render_terminal_with_options, TerminalOptions,
};
