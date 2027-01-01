//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

pub(crate) mod activation;
pub(crate) mod builds;
#[cfg(test)]
mod cache_replace;
mod client;
mod lens_scope;
mod listing;
mod member_heads;
pub(crate) mod ops;
mod output;
mod paged;
mod pull;
mod push;
mod staging;
pub(crate) mod sweep;
mod switch;
mod switch_run;
mod sync_eligibility;
pub(crate) use sync_eligibility::KeptCatalogue;

pub use client::ViewError;
pub use listing::{ViewListing, ViewStatus};
pub use pull::{LocalTree, PulledView, ViewPullPage};
pub use push::{PushArrival, ViewVersionSender, WrittenVersions};
pub use staging::TakenVersion;
pub use switch_run::{RunningSwitch, ViewSwitchDriver};
