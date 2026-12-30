use std::sync::Weak;
use std::time::Duration;

use opentelemetry::Context;
use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::reader::MetricReader;
use opentelemetry_sdk::metrics::{InstrumentKind, Pipeline, SdkMeterProvider, Temporality};
use opentelemetry_sdk::trace::{SdkTracerProvider, Span, SpanData, SpanProcessor};

use super::TelemetryHandle;

// Install only in the provider that should fail. No global provider or exporter.
#[derive(Debug)]
struct RefuseStop;

impl MetricReader for RefuseStop {
    fn register_pipeline(&self, _: Weak<Pipeline>) {}
    fn collect(&self, _: &mut ResourceMetrics) -> OTelSdkResult {
        unreachable!()
    }
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        Err(OTelSdkError::InternalFailure("reader refused".into()))
    }
    fn temporality(&self, _: InstrumentKind) -> Temporality {
        Temporality::Cumulative
    }
}

impl SpanProcessor for RefuseStop {
    fn on_start(&self, _: &mut Span, _: &Context) {
        unreachable!()
    }
    fn on_end(&self, _: SpanData) {
        unreachable!()
    }
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        Err(OTelSdkError::InternalFailure("processor refused".into()))
    }
}

fn diagnostics(mut handle: TelemetryHandle) -> String {
    let mut output = Vec::new();
    handle.shutdown_providers(&mut output);
    String::from_utf8(output).unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.telemetry_shutdown")]
fn provider_failures_are_reported_independently() {
    for (meter_fails, tracer_fails) in [(true, false), (false, true), (true, true), (false, false)]
    {
        let mut meter = SdkMeterProvider::builder();
        let mut tracer = SdkTracerProvider::builder();
        if meter_fails {
            meter = meter.with_reader(RefuseStop);
        }
        if tracer_fails {
            tracer = tracer.with_span_processor(RefuseStop);
        }
        let meter = meter.build();
        let tracer = tracer.build();
        let output = diagnostics(TelemetryHandle {
            meter_provider: Some(meter.clone()),
            tracer_provider: Some(tracer.clone()),
            metric_installation: None,
        });
        // A quiet second provider must have been attempted, not skipped.
        assert!(matches!(
            meter.shutdown(),
            Err(OTelSdkError::AlreadyShutdown)
        ));
        assert!(matches!(
            tracer.shutdown(),
            Err(OTelSdkError::AlreadyShutdown)
        ));
        let mut lines = output.lines();
        for (failed, name, reason) in [
            (meter_fails, "meter", "reader refused"),
            (tracer_fails, "tracer", "processor refused"),
        ] {
            if failed {
                let diagnostic = lines.next().unwrap();
                assert!(
                    diagnostic
                        .starts_with(&format!("warning: OpenTelemetry {name} shutdown failed: ")),
                    "{diagnostic}"
                );
                assert!(diagnostic.contains(reason), "{diagnostic}");
            }
        }
        assert_eq!(lines.next(), None);
    }
}

#[test]
#[mantra_macros::req_test("defra.node.telemetry_shutdown")]
fn repeated_shutdown_is_distinct_from_failure() {
    let meter = SdkMeterProvider::builder().build();
    let tracer = SdkTracerProvider::builder().build();
    meter.shutdown().unwrap();
    tracer.shutdown().unwrap();
    let output = diagnostics(TelemetryHandle {
        meter_provider: Some(meter),
        tracer_provider: Some(tracer),
        metric_installation: None,
    });
    assert_eq!(output, "warning: OpenTelemetry meter was already shut down\nwarning: OpenTelemetry tracer was already shut down\n");
}

#[test]
#[mantra_macros::req_test("defra.node.telemetry_shutdown")]
fn disabled_telemetry_has_no_diagnostics() {
    assert!(diagnostics(TelemetryHandle::noop()).is_empty());
}
