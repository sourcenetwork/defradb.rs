//! Backup HTTP client methods

use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::future::{select, Either};
use futures::stream::{self, Stream};
use futures::StreamExt as _;
use serde::Serialize;

use super::{Answer, HttpClient};
use crate::error::{Error, Result};

/// How many bytes of the file one piece of an import's upload holds.
const IMPORT_CHUNK: usize = 1 << 20;

/// How long an import's upload may go without the server taking the next
/// piece of the file, or answering once it took the last, before the CLI
/// gives up on it.
const IMPORT_IDLE_SECS: u64 = 120;

/// Export request body.
#[derive(Serialize)]
struct ExportRequest<'a> {
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    collections: &'a [String],
    #[serde(rename = "includeKeys", skip_serializing_if = "std::ops::Not::not")]
    include_keys: bool,
}

impl HttpClient {
    /// Backs the node's store up into its backup directory, and its
    /// description. A backup takes as long as the store calls for, so the
    /// request is sent on the client no whole-request limit holds, once: a
    /// retry would copy the store again (`defra.backup.store.create`).
    pub async fn store_backup_create(&self) -> Result<db::backup::ListedStoreBackup> {
        let url = format!("{}/api/v1/storage/backups", self.base_url);
        self.store_backup(&url, None).await?.json().await
    }

    /// Deletes every store backup but the `keep` newest, sent as a create
    /// is.
    pub async fn store_backup_purge(&self, keep: usize) -> Result<()> {
        let url = format!("{}/api/v1/storage/backups/purge", self.base_url);
        let body = serde_json::json!({ "keep": keep }).to_string();
        self.store_backup(&url, Some(&body)).await.map(drop)
    }

