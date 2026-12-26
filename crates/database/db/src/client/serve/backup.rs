//! Block backups (`defra.backup.car`) as every surface that serves them
//! decides them: what bounds an upload, what an export request may ask for,
//! and how an incremental export's parent chain is spooled and checked. HTTP
//! and the P2P RPC differ only in how the bytes reach them.

use std::time::Duration;

use defra_core::RequestContext;
use query::error::{AnswerKind, ErrorAnswer};
use serde::Deserialize;

use super::{answer, Served};
use crate::backup::{ChainRequest, ChainSpool, ExportOptions};
use crate::client::wire::validate_collection_name;
use crate::Client;

/// Maximum number of collections that can be specified in an export request.
pub const MAX_EXPORT_COLLECTIONS: usize = 100;

/// What bounds a backup upload (`defra.backup.car.import.size`,
/// `defra.backup.car.import`): the most bytes it may send, `None` for no cap,
/// and the longest it may go without sending the next piece, `None` for no
/// limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackupLimits {
    pub size: Option<u64>,
    pub idle: Option<Duration>,
}

impl BackupLimits {
    /// The limits the node's settings give: zero is no limit.
    pub fn of_settings(max_backup_size: u64, request_timeout_secs: u64) -> Self {
        Self {
            size: (max_backup_size > 0).then_some(max_backup_size),
            idle: (request_timeout_secs > 0).then(|| Duration::from_secs(request_timeout_secs)),
        }
    }

    /// These limits, with `cap` as the most bytes where none is set: what a
    /// surface that has no setting of its own bounds a spool by.
    pub fn size_or(self, cap: u64) -> Self {
        Self {
            size: self.size.or(Some(cap)),
            ..self
        }
    }

    /// Refuses an upload the cap cannot bound before it starts because it
    /// does not declare its length (411), or one declared over it (413).
    pub fn admit(self, declared: Option<u64>) -> Served<()> {
        if self.size.is_none() {
            return Ok(());
        }
        match declared {
            None => Err(ErrorAnswer::new(
                AnswerKind::LengthRequired,
                "backup import needs a Content-Length when max_backup_size is set",
            )),
            Some(length) => self.check(length),
        }
    }

    /// Refuses `read` bytes once they pass the cap (413).
    pub fn check(self, read: u64) -> Served<()> {
        match self.size {
            Some(cap) if read > cap => Err(ErrorAnswer::new(
                AnswerKind::PayloadTooLarge,
                format!("backup is larger than max_backup_size: {cap} bytes"),
            )),
            _ => Ok(()),
        }
    }

    /// The answer to an upload that sent nothing for the idle limit (408).
    pub fn idle_refusal(self) -> ErrorAnswer {
        let seconds = self.idle.map_or(0, |idle| idle.as_secs());
        ErrorAnswer::new(
            AnswerKind::RequestTimeout,
            format!("backup upload sent nothing for {seconds} s"),
        )
    }
}

/// The bytes an upload has sent so far, counted against the cap and, when the
/// sender declared its length, against that.
#[derive(Debug, Clone, Copy)]
pub struct UploadCount {
    limits: BackupLimits,
    declared: Option<u64>,
    read: u64,
}

impl UploadCount {
    pub fn new(limits: BackupLimits, declared: Option<u64>) -> Self {
        Self {
            limits,
            declared,
            read: 0,
        }
    }

    /// Counts `len` more bytes: refused over the cap (413), or past the
    /// length the sender declared (400).
    pub fn take(&mut self, len: usize) -> Served<()> {
        self.read += len as u64;
        self.limits.check(self.read)?;
        match self.declared {
            Some(declared) if self.read > declared => Err(upload_failed(format!(
                "more than the {declared} bytes it declared"
            ))),
            _ => Ok(()),
        }
    }

    /// Checks that an upload that declared its length sent exactly that.
    pub fn end(&self) -> Served<()> {
        match self.declared {
            Some(declared) if self.read != declared => Err(upload_failed(format!(
                "ended after {} of the {declared} bytes it declared",
                self.read
            ))),
            _ => Ok(()),
        }
    }
}

/// An upload whose body failed, or broke what it declared.
pub fn upload_failed(error: impl std::fmt::Display) -> ErrorAnswer {
    ErrorAnswer::new(
        AnswerKind::BadRequest,
        format!("backup upload failed: {error}"),
    )
}

