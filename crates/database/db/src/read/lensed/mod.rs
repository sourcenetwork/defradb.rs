//! Fetchers that apply lens transforms as documents are read.

pub mod autocommit;
pub mod fetcher;
pub(crate) mod functions;
mod generation_cache;
mod index_prefix;