    /// A store backup's POST to `url`, answered with success.
    async fn store_backup(&self, url: &str, body: Option<&str>) -> Result<Answer> {
        let answer = self
            .send_with_retries_on(&self.streaming, "POST", url, body, 0, true, false)
            .await?;
        if !answer.status().is_success() {
            return Err(Self::extract_error(answer).await);
        }
        Ok(answer)
    }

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
        parents: &[PathBuf],
        cipher: Option<&db::backup::Cipher>,
        identities: Option<&db::backup::Identities>,
    ) -> Result<()> {
        let url = format!("{}/api/v0/backup/export", self.base_url);
        let request = ExportRequest {
            collections,
            include_keys,
        };
        let answer = match parents.is_empty() {
            true => {
                let body = serde_json::to_string(&request)?;
                self.send_with_retries_on(
                    &self.streaming,
                    "POST",
                    &url,
                    Some(&body),
                    0,
                    false,
                    false,
                )
                .await?
            }
            false => {
                // The chain's headers, then its entries, as the node reads
                // them (`defra.backup.car.incremental`), spooled and sent a
                // piece at a time: the chain is never held whole.
                let spool = chain_body(&request, parents, identities).await?;
                let length = spool
                    .file()
                    .metadata()
                    .await
                    .map_err(|source| {
                        Error::CheckFailed(format!(
                            "failed to read the chain body's spool: {source}"
                        ))
                    })?
                    .len();
                let sent = self
                    .add_auth_header(self.streaming.post(&url))
                    .header("Content-Type", CHAIN_CONTENT_TYPE)
                    .header("Content-Length", length.to_string())
                    .body_stream(pieces(spool.into_file(), "chain body's spool".to_owned()))
                    .send()
                    .await
                    .map_err(|error| Self::send_error(false, error))?;
                Answer {
                    response: sent,
                    commits: false,
                }
            }
        };
        if !answer.status().is_success() {
            return Err(Self::extract_error(answer).await);
        }
        let temp = temp_path(file);
        // The node streams plaintext and the file is encrypted where it is
        // written (`defra.backup.car.encrypt`): the response body is
        // encrypted as it arrives, so the plaintext never reaches the disk.
        let written = match cipher {
            Some(cipher) => write_encrypted(answer.response, &temp, cipher).await,
            None => write_body(answer.response, &temp).await,
        };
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

    /// Imports the block backup in `file`, streaming it as the request body
    /// a piece at a time with its length declared, so a server with a
    /// `max_backup_size` refuses a larger one before it restores anything.
    ///
    /// An import takes as long as the backup is big, so no whole-request
    /// limit holds it past the connect timeout. It fails once the server
    /// takes nothing for two minutes: a server that stops reading the file
    /// is stuck, and TCP keepalive would not notice. An import is sent once:
    /// it is never retried, since the file is not held to send again. The
    /// answer is the recorded import's report
    /// (`defra.backup.car.import.access_control`).
    pub async fn backup_import(
        &self,
        file: &Path,
        identities: Option<db::backup::Identities>,
        chain: bool,
    ) -> Result<db::backup::ImportReport> {
        // What the file is decides how it is sent, before its first section is
        // read (`defra.backup.car.encrypt`). A file of a chain may mix
        // encryption with its siblings, so a chain member is read with the
        // key they need; a lone file with a key it does not need is refused.
        let head = head(file).await?;
        let reading = match chain {
            true => db::backup::choose_chain(&head, identities),
            false => db::backup::choose(&head, identities),
        }?;
        match reading {
            db::backup::Reading::Plaintext => {
                self.upload(file, Duration::from_secs(IMPORT_IDLE_SECS))
                    .await
            }
            db::backup::Reading::Encrypted(identities) => {
                // The node takes a plaintext file and never sees a key: the
                // file is decrypted here as its plaintext is sent, never
                // written to the disk. Its length is read first, a pass of its
                // own, since the import declares it for a `max_backup_size`
                // node.
                self.upload_decrypted(file, identities, Duration::from_secs(IMPORT_IDLE_SECS))
                    .await
            }
        }
    }

    /// Uploads the plaintext backup at `file`, given up after `idle` without
    /// progress.
    async fn upload(&self, file: &Path, idle: Duration) -> Result<db::backup::ImportReport> {
        let open = |source| Error::OpenFile {
            path: file.to_path_buf(),
            source,
        };
        let handle = nuclei::Handle::<std::fs::File>::open(file)
            .await
            .map_err(open)?;
        let length = handle.metadata().await.map_err(open)?.len();
        let body = pieces(handle, file.display().to_string());
        self.send_import(file, length, body, idle).await
    }

    /// Uploads the plaintext of the encrypted backup at `file`, decrypted as
    /// it is sent, given up after `idle` without progress
    /// (`defra.backup.car.encrypt`): the node takes a plaintext file and never
    /// sees a key, and no plaintext of the backup is written to the disk.
    async fn upload_decrypted(
        &self,
        file: &Path,
        identities: db::backup::Identities,
        idle: Duration,
    ) -> Result<db::backup::ImportReport> {
        // The import declares its plaintext length, which a `max_backup_size`
        // node bounds it by. The decryption runs once: age learns the length
        // from the file's last chunk, and the same reader then sends the whole
        // plaintext, so a passphrase is derived once and the ciphertext walked
        // once.
        let mut plain = db::backup::decrypt(None, file.to_path_buf(), identities);
        let length = plain.length().await?;
        let body = decrypted_pieces(plain);
        self.send_import(file, length, body, idle).await
    }

    /// Sends the import of `file`'s `body`, `length` plaintext bytes, given up
    /// after `idle` without progress: the recorded import's report.
    async fn send_import<S>(
        &self,
        file: &Path,
        length: u64,
        body: S,
        idle: Duration,
    ) -> Result<db::backup::ImportReport>
    where
        S: Stream<Item = std::io::Result<Bytes>> + Send + 'static,
    {
        let url = format!("{}/api/v0/backup/import", self.base_url);
        if self.verbose {
            eprintln!(">>> POST {url}");
            eprintln!(">>> Body: {} ({length} bytes)", file.display());
        }

        let progress = Arc::new(Progress::new());
        let progress_body = progress.clone();
        let request = self
            .add_auth_header(self.streaming.post(&url))
            .header("Content-Type", "application/vnd.ipld.car+zstd")
            .header("Content-Length", length.to_string())
            .body_stream(body.inspect(move |_| progress_body.moved()));
        let sent = match select(pin!(request.send()), pin!(progress.stalled(idle))).await {
            Either::Left((sent, _)) => sent,
            Either::Right(((), _)) => {
                return Err(Error::ImportStalled {
                    seconds: idle.as_secs(),
                })
            }
        };
        let response = sent.map_err(|error| Self::send_error(true, error))?;
        if self.verbose {
            eprintln!("<<< HTTP {}", response.status());
        }
        if !response.status().is_success() {
            return Err(Self::extract_error(Answer {
                response,
                commits: true,
            })
            .await);
        }
        // The import is recorded once the server answers 200: a report cut
        // off on its way back is a lost answer, not a refusal.
        response
            .json()
            .await
            .map_err(|error| Self::body_error(true, error))
    }
}

