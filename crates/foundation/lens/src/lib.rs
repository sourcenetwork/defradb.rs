//! Lens schema migration support for DefraDB.
//!
//! Lens enables non-destructive schema evolution via WASM transforms.
//! Documents are transformed at query time from old schema versions to new ones.

mod config;
#[cfg(feature = "wasmtime-runtime")]
mod cutter;
mod cutters;
mod doc;
mod engine;
mod error;
mod feed;
mod history;
mod pipeline;
mod store;
#[cfg(feature = "wasmtime-runtime")]
mod wasm;

pub use config::{LensConfig, LensModule};
#[cfg(feature = "wasmtime-runtime")]
pub use cutter::{CompiledCutter, CutterRuntime};
pub use cutters::{module_hash, CutterId, CutterRegistry, RegisteredCutter};
pub use doc::{LensDoc, DELETED_FIELD, DOC_ID_FIELD};
pub use engine::{default_store, default_store_on, UnsupportedTransformStore};
#[cfg(feature = "wasmtime-runtime")]
pub use engine::{EpochTick, PoolTicks, TickGuard, TickSource, Ticking, WasmSandboxConfig};
pub use error::{Error, Result};
pub use feed::{FeedStep, LensFeed};
pub use history::{build_targeted_history, CollectionHistoryLink, TargetedHistoryLink};
pub use pipeline::{transform_to_target, Lens, LensInput};
pub use store::{
    LensDocResultStream, LensDocStream, MemoryTransformStore, TransformId, TransformStore,
};
#[cfg(feature = "wasmtime-runtime")]
pub use wasm::WasmTransformStore;
