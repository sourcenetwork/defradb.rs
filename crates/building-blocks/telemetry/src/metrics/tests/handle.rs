use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opentelemetry::metrics::MeterProvider;
use opentelemetry::trace::{Span, Tracer, TracerProvider};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use opentelemetry_sdk::trace::{
    BatchConfigBuilder, BatchSpanProcessor, Sampler, SdkTracerProvider, SpanData, SpanExporter,
};

use super::provider_turn;
use crate::metrics::{install, INSTRUMENTS};
use crate::TelemetryHandle;

#[derive(Debug, Default)]
struct Counts {
    delivered: AtomicU64,
    shutdowns: AtomicU64,
}

#[derive(Clone, Debug, Default)]
struct Recorder(Arc<Counts>);

impl Recorder {
    fn totals(&self) -> (u64, u64) {
        (
            self.0.delivered.load(Ordering::Relaxed),
            self.0.shutdowns.load(Ordering::Relaxed),
        )
    }
}

impl SpanExporter for Recorder {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        for span in batch {
            if span.name == "last-span" {
                self.0.delivered.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        self.0.shutdowns.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

impl PushMetricExporter for Recorder {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        for metric in metrics.scope_metrics().flat_map(|scope| scope.metrics()) {
            if metric.name() != "last-counter" {
                continue;
            }
            let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                continue;
            };
            for point in sum.data_points() {
                self.0.delivered.fetch_add(point.value(), Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        self.0.shutdowns.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn temporality(&self) -> Temporality {
        Temporality::Cumulative
    }
}

#[test]
fn dropping_a_live_handle_delivers_the_last_batch_once() {
    let _turn = provider_turn();
    for explicit in [false, true] {
        let spans = Recorder::default();
        let metrics = Recorder::default();
        // Neither periodic export nor a full batch should deliver the markers.
        let interval = Duration::from_secs(3600);
        let batch = BatchConfigBuilder::default()
            .with_max_queue_size(16)
            .with_max_export_batch_size(8)
            .with_scheduled_delay(interval)
            .build();
        let tracer = SdkTracerProvider::builder()
            .with_sampler(Sampler::AlwaysOn)
            .with_span_processor(
                BatchSpanProcessor::builder(spans.clone())
                    .with_batch_config(batch)
                    .build(),
            )
            .build();
        let meter = SdkMeterProvider::builder()
            .with_reader(
                PeriodicReader::builder(metrics.clone())
                    .with_interval(interval)
                    .build(),
            )
            .build();
        let installation = install(&meter);
        let installed = || {
            INSTRUMENTS
                .get()
                .unwrap()
                .load()
                .iter()
                .any(|(id, _)| *id == installation)
        };
        {
            // Keep both original providers alive so last-reference cleanup cannot pass the test.
            let handle = TelemetryHandle {
                tracer_provider: Some(tracer.clone()),
                meter_provider: Some(meter.clone()),
                metric_installation: Some(installation),
            };
            tracer.tracer("fixture").start("last-span").end();
            meter
                .meter("fixture")
                .u64_counter("last-counter")
                .build()
                .add(7, &[]);
            drop(TelemetryHandle::noop());
            assert!(installed());
            assert_eq!(spans.totals(), (0, 0));
            assert_eq!(metrics.totals(), (0, 0));
            if explicit {
                handle.shutdown();
            }
        }
        assert!(!installed());
        assert_eq!(spans.totals(), (1, 1));
        assert_eq!(metrics.totals(), (7, 1));
    }
}
