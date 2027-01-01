//! Native contract templates and their signing spots.

mod draw;
mod fill;
mod html;
mod html_source;
mod line;
mod model;
mod page;
mod parse;
mod picture;
mod problem;
mod read;
mod schema;
mod tabs;
mod values;

pub use draw::{PlacedSpot, Rendered, render, render_draft};
pub use fill::*;
pub use html::{PreviewSettings, html, preview, reflow_tree};
pub use html_source::{
    HtmlDocument, HtmlRecipient, HtmlSettings, HtmlTab, MAX_SOURCE, MarkerTab, REMOVABLE,
    read_html, spot_label_ok,
};
pub use line::RenderError;
pub use model::*;
pub use parse::{document_title, parse};
pub use picture::PictureFormat;
pub use problem::{Code, Problem, Problems};
pub use schema::schema_check;
pub use tabs::RoleId;
pub use values::Values;
