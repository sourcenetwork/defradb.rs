//! Logging initialization

mod filter;
mod writer;

#[cfg(test)]
#[path = "../../tests/unit/log_output.rs"]
mod log_output;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tracing_subscriber::fmt::{self, format::FmtSpan, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
#[cfg(feature = "profiling")]
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, Registry};

#[cfg(feature = "profiling")]
use std::fs::File;
#[cfg(feature = "profiling")]
use std::path::PathBuf;
#[cfg(feature = "profiling")]
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(feature = "profiling")]
use tracing_chrome::{ChromeLayerBuilder, FlushGuard};

use crate::config::{Config, LogConfig, LogFormat, LogOutput};
use crate::error::{Error, Result};

/// Build the OTLP bridge layer paired with a fresh dedup filter, for a given
/// inner-subscriber type `S`. Generic over `S` because the registry's type
/// differs between the profiling (fmt + chrome) and non-profiling (fmt only)
/// branches — a plain `let` binding would fix `S` at first use and fail at
/// the second, which is why this is a function rather than a hoisted local.
/// Returns `None` when no tracer was configured (telemetry off/failed).
#[cfg(feature = "otel")]
fn otel_dedup_layer<S>(tracer: Option<telemetry::Tracer>) -> Option<impl Layer<S>>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    tracer.map(|t| telemetry::otel_layer(t).with_filter(telemetry::OtelDedupFilter::new()))
}

pub struct LoggingHandle {
    #[cfg(feature = "profiling")]
    profiling: Option<ProfilingTrace>,
    telemetry: telemetry::TelemetryHandle,
    output: LogOutput,
    failed: Arc<AtomicBool>,
}

#[cfg(feature = "profiling")]
struct ProfilingTrace {
    path: PathBuf,
    guard: FlushGuard,
}

impl LoggingHandle {
    fn new(
        telemetry: telemetry::TelemetryHandle,
        output: LogOutput,
        failed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            #[cfg(feature = "profiling")]
            profiling: None,
            telemetry,
            output,
            failed,
        }
    }

    /// Shut down the providers and return the affected stream if logging lost events.
    pub fn finish(self) -> Option<LogOutput> {
        #[cfg(feature = "profiling")]
        if let Some(profiling) = self.profiling {
            let path = profiling.path;
            drop(profiling.guard);
            eprintln!("Chrome trace written to {}", path.display());
        }
        self.telemetry.shutdown();
        self.failed.load(Ordering::Relaxed).then_some(self.output)
    }
}

/// Initialize logging based on configuration.
///
/// `enable_telemetry` gates the OTLP exporter independently of logging: only
/// the `start` command sets it, matching Go (which configures telemetry only
/// in `cli/start.go`). Ephemeral commands like `version` / `client` keep the
/// fmt subscriber but never spin up the exporter thread or pay its shutdown
/// cost. The exporter runs on `edge`.
pub fn init(
    config: &Config,
    edge: &edge::Edge,
    enable_profiling: bool,
    enable_telemetry: bool,
) -> Result<LoggingHandle> {
    let rust_log = std::env::var("RUST_LOG").ok();
    let targets = match rust_log.as_deref().map(filter::parse_rust_log) {
        Some(Ok(targets)) => targets,
        Some(Err(err)) => {
            eprintln!(
                "warning: {err}; falling back to --log-level {}",
                config.log.level
            );
            filter::default_targets(config.log.level)
        }
        None => filter::default_targets(config.log.level),
    };

    let targets = filter::apply_overrides(targets, &config.log.overrides)
        .map_err(|err| Error::InvalidConfig(err.to_string()))?;

    let failed = Arc::new(AtomicBool::new(false));
    let fmt_layer = match config.log.output {
        LogOutput::Stdout => log_layer(&config.log, std::io::stdout, failed.clone()),
        LogOutput::Stderr => log_layer(&config.log, std::io::stderr, failed.clone()),
    };

    init_subscriber(
        targets,
        fmt_layer,
        failed,
        enable_profiling,
        enable_telemetry,
        config,
        edge,
    )
}

fn log_layer<W>(
    config: &LogConfig,
    sink: W,
    failed: Arc<AtomicBool>,
) -> Box<dyn Layer<Registry> + Send + Sync>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let builder = fmt::layer()
        .with_writer(writer::Tracked { sink, failed })
        .with_target(true)
        .with_thread_ids(false)
        .with_thread_names(false)
        .with_file(config.source)
        .with_line_number(config.source)
        .with_ansi(!config.color_disabled);

    let builder = if config.stacktrace {
        builder.with_span_events(FmtSpan::CLOSE)
    } else {
        builder.with_span_events(FmtSpan::NONE)
    };

    match config.format {
        LogFormat::Json => builder.json().boxed(),
        LogFormat::Text => builder.boxed(),
    }
}