/// When an upload last moved: the server took a piece of it.
struct Progress {
    start: Instant,
    /// Milliseconds from `start` to the last move.
    last: AtomicU64,
}

impl Progress {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            last: AtomicU64::new(0),
        }
    }

    fn moved(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        self.last.store(now, Ordering::Relaxed);
    }

    /// Ends once the upload has not moved for `idle`.
    async fn stalled(&self, idle: Duration) {
        loop {
            let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
            let still = self.start.elapsed().saturating_sub(last);
            if still >= idle {
                return;
            }
            nuclei::time::sleep(idle - still).await;
        }
    }
}

/// `file`, which `name` names, a piece at a time, as the request body asks for
/// the next one.
fn pieces(
    file: nuclei::Handle<std::fs::File>,
    name: String,
) -> impl Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    stream::unfold(Some((file, 0u64)), move |state| {
        let name = name.clone();
        async move {
            let (file, offset) = state?;
            let (read, piece) = file
                .read_at_owned(Vec::with_capacity(IMPORT_CHUNK), offset)
                .await;
            match read {
                Ok(0) => None,
                Ok(read) => Some((Ok(Bytes::from(piece)), Some((file, offset + read as u64)))),
                Err(error) => Some((
                    Err(std::io::Error::new(
                        error.kind(),
                        format!("failed to read {name}: {error}"),
                    )),
                    None,
                )),
            }
        }
    })
}

/// The content type of a chain's export request body
/// (`defra.backup.car.incremental`).
const CHAIN_CONTENT_TYPE: &str = "application/vnd.defradb.backup-chain";

/// Spools an incremental export's request body: its request frame and the
/// parent chain's headers, then each parent's entries, on disk so a large
/// chain is never held whole. The spool is removed once it is dropped.
async fn chain_body(
    request: &ExportRequest<'_>,
    parents: &[PathBuf],
    identifiers: Option<&db::backup::Identities>,
) -> Result<db::backup::ChainSpool> {
    let corrupt = |error: db::Error| Error::CheckFailedDb(error);
    let mut spool = db::backup::ChainSpool::temp().await.map_err(corrupt)?;
    // Open each file once: its checked header and the entries framed below
    // come from the same handle, so replacing a path after the check cannot
    // send a different parent (`defra.backup.car.incremental.parent`).
    let chain = db::backup::read_chain(parents, identifiers, None)
        .await
        .map_err(corrupt)?;
    let chain_request = db::backup::ChainRequest {
        request: serde_json::to_value(request)?,
        parents: chain
            .headers
            .iter()
            .map(db::backup::ParentHeader::from)
            .collect(),
    };
    db::backup::write_request(&mut spool, &serde_json::to_vec(&chain_request)?)
        .await
        .map_err(corrupt)?;
    // Each file's entries are sent apart, so a document's state is the last
    // entry for it along them (`defra.backup.car.incremental.contents`).
    for source in &chain.sources {
        db::backup::write_source(source.as_ref(), &mut spool)
            .await
            .map_err(corrupt)?;
    }
    // The body's end: a body that stops before it is cut short, and refused.
    db::backup::write_end(&mut spool).await.map_err(corrupt)?;
    Ok(spool)
}

/// `<file>.temp`.
fn temp_path(file: &Path) -> PathBuf {
    let mut temp = file.as_os_str().to_owned();
    temp.push(".temp");
    PathBuf::from(temp)
}

/// The first bytes of the file at `path`, enough to tell an age file from a
/// plaintext backup.
async fn head(path: &Path) -> Result<Vec<u8>> {
    let open = |source| Error::OpenFile {
        path: path.to_path_buf(),
        source,
    };
    let file = nuclei::Handle::<std::fs::File>::open(path)
        .await
        .map_err(open)?;
    let (read, piece) = file
        .read_at_owned(Vec::with_capacity(db::backup::AGE_MAGIC.len()), 0)
        .await;
    read.map_err(open)?;
    Ok(piece[..piece.len().min(db::backup::AGE_MAGIC.len())].to_vec())
}

