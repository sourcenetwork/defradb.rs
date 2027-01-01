//! Views: which views a refresh rebuilds, the query that fills a stored view,
//! and the stored output itself, written and read a page at a time.
//!
//! `db` and `p2p` call into this crate; it holds no runtime and no network
//! code. The planner in `query` reads a stored view through
//! [`query::fetcher::ViewCacheStream`], which [`CacheStream`] implements.

mod build;
mod cache;
pub mod eligibility;
mod error;
pub mod generation;
pub mod grouping;
mod position_read;
pub mod queue;
mod reach;
pub mod role;
mod selection;
pub mod single;
pub mod switch_status;
pub mod switch_wait;
pub mod sync;
mod targets;
pub mod tree;

pub use build::{run_view_query, run_view_query_by_source};
pub use cache::{replace_cache_rows, replace_single_groups, CacheStream};
pub use error::{abandoned_since, AbandonReason, Error, Result};
pub use selection::{cache_selection, check_blob_members_named};
pub use targets::{is_refreshable_view, refresh_targets};
