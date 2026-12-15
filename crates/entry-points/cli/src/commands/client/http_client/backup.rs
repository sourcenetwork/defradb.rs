//! Backup HTTP client methods

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::HttpClient;
use crate::error::{Error, Result};

/// Export request body.
#[derive(Serialize)]
struct ExportRequest<'a> {
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    collections: &'a [String],
    #[serde(rename = "includeKeys", skip_serializing_if = "std::ops::Not::not")]
    include_keys: bool,
}

impl HttpClient {
    /// Exports a block backup of `collections` (every collection when
    /// empty) to `file`, streaming the response body to `<file>.temp` and
    /// renaming it once the body ended whole; a failed export leaves no file
    /// at `file` and removes the temporary one.
    ///
    /// The export is as long as the database is big, and the server may go
    /// minutes without sending a byte: it answers once it has checked every
    /// document, and some of its passes over the documents write little. So
    /// no time limit holds the export past the connect timeout; TCP keepalive
    /// ends it if the server is gone. An export is sent once: it is never
    /// retried, whatever the server answers, since a retry would check every
    /// document again.
    pub async fn backup_export(
        &self,
        file: &Path,
        collections: &[String],
        include_keys: bool,
    ) -> Result<()> {
        let url = format!("{}/api/v0/backup/export", self.base_url);
        let body = serde_json::to_string(&ExportRequest {
            collections,
            include_keys,
        })?;
        let answer = self
            .send_with_retries_on(&self.streaming, "POST", &url, Some(&body), 0, false, false)
            .await?;
        if !answer.status().is_success() {
            return Err(Self::extract_error(answer).await);
        }
        let temp = temp_path(file);
        let written = write_body(answer.response, &temp).await;
        let renamed = match written {
            Ok(()) => nuclei::fs::rename(&temp, file)
                .await
                .map_err(|source| Error::CreateFile {
                    path: file.to_path_buf(),
                    source,
                }),
            Err(error) => Err(error),
        };
        if renamed.is_err() {
            let _ = nuclei::fs::remove_file(&temp).await;
        }
        renamed
    }

    pub async fn backup_import(&self, data: &str) -> Result<()> {
        let url = format!("{}/api/v0/backup/import", self.base_url);
        self.request_void("POST", &url, Some(data)).await
    }
}

/// `<file>.temp`.
fn temp_path(file: &Path) -> PathBuf {
    let mut temp = file.as_os_str().to_owned();
    temp.push(".temp");
    PathBuf::from(temp)
}

/// Writes the body of `response` to `path` as it arrives.
async fn write_body(mut response: net::http::Response, path: &Path) -> Result<()> {
    let create = |source| Error::CreateFile {
        path: path.to_path_buf(),
        source,
    };
    let file = nuclei::Handle::<std::fs::File>::create(path)
        .await
        .map_err(create)?;
    let mut offset = 0u64;
    while let Some(chunk) = response.chunk().await? {
        file.write_all_at(&chunk, offset).await.map_err(create)?;
        offset += chunk.len() as u64;
    }
    file.sync_all().await.map_err(create)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use axum::body::{Body, Bytes};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;
    use futures::stream::{self, StreamExt};

    use super::*;

    /// How the test server's export answers.
    #[derive(Clone)]
    enum Export {
        /// `first ` and `second`, then the end.
        Whole,
        /// `first `, then a failure that cuts the body off.
        Cut,
        /// A 503, which any other request would retry, counting each.
        Unavailable(Arc<AtomicUsize>),
    }

    async fn answer(export: Export) -> axum::response::Response {
        let pieces = stream::iter([
            Ok::<_, std::io::Error>(Bytes::from_static(b"first ")),
            Ok(Bytes::from_static(b"second")),
        ]);
        let body = match export {
            Export::Whole => Body::from_stream(pieces),
            Export::Cut => Body::from_stream(pieces.take(1).chain(stream::once(async {
                Err(std::io::Error::other("the export failed"))
            }))),
            Export::Unavailable(asked) => {
                asked.fetch_add(1, Ordering::SeqCst);
                return (StatusCode::SERVICE_UNAVAILABLE, "try later").into_response();
            }
        };
        body.into_response()
    }

    async fn server(export: Export) -> (String, nuclei::Task<()>) {
        let router = Router::new()
            .route("/api/v0/version", get(|| async { "{}" }))
            .route(
                "/api/v0/backup/export",
                post(move || answer(export.clone())),
            );
        let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.get_ref().local_addr().unwrap());
        let task = nuclei::spawn(async move {
            net::server::serve(listener, None, router, edge::testing::edge())
                .await
                .unwrap();
        });
        (base_url, task)
    }

    fn client(base_url: &str, limit: Duration) -> HttpClient {
        let edge = edge::testing::edge();
        HttpClient::new(base_url, &edge)
            .unwrap()
            .with_limit(&edge, limit)
    }

    /// An export is not held to the whole-request limit every other request
    /// is: with that limit at zero, an ordinary request on the same client
    /// times out, and the export still streams its whole body to the file.
    #[nuclei::test]
    async fn an_export_streams_past_the_whole_request_limit() {
        let (base_url, _server) = server(Export::Whole).await;
        let client = client(&base_url, Duration::ZERO);

        let ordinary = client
            .send_with_retries(
                "GET",
                &format!("{base_url}/api/v0/version"),
                None,
                0,
                false,
                false,
            )
            .await;
        assert!(
            matches!(&ordinary, Err(Error::HttpRequest(error)) if error.is_timeout()),
            "an ordinary request is held to the limit"
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.car");
        client.backup_export(&file, &[], false).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"first second");
    }

    /// A body cut off after its first bytes fails the export, and neither
    /// the file nor its temporary one is left.
    #[nuclei::test]
    async fn an_export_cut_off_after_its_first_byte_leaves_no_file() {
        let (base_url, _server) = server(Export::Cut).await;
        let client = client(&base_url, Duration::from_secs(30));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.car");
        assert!(client.backup_export(&file, &[], false).await.is_err());
        assert!(!file.exists());
        assert!(!temp_path(&file).exists());
    }

    /// An export is sent once, even on an answer any other request retries.
    #[nuclei::test]
    async fn an_export_is_never_retried() {
        let asked = Arc::new(AtomicUsize::new(0));
        let (base_url, _server) = server(Export::Unavailable(asked.clone())).await;
        let client = client(&base_url, Duration::from_secs(30));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.car");
        assert!(client.backup_export(&file, &[], false).await.is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(!file.exists());
    }
}
