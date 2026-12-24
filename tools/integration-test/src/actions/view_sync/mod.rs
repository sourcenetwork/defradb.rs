//! The steps view sync scenarios take: a view-only peer, adding a view to
//! sync, pulling it, and waiting on its listing, its builds and its push
//! refusals.

mod add_to_sync;
mod build;
mod children;
mod listing;
mod poll;
mod push_refused;
mod receive;
mod refusal;
mod status;
mod sync;

pub use add_to_sync::AddViewToSync;
pub use build::{ViewBuildStatus, WaitForViewBuild};
pub use listing::ListViews;
pub use push_refused::ExpectViewPushRefused;
pub use receive::ReceiveView;
pub use refusal::{eligible_sync, ViewGrouping, ViewPushRefusal, ViewSyncRefusal};
pub use status::{field as view_status_field, ExpectViewStatus};
pub use sync::SyncView;
