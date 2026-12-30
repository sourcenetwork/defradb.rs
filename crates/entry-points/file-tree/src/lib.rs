//! A file tree kept in a collection: one document is one file or one folder (`defra.tree`).

mod error;
mod name;
mod strays;

pub use error::{Error, Result};
pub use name::{apart, check, steps};
pub use strays::{stray_of, strays, Place, Step, WayUp};
