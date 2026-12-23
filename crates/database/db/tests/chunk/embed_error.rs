//! What a model writes into its answer stays out of the status and the log
//! (`defra.chunk.embed.deferred.error_text`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use query::QueryExecutor;
use regolith::sync::SegQueue;

use super::embedding::{run, setup};

const SECRET: &str = "the-writers-secret";
const CHUNKS: &str = "Article__body_chunk";

/// The URL of a model that answers `status` to every request and repeats it.
fn echo(status: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream, status));
        }
    });
    url
}

fn answer(mut stream: TcpStream, status: &str) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
        let header = line.to_ascii_lowercase();
        if let Some(value) = header.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        line.clear();
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(&body);
}

/// A subscriber that keeps every event's text.
struct Log(Arc<SegQueue<String>>);

struct Text(String);

impl tracing::field::Visit for Text {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        // Only what this node says about embeddings: an HTTP client may trace bytes.
        let target = event.metadata().target();
        if ["db", "inputs"].iter().any(|of| target.starts_with(of)) {
            let mut text = Text(String::new());
            event.record(&mut text);
            self.0.push(text.0);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

fn sdl(url: &str) -> String {
    format!(
        r#"type Article {{
            body: String @chunk(maxChars: 64)
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "{url}")
        }}"#
    )
}

/// The status, the drain's error and every log line, for a model that refuses
/// the text and for one that fails, which the service retries.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.error_text")]
fn no_log_holds_what_the_model_wrote() {
    let lines = Arc::new(SegQueue::new());
    tracing::subscriber::set_global_default(Log(Arc::clone(&lines))).unwrap();
    for status in ["400 Bad Request", "500 Internal Server Error"] {
        let done = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                let options =
                    db::DbOptions::default().with_pool(crate::common::worker_io::pool().clone());
                let db = Arc::new(
                    db::DB::with_options(storage::RegolithStore::in_memory().unwrap(), options)
                        .unwrap(),
                );
                db.add_collection(&defra_core::RequestContext::ambient(), &sdl(&echo(status)))
                    .await
                    .unwrap();
                let task = Arc::clone(&db).start_owed_work();
                let runner = super::embedding::runner(&db);
                run(
                    &runner,
                    &format!(
                        r#"mutation {{ add_Article(input: {{body: "{SECRET}"}}) {{ _docID }} }}"#
                    ),
                )
                .await;
                let expected = format!("embedding provider returned {status}");
                let start = std::time::Instant::now();
                loop {
                    let status = db.embedding_status(CHUNKS).await.unwrap();
                    if status.failing > 0 {
                        assert_eq!(status.error.as_deref(), Some(expected.as_str()));
                        break;
                    }
                    assert!(start.elapsed().as_secs() < 20, "{status:?}");
                    workers::sleep(std::time::Duration::from_millis(20))
                        .unwrap()
                        .await;
                }
                let owed = db.owed_work_status().kind(db::chunk::embed::KIND);
                assert_eq!(owed.last_error.as_deref(), Some(expected.as_str()));
                task.abort();
            },
        )
        .unwrap();
        workers::block_on(done).unwrap().unwrap();
    }
    let mut warned = 0;
    while let Some(line) = lines.pop() {
        assert!(!line.contains(SECRET), "{line}");
        warned += usize::from(line.contains("embedding provider returned"));
    }
    assert!(warned >= 2, "both failures were logged");
}

/// The writer of a text that is embedded before the write still gets the
/// whole answer: it is their own text.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.error_text")]
fn a_plain_embedding_still_tells_its_writer_what_the_model_wrote() {
    workers::block_on(async {
        let sdl = format!(
            r#"type Note {{
                title: String
                title_v: [Float32!] @embedding(fields: ["title"], provider: "openai", model: "m", url: "{}")
            }}"#,
            echo("400 Bad Request")
        );
        let (_db, runner) = setup(&sdl).await;

        let response = runner
            .execute(query::QueryRequest::new(format!(
                r#"mutation {{ add_Note(input: {{title: "{SECRET}"}}) {{ _docID }} }}"#
            )))
            .await;

        let errors = format!("{:?}", response.errors);
        assert!(
            errors.contains("embedding provider returned 400 Bad Request: ")
                && errors.contains(SECRET),
            "{errors}"
        );
    })
    .unwrap()
}
