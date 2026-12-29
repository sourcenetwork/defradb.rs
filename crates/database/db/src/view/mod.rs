//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

pub(crate) mod activation;
pub(crate) mod builds;
#[cfg(test)]
mod cache_replace;
mod client;
mod lens_scope;
mod member_heads;
pub(crate) mod ops;
mod output;
mod paged;
pub(crate) mod sweep;

pub use client::ViewError;
pub use pull::{LocalTree, PulledView};
pub use push::{PushArrival, ViewVersionSender, WrittenVersions};
pub use staging::TakenVersion;
pub use switch_run::{RunningSwitch, ViewSwitchDriver};
