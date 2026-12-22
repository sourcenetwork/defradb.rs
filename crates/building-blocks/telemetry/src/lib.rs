//! OpenTelemetry exporter setup for DefraDB.
//!
//! Mirrors Go DefraDB's `internal/telemetry/otel.go`. The `otlp` feature
//! compiles in OTLP/HTTP trace and metric export together with
//! `OtelDedupFilter`; without it the crate is the no-op [`TelemetryHandle`] and
//! the conflict/retry counters alone, and carries no `tracing-subscriber`
//! dependency.
//!
//! Connection-refused log spam from the OTEL SDK is deduped via
//! `OtelDedupFilter` — the Rust equivalent of Go's `sync.Once`-guarded
//! `otel.SetErrorHandler`. The global error handler API was removed from
//! `opentelemetry::global` in v0.27; SDK diagnostics now flow through
//! `tracing` at `target = "opentelemetry"*`, so a `tracing_subscriber`
//! filter is the natural hook.

mod config;
#[cfg(feature = "otlp")]
mod dedup;
mod engine_tickers;
mod handle;
mod metrics;
#[cfg(feature = "otlp")]
mod transport;
#[cfg(feature = "otlp")]
mod util;
mod view_push;
mod view_staged;
mod view_switch;

pub use config::TelemetryConfig;
#[cfg(feature = "otlp")]
pub use dedup::OtelDedupFilter;
pub use engine_tickers::{
    engine_ticker_totals, export_engine_tickers, exported_engine_tickers, EngineTickerExport,
};
pub use handle::TelemetryHandle;
pub use metrics::{
    conflict_metrics_snapshot, import_deferral_forgotten_count, record_embedder_handler_hold,
    record_escaped_conflict, record_import_deferral_forgotten, record_retry_attempt,
    record_retry_exhaustion, record_retry_success, record_storage_background_error,
    record_storage_conflict, record_storage_event, record_vector_merge_error,
    register_vector_memory_budget, storage_background_error_count, storage_event_count,
    vector_merge_error_count, ConflictMetricsSnapshot, EngineRetrySnapshot, RetryLayer,
    RetryLayerSnapshot, StorageEvent, VectorMemoryBudgetSnapshot, VectorMemoryBudgetSource,
};
pub use view_push::{record_view_push_refused, view_push_refusals};
pub use view_staged::{
    record_view_staged_dropped, set_view_staged, view_staged_snapshot, StagedDrop,
    ViewStagedSnapshot,
};
pub use view_switch::{
    record_view_switch_attempt, set_view_switch_pending, view_switch_snapshots, ViewSwitchSnapshot,
};

#[cfg(feature = "otlp")]
mod init;
#[cfg(feature = "otlp")]
pub use init::{init, otel_layer, InitError, Tracer};

#[cfg(feature = "otlp")]
pub use init::InitError as Error;

#[cfg(feature = "otlp")]
pub type Result<T> = std::result::Result<T, Error>;