/// What an export asks for: the collections, whether to write the encryption
/// keys, and the Go options only a block backup in the response refuses.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExportRequest {
    /// Collections to export (if empty, exports all).
    #[serde(default)]
    pub collections: Vec<String>,
    /// Write encryption keys in plaintext.
    #[serde(default, rename = "includeKeys")]
    pub include_keys: bool,
    /// Go's export format (`json` or `pretty`): only a block backup (`car`,
    /// or no format, as FFI reads an empty one) is written here.
    #[serde(default)]
    pub format: Option<String>,
    /// Go's file to write on the server: here the file is the response, so a
    /// request naming one is refused, whatever its format.
    #[serde(default)]
    pub filepath: Option<String>,
    /// The parent chain's trailer CIDs, full backup first: an incremental
    /// export's request, which sends the chain with it
    /// (`defra.backup.car.incremental`).
    #[serde(default)]
    pub parents: Vec<String>,
}

impl ExportRequest {
    /// The request an export body holds, as JSON.
    pub fn of_json(bytes: &[u8]) -> Served<Self> {
        serde_json::from_slice(bytes).map_err(invalid_request)
    }

    /// Why the request is not one for a block backup in the response: a
    /// format other than `car` (refused as FFI refuses it), or a file to
    /// write, which with no format is a request for Go's default, JSON.
    fn refusal(&self) -> Option<String> {
        let format = self
            .format
            .as_deref()
            .filter(|format| !format.is_empty())
            .map(str::to_lowercase);
        match (format, &self.filepath) {
            (Some(format), _) if format != "car" => {
                Some(format!("unsupported export format: {format}"))
            }
            (None, Some(_)) => Some("unsupported export format: json".to_owned()),
            (Some(_), Some(_)) => Some(
                "unsupported export option: filepath (the backup is the response body)".to_owned(),
            ),
            _ => None,
        }
    }

    /// Refuses a request no export can serve: its format, too many
    /// collections, a name that is not a collection's.
    fn check(&self) -> Served<()> {
        if let Some(refusal) = self.refusal() {
            return Err(ErrorAnswer::new(AnswerKind::BadRequest, refusal));
        }
        if self.collections.len() > MAX_EXPORT_COLLECTIONS {
            return Err(ErrorAnswer::new(
                AnswerKind::BadRequest,
                format!("too many collections specified (max: {MAX_EXPORT_COLLECTIONS})"),
            ));
        }
        self.collections
            .iter()
            .try_for_each(|name| validate_collection_name(name).map_err(answer))
    }
}

fn invalid_request(error: impl std::fmt::Display) -> ErrorAnswer {
    ErrorAnswer::new(
        AnswerKind::BadRequest,
        format!("invalid export request: {error}"),
    )
}

/// An incremental export's request body as it arrives: the request frame and
/// the parent entries, spooled on an unnamed file that is freed with it.
pub struct ChainUpload {
    spool: ChainSpool,
    count: UploadCount,
}

/// The chain an upload spooled and the request it opened with.
pub struct SentChain {
    sent: ChainRequest,
    spool: ChainSpool,
}

impl SentChain {
    /// The longest list the caller's chain holds, counted before any parent is
    /// read: the parents it names, and the parents and collections each of
    /// their headers lists.
    pub fn longest_list(&self) -> usize {
        let headers = self.sent.parents.iter();
        let inner = headers.map(|header| header.parents.len().max(header.collections.len()));
        inner.fold(self.sent.parents.len(), usize::max)
    }
}

impl ChainUpload {
    /// Asks whether the caller may export at all, before a byte of the body
    /// is spooled: with node access control a caller without `backup-export`,
    /// and without it one on a node not in development mode, writes nothing
    /// (`defra.backup.car.access`, `defra.backup.car.incremental`).
    pub async fn begin(
        client: &dyn Client,
        context: &RequestContext,
        limits: BackupLimits,
    ) -> Served<Self> {
        client.may_export_backup(context).await.map_err(answer)?;
        let spool = ChainSpool::temp().await.map_err(answer)?;
        Ok(Self {
            spool,
            count: UploadCount::new(limits, None),
        })
    }

    /// Spools the next bytes of the body, refused over the cap.
    pub async fn push(&mut self, bytes: &[u8]) -> Served<()> {
        self.count.take(bytes.len())?;
        self.spool.append(bytes).await.map_err(answer)
    }

    /// Reads the request the body opened with, once the body ended.
    pub async fn finish(self) -> Served<(ExportRequest, SentChain)> {
        let sent = self.spool.request().await.map_err(answer)?;
        let request = serde_json::from_value(sent.request.clone()).map_err(invalid_request)?;
        Ok((
            request,
            SentChain {
                sent,
                spool: self.spool,
            },
        ))
    }
}

