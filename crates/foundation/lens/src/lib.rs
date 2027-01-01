//! Lens schema migration support for DefraDB.
//!
//! Lens enables non-destructive schema evolution via WASM transforms.
//! Documents are transformed at query time from old schema versions to new ones.

mod config;
mod doc;
mod engine;
mod error;
mod feed;
mod history;
mod pipeline;
mod shared_state;
mod store;
#[cfg(feature = "wasmtime-runtime")]
mod wasm;

pub use config::{LensConfig, LensModule};
pub use doc::{LensDoc, DELETED_FIELD, DOC_ID_FIELD};
pub use engine::{default_store, default_store_on, UnsupportedTransformStore};
#[cfg(feature = "wasmtime-runtime")]
pub use engine::{EpochTick, PoolTicks, TickGuard, TickSource, Ticking, WasmSandboxConfig};
pub use error::{Error, Result};
pub use feed::{FeedStep, LensFeed};
pub use history::{build_targeted_history, CollectionHistoryLink, TargetedHistoryLink};
pub use pipeline::{transform_to_target, Lens, LensInput};
pub use shared_state::{
    net_shared_state, pipeline_scope, Declared, ModuleScope, PipelineScope, SharedState,
};
pub use store::{
    LensDocResultStream, LensDocStream, MemoryTransformStore, TransformId, TransformStore,
};
#[cfg(feature = "wasmtime-runtime")]
pub use wasm::WasmTransformStore;
