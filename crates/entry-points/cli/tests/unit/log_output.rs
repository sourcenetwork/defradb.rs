use std::fs::File;

use super::*;

#[test]
#[mantra_macros::req_test("defra.cli.log_delivery")]
fn failed_log_writes_report_once_without_changing_the_result() {
    for output in [LogOutput::Stdout, LogOutput::Stderr] {
        for format in [LogFormat::Text, LogFormat::Json] {
            let config = LogConfig {
                output,
                format,
                ..LogConfig::default()
            };
            for broken in [false, true] {
                let file = tempfile::NamedTempFile::new().unwrap();
                let sink = if broken {
                    File::open(file.path()).unwrap()
                } else {
                    file.reopen().unwrap()
                };
                let failed = Arc::new(AtomicBool::new(false));
                let layer = log_layer(&config, sink, failed.clone());
                let subscriber = tracing_subscriber::registry().with(layer);
                let handle = LoggingHandle::new(telemetry::TelemetryHandle::noop(), output, failed);
                tracing::subscriber::with_default(subscriber, || {
                    tracing::warn!("first event");
                    tracing::warn!("second event");
                });
                let text = std::fs::read_to_string(file.path()).unwrap();
                assert_eq!(
                    handle.finish(),
                    broken.then_some(output),
                    "{format} to {output}"
                );
                if broken {
                    assert!(text.is_empty());
                } else {
                    assert!(text.contains("first event") && text.contains("second event"));
                }
            }
        }
    }
}