/// The options `request` asks an export for, once it is checked: with the
/// chain its body sent, or, with none, refused when it names parents. The
/// spool goes with the chain's sources: the export streams after this call
/// returns.
pub async fn export_options(
    request: ExportRequest,
    chain: Option<SentChain>,
) -> Served<ExportOptions> {
    request.check()?;
    let mut options = ExportOptions {
        collections: request.collections,
        include_keys: request.include_keys,
        ..Default::default()
    };
    match chain {
        Some(SentChain { sent, spool }) => {
            let parents = sent.parents.len();
            let sources = spool.into_sources(parents).await.map_err(answer)?;
            options.parent = Some(sent.chain(sources).map_err(answer)?);
        }
        None if !request.parents.is_empty() => {
            return Err(ErrorAnswer::new(
                AnswerKind::BadRequest,
                "an incremental export sends its parent chain in the request body",
            ));
        }
        None => {}
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.size")]
    fn an_upload_under_a_cap_declares_a_length_within_it() {
        let cap = BackupLimits {
            size: Some(10),
            idle: None,
        };
        let refused = cap.admit(None).unwrap_err();
        assert_eq!(refused.kind.status(), 411);
        let refused = cap.admit(Some(11)).unwrap_err();
        assert_eq!(refused.kind.status(), 413);
        assert_eq!(
            refused.message,
            "backup is larger than max_backup_size: 10 bytes"
        );
        assert!(cap.admit(Some(10)).is_ok());
        assert!(BackupLimits::default().admit(None).is_ok());
    }

    /// A cap the operator set stays; where none is set the fallback is the
    /// bound, and the byte that passes it is refused as an upload over a cap is.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
    fn a_fallback_bounds_what_no_setting_bounds_and_never_replaces_a_setting() {
        let none = BackupLimits::of_settings(0, 0);
        assert_eq!(none.size_or(10).size, Some(10));
        assert_eq!(BackupLimits::of_settings(4, 0).size_or(10).size, Some(4));
        let mut count = UploadCount::new(none.size_or(10), None);
        count.take(10).unwrap();
        let over = count.take(1).unwrap_err();
        assert_eq!(over.kind.status(), 413);
        assert_eq!(
            over.message,
            "backup is larger than max_backup_size: 10 bytes"
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.size")]
    fn an_upload_is_counted_against_its_cap_and_its_declared_length() {
        let cap = BackupLimits::of_settings(10, 0);
        let mut count = UploadCount::new(cap, Some(8));
        assert!(count.take(8).is_ok());
        assert!(count.end().is_ok());
        let over = count.take(1).unwrap_err();
        assert!(over.message.contains("more than the 8 bytes it declared"));

        let mut short = UploadCount::new(cap, Some(8));
        short.take(3).unwrap();
        assert!(short.end().unwrap_err().message.contains("3 of the 8"));

        let mut capped = UploadCount::new(cap, None);
        capped.take(10).unwrap();
        assert_eq!(capped.take(1).unwrap_err().kind.status(), 413);
    }

    #[test]
    fn an_export_request_reads_its_collections_and_include_keys() {
        let request =
            ExportRequest::of_json(br#"{"collections": ["Users", "Posts"], "includeKeys": true}"#)
                .unwrap();
        assert_eq!(request.collections, ["Users", "Posts"]);
        assert!(request.include_keys);
        let request = ExportRequest::of_json(b"{}").unwrap();
        assert!(request.collections.is_empty() && !request.include_keys);
        let refused = ExportRequest::of_json(br#"{"collections": 3}"#).unwrap_err();
        assert!(refused.message.starts_with("invalid export request: "));
    }

    #[test]
    fn an_export_request_is_refused_for_what_no_block_backup_serves() {
        let refusal = |request: ExportRequest| request.check().unwrap_err().message;
        let format = |format: &str| ExportRequest {
            format: Some(format.into()),
            ..Default::default()
        };
        assert_eq!(refusal(format("json")), "unsupported export format: json");
        assert!(format("CAR").check().is_ok());
        assert!(format("").check().is_ok());
        assert_eq!(
            refusal(ExportRequest {
                filepath: Some("out".into()),
                ..Default::default()
            }),
            "unsupported export format: json"
        );
        assert_eq!(
            refusal(ExportRequest {
                collections: vec!["bad-name".into()],
                ..Default::default()
            }),
            "invalid collection name 'bad-name': must match [A-Za-z_][A-Za-z0-9_]*"
        );
        assert_eq!(
            refusal(ExportRequest {
                collections: vec!["Users".into(); MAX_EXPORT_COLLECTIONS + 1],
                ..Default::default()
            }),
            "too many collections specified (max: 100)"
        );
    }
}
