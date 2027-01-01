//! A file tree kept in a collection: one document is one file or one folder (`defra.tree`).

mod error;
mod moves;
mod name;
mod rows;
mod strays;
mod tree;
mod writer;

pub use error::{Error, Result};
pub use name::{apart, check, steps};
pub use strays::{stray_of, strays, Place, Step, WayUp};
pub use tree::{Content, Entry, FileTree};
pub use writer::FileWriter;