/// The plaintext pieces of the encrypted backup `plain` opens, decrypted on
/// the blocking pool as the body asks for them (`defra.backup.car.encrypt`).
fn decrypted_pieces(
    plain: db::backup::Decrypted,
) -> impl Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    stream::unfold(plain, |mut plain| async move {
        match plain.next().await {
            Ok(Some(piece)) => Some((Ok(Bytes::from(piece)), plain)),
            Ok(None) => None,
            Err(error) => Some((Err(std::io::Error::other(error.to_string())), plain)),
        }
    })
}

/// Writes the body of `response` to `path`, encrypted to `cipher` as it
/// arrives: the plaintext is never written to the disk.
async fn write_encrypted(
    mut response: net::http::Response,
    path: &Path,
    cipher: &db::backup::Cipher,
) -> Result<()> {
    let create = |source| Error::CreateFile {
        path: path.to_path_buf(),
        source,
    };
    let file = nuclei::Handle::<std::fs::File>::create(path)
        .await
        .map_err(create)?;
    let mut encrypted = db::backup::encrypt(None, cipher).await?;
    let mut offset = 0u64;
    while let Some(chunk) = response.chunk().await? {
        let ciphertext = encrypted.write(chunk.to_vec()).await?;
        file.write_all_at(&ciphertext, offset)
            .await
            .map_err(create)?;
        offset += ciphertext.len() as u64;
    }
    let ciphertext = encrypted.finish().await?;
    file.write_all_at(&ciphertext, offset)
        .await
        .map_err(create)?;
    file.sync_all().await.map_err(create)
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
    use axum::http::{HeaderMap, StatusCode};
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
        serve(
            Router::new()
                .route("/api/v0/version", get(|| async { "{}" }))
                .route(
                    "/api/v0/backup/export",
                    post(move || answer(export.clone())),
                ),
        )
        .await
    }

    async fn serve(router: Router) -> (String, nuclei::Task<()>) {
        let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.get_ref().local_addr().unwrap());
        let task = nuclei::spawn(async move {
            net::server::serve(listener, None, router, edge::testing::edge())
                .await
                .unwrap();
        });
        (base_url, task)
    }

    /// How the test server's import answers.
    #[derive(Clone)]
    enum Import {
        /// Reads the whole body, keeping the length it declared and the
        /// bytes that came.
        Read {
            declared: Arc<AtomicUsize>,
            received: Arc<AtomicUsize>,
        },
        /// A 503, which any other request would retry, counting each.
        Unavailable(Arc<AtomicUsize>),
        /// Never reads the body nor answers.
        Hang,
    }

    async fn take(import: Import, headers: HeaderMap, body: Body) -> axum::response::Response {
        match import {
            Import::Read { declared, received } => {
                let length = headers
                    .get("content-length")
                    .and_then(|value| value.to_str().ok()?.parse().ok())
                    .unwrap_or(usize::MAX);
                declared.store(length, Ordering::SeqCst);
                let mut pieces = body.into_data_stream();
                while let Some(piece) = pieces.next().await {
                    received.fetch_add(piece.unwrap().len(), Ordering::SeqCst);
                }
                // A recorded import that skipped nothing answers `{}`.
                axum::Json(db::backup::ImportReport::default()).into_response()
            }
            Import::Unavailable(asked) => {
                asked.fetch_add(1, Ordering::SeqCst);
                (StatusCode::SERVICE_UNAVAILABLE, "try later").into_response()
            }
            Import::Hang => futures::future::pending().await,
        }
    }

    async fn import_server(import: Import) -> (String, nuclei::Task<()>) {
        serve(Router::new().route(
            "/api/v0/backup/import",
            post(move |headers: HeaderMap, body: Body| take(import.clone(), headers, body)),
        ))
        .await
    }

    /// A file of `len` bytes in a fresh temporary directory.
    fn backup_file(len: usize) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.car");
        std::fs::write(&file, vec![7u8; len]).unwrap();
        (dir, file)
    }

    /// An import streams a file of several pieces whole, its length
    /// declared, past the whole-request limit every other request is held
    /// to.
    #[nuclei::test]
    async fn an_import_streams_its_file_past_the_whole_request_limit() {
        let declared = Arc::new(AtomicUsize::new(0));
        let received = Arc::new(AtomicUsize::new(0));
        let (base_url, _server) = import_server(Import::Read {
            declared: declared.clone(),
            received: received.clone(),
        })
        .await;
        let client = client(&base_url, Duration::ZERO);
        let len = 2 * IMPORT_CHUNK + 5;
        let (_dir, file) = backup_file(len);

        client.backup_import(&file, None, false).await.unwrap();
        assert_eq!(declared.load(Ordering::SeqCst), len);
        assert_eq!(received.load(Ordering::SeqCst), len);
    }

    /// An import is sent once, even on an answer any other request retries.
    #[nuclei::test]
    async fn an_import_is_never_retried() {
        let asked = Arc::new(AtomicUsize::new(0));
        let (base_url, _server) = import_server(Import::Unavailable(asked.clone())).await;
        let client = client(&base_url, Duration::from_secs(30));
        let (_dir, file) = backup_file(16);

        assert!(client.backup_import(&file, None, false).await.is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    /// A server that takes nothing more and does not answer ends the import
    /// once it has been idle for the limit.
    #[nuclei::test]
    async fn an_import_the_server_stops_taking_stalls() {
        let (base_url, _server) = import_server(Import::Hang).await;
        let client = client(&base_url, Duration::from_secs(30));
        let (_dir, file) = backup_file(16);

        let outcome = client.upload(&file, Duration::from_millis(200)).await;
        assert!(
            matches!(outcome, Err(Error::ImportStalled { .. })),
            "{outcome:?}"
        );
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
        client
            .backup_export(&file, &[], false, &[], None, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"first second");
    }

    /// A test server whose store backup routes answer with `status` and
    /// `body`, counting each request.
    async fn store_server(
        status: StatusCode,
        body: &'static str,
        asked: Arc<AtomicUsize>,
    ) -> (String, nuclei::Task<()>) {
        let answer = move || {
            let asked = asked.clone();
            async move {
                asked.fetch_add(1, Ordering::SeqCst);
                (status, body).into_response()
            }
        };
        serve(
            Router::new()
                .route("/api/v0/version", get(|| async { "{}" }))
                .route("/api/v1/storage/backups", post(answer.clone()))
                .route("/api/v1/storage/backups/purge", post(answer)),
        )
        .await
    }

    /// A store backup's create and purge are not held to the whole-request
    /// limit every other request is.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.backup.store.create")]
    async fn a_store_backup_runs_past_the_whole_request_limit() {
        let asked = Arc::new(AtomicUsize::new(0));
        let described = r#"{"id": 1, "createdAt": 0, "files": 0, "bytes": 0}"#;
        let (base_url, _server) = store_server(StatusCode::OK, described, asked.clone()).await;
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

        assert_eq!(client.store_backup_create().await.unwrap().id(), 1);
        client.store_backup_purge(1).await.unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// A store backup's create and purge are each sent once, even on the
    /// answer a write is resent on: one saying it was refused before it ran.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.backup.store.create")]
    async fn a_store_backup_is_never_retried() {
        let asked = Arc::new(AtomicUsize::new(0));
        let aborted = r#"{"error": "busy", "outcome": "aborted"}"#;
        let (base_url, _server) =
            store_server(StatusCode::SERVICE_UNAVAILABLE, aborted, asked.clone()).await;
        let client = client(&base_url, Duration::from_secs(30));

        assert!(client.store_backup_create().await.is_err());
        assert!(client.store_backup_purge(1).await.is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// A body cut off after its first bytes fails the export, and neither
    /// the file nor its temporary one is left.
    #[nuclei::test]
    async fn an_export_cut_off_after_its_first_byte_leaves_no_file() {
        let (base_url, _server) = server(Export::Cut).await;
        let client = client(&base_url, Duration::from_secs(30));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.car");
        assert!(client
            .backup_export(&file, &[], false, &[], None, None)
            .await
            .is_err());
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
        assert!(client
            .backup_export(&file, &[], false, &[], None, None)
            .await
            .is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(!file.exists());
    }
}