fn init_subscriber(
    filter: tracing_subscriber::filter::Targets,
    fmt_layer: Box<dyn Layer<Registry> + Send + Sync>,
    failed: Arc<AtomicBool>,
    enable_profiling: bool,
    enable_telemetry: bool,
    config: &Config,
    edge: &edge::Edge,
) -> Result<LoggingHandle> {
    #[cfg(not(feature = "profiling"))]
    if enable_profiling {
        return Err(Error::LoggingInit(
            "profiling support requires building the CLI with `--features profiling`".into(),
        ));
    }

    // Telemetry init. Mirrors Go's default-on behavior: when compiled with
    // `--features otel`, the exporter is active for the `start` command
    // (enable_telemetry) unless `--no-telemetry` / `DEFRA_NO_TELEMETRY` /
    // `telemetry_disabled` opts out. If exporter construction fails (e.g.
    // malformed env var), we log and continue with no telemetry — matches
    // Go's `log.ErrorContextE` + continue path.
    #[cfg(feature = "otel")]
    let (telemetry_handle, tracer) = if config.telemetry_disabled || !enable_telemetry {
        (telemetry::TelemetryHandle::noop(), None)
    } else {
        // service.version is the line `defradb version` prints
        // (`defradb <ver> (<commit8> <date>) built with ...`), so OTLP
        // receivers grouping on service.version see the same shape Go emits,
        // not the telemetry crate's bare semver.
        let telemetry_config =
            telemetry::TelemetryConfig::new("DefraDB", defra_version::VersionInfo::new().short());
        match telemetry::init(telemetry_config, edge.clone()) {
            Ok((handle, tracer)) => (handle, Some(tracer)),
            Err(err) => {
                eprintln!(
                    "warning: failed to configure OpenTelemetry, continuing without telemetry: {err}"
                );
                (telemetry::TelemetryHandle::noop(), None)
            }
        }
    };

    #[cfg(not(feature = "otel"))]
    let telemetry_handle = {
        let _ = (enable_telemetry, edge); // unused when otel is off
        telemetry::TelemetryHandle::noop()
    };

    let handle = LoggingHandle::new(telemetry_handle, config.log.output, failed);

    // Suppress exporter-unreachable spam on every layer that ingests OTel
    // events. The filter is stateless and the one-shot operator hint it
    // emits is guarded by a process-global latch, so attaching a fresh
    // instance to each layer is fine — the hint still appears exactly once
    // across all of them.
    #[cfg(feature = "otel")]
    let fmt_layer = fmt_layer.with_filter(telemetry::OtelDedupFilter::new());

    #[cfg(feature = "profiling")]
    if enable_profiling {
        let (chrome_layer, profiling) = build_chrome_layer()?;
        #[cfg(feature = "otel")]
        let chrome_layer = chrome_layer.with_filter(telemetry::OtelDedupFilter::new());
        let registry = tracing_subscriber::registry()
            .with(fmt_layer)
            .with(chrome_layer);
        #[cfg(feature = "otel")]
        let registry = registry.with(otel_dedup_layer(tracer));
        registry
            .with(filter)
            .try_init()
            .map_err(|error| Error::LoggingInit(error.to_string()))?;
        return Ok(LoggingHandle {
            profiling: Some(profiling),
            ..handle
        });
    }

    let registry = tracing_subscriber::registry().with(fmt_layer);
    #[cfg(feature = "otel")]
    let registry = registry.with(otel_dedup_layer(tracer));
    registry
        .with(filter)
        .try_init()
        .map_err(|error| Error::LoggingInit(error.to_string()))?;

    Ok(handle)
}

#[cfg(feature = "profiling")]
fn build_chrome_layer<S>() -> Result<(tracing_chrome::ChromeLayer<S>, ProfilingTrace)>
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
{
    let path = trace_output_path()?;
    let file = File::create(&path).map_err(|error| {
        Error::LoggingInit(format!(
            "failed to create profiling trace file {}: {}",
            path.display(),
            error
        ))
    })?;
    let (layer, guard) = ChromeLayerBuilder::new()
        .writer(file)
        .include_args(true)
        .build();

    Ok((layer, ProfilingTrace { path, guard }))
}

#[cfg(feature = "profiling")]
fn trace_output_path() -> Result<PathBuf> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Error::LoggingInit(format!("failed to read system time: {}", error)))?
        .as_millis();

    Ok(std::env::current_dir()
        .map_err(Error::Io)?
        .join(format!("defra-trace-{}.json", timestamp)))
}
