use std::path::PathBuf;
use std::time::Duration;

use super::file::refuse_go;
use super::files::{identities, plain};
use crate::actions::{DeleteNACActorRelationship, Request};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use car::{ArchiveReader, Event, ReaderOptions, Record, StateRecord};
use cid::Cid;
use db::backup::{BackupUpload, ImportReport, SkippedRelationship, UPLOAD_FRAMES};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// How many bytes the in-process client pushes at once when the action
/// names no `piece`.
const PIECE: usize = 1 << 20;

/// How long the import may take to apply one frame the in-process client
/// pushed a frame at a time.
const FRAME_LIMIT: Duration = Duration::from_secs(30);

/// The `backup.import` op: a block backup the test kept under `file`
/// imported into the node, answered with the import's report: `{}`, or the
/// relationships it skipped (`defra.backup.car.import.access_control`), a
/// chain's files' added together.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// A chain by the names its files were kept under, full backup first: each
    /// file is imported in order, and `file` is not read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Written to the file before the import, in place of a backup the test
    /// exported: a file that is not one.
    #[serde(rename = "content", default, skip_serializing_if = "String::is_empty")]
    pub import_content: String,
    /// Copied from this host path to the backup file before the import, for a
    /// backup another tool wrote (`tools/go-convert`'s fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    /// Read it from a directory that does not exist.
    pub missing_file: bool,
    /// The in-process client pushes the file this many bytes at a time, so
    /// a block can arrive split across pushes; 1 MiB when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    /// May name captures, such as a CID a [`super::DamageBackup`] kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<Text>,
    /// The error must be `expected_error` whole, past what the CLI and the
    /// HTTP client put before it, not only contain it.
    #[serde(default)]
    pub whole_error: bool,
    /// The age identity file's text that opens an encrypted backup
    /// (`defra.backup.car.encrypt.keys`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The passphrase that opens an encrypted backup
    /// (`defra.backup.car.encrypt.passphrase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// Revoked once the in-process client has pushed the first piece: a
    /// permission taken away while the import runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_after_first_piece: Option<DeleteNACActorRelationship>,
    /// The in-process client pushes the file a frame at a time, as its seek
    /// table cuts it, and after each frame from the first holding a document
    /// record on (the collections are served from there), once the import
    /// has applied it, runs this request: what an identity reads while the
    /// import is under way (`defra.backup.car.import.access_control`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub between_frames: Option<Box<Request>>,
    /// The in-process client pushes the frames before the first that holds a
    /// relationship record, then stops the upload before the file ended, as
    /// a caller whose connection broke does, and waits for the import to
    /// settle: the action answers `{"stopped": true, "header": <CID>}`, the
    /// CID of the file's header record, which names the unfinished import.
    #[serde(default)]
    pub stop_before_relationships: bool,
    /// The in-process client pushes the frames before the first that holds a
    /// relationship record, runs this import, a second upload of a file,
    /// whole, then goes on with its own: what a run whose upload stalled
    /// there meets once another run went past it
    /// (`defra.backup.car.import.access_control`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_relationships: Option<Box<ImportBackup>>,
    /// The in-process client pushes the frames before the one that holds the
    /// trailer, each applied, then runs these actions and goes on with its
    /// own: what happens while a run that stored every relationship has not
    /// yet taken its records away (`defra.backup.car.import.access_control`).
    /// The file needs a frame a section, so the relationships end before
    /// the trailer's frame.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before_trailer: Vec<crate::actions::Actions>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ImportBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_ref().map(Text::as_str)
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        match self.between_frames.is_some()
            || self.stop_before_relationships
            || self.before_relationships.is_some()
            || !self.before_trailer.is_empty()
        {
            true => self.run_framed(state),
            false => self.run(state),
        }
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        if !self.files.is_empty() {
            return self.run_chain(state);
        }
        let identity = self.common.client_identity(Self::name())?;
        let path = self.path(state)?;
        // What the file is decides how its bytes reach the import, before its
        // first section is read (`defra.backup.car.encrypt`).
        let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())?;
        // A chain's files may mix encryption, a lone file may not: the same
        // condition the CLI and the HTTP client use
        // (`defra.backup.car.encrypt`).
        let chain = self.files.len() > 1;
        let bytes = plain(&path, keys, chain)?;
        let piece = self.piece.unwrap_or(PIECE).max(1);
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as(None, identity);
        let mut chunks = bytes.chunks(piece);
        let first = chunks.next().unwrap_or_default();
        let imported = state.block_on(async {
            let mut upload = scope.scoped(&node).import_backup().await?;
            upload.push(first.to_vec()).await?;
            Ok::<_, Box<dyn std::error::Error>>(upload)
        });
        let imported = match (imported, &self.revoke_after_first_piece) {
            (Ok(upload), Some(revoke)) => revoke.run(state).map(|_| upload).map_err(|e| e.into()),
            (imported, _) => imported,
        };
        let imported = imported.and_then(|mut upload| {
            state.block_on(async {
                for chunk in chunks {
                    upload.push(chunk.to_vec()).await?;
                }
                Ok::<_, Box<dyn std::error::Error>>(upload.finish().await?)
            })
        });
        self.whole(
            imported
                .map_err(|e| Failure::operation(e.to_string()))
                .and_then(|report| answer(&report)),
        )
    }
}

impl Action for ImportBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl ImportBackup {
    /// The file pushed a frame at a time, each applied before the next is
    /// sent: `between_frames` runs after each, `before_relationships` runs
    /// once before the first frame holding a relationship record,
    /// `stop_before_relationships` stops the upload there, and
    /// `before_trailer` runs before the frame holding the trailer.
    fn run_framed(&self, state: &mut State) -> crate::Result<Value> {
        if !self.files.is_empty() || self.piece.is_some() {
            return Err(Failure::unsupported(
                "backup.import betweenFrames or stopBeforeRelationships: one file, cut by its frames",
            ));
        }
        // A framed upload pushes whole frames and never a first piece, so
        // the revocation would never run and the import would go on with
        // the permission granted.
        if self.revoke_after_first_piece.is_some() {
            return Err(Failure::unsupported(
                "backup.import revokeAfterFirstPiece: the upload is pushed in pieces, not by its frames",
            ));
        }
        let identity = self.common.client_identity(Self::name())?;
        let path = self.path(state)?;
        let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())?;
        let bytes = plain(&path, keys, false)?;
        let (header, frames) = frames(&bytes)?;
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as(None, identity);
        let mut upload = state
            .block_on(scope.scoped(&node).import_backup())
            .map_err(|e| Failure::operation(e.to_string()))?;
        let mut interleaved = self.before_relationships.as_deref();
        let mut trailer_seen = false;
        for frame in frames {
            if frame.relationship {
                if let Some(import) = interleaved.take() {
                    import.execute(state);
                }
            }
            if frame.trailer {
                trailer_seen = true;
                for action in &self.before_trailer {
                    action.execute(state);
                }
            }
            if self.stop_before_relationships && frame.relationship {
                state.block_on(stop(upload))?;
                return Ok(json!({ "stopped": true, "header": header.to_string() }));
            }
            if let Err(failure) = state.block_on(applied(&mut upload, frame.bytes)) {
                return self.whole(Err(failure));
            }
            if let (Some(request), true) = (&self.between_frames, frame.body) {
                request.execute(state);
            }
        }
        if self.stop_before_relationships {
            return Err(Failure::operation(
                "backup.import stopBeforeRelationships: the file holds no relationship record"
                    .to_owned(),
            ));
        }
        if !self.before_trailer.is_empty() && !trailer_seen {
            return Err(Failure::operation(
                "backup.import beforeTrailer: no frame of the file holds its trailer".to_owned(),
            ));
        }
        self.whole(
            state
                .block_on(upload.finish())
                .map_err(|e| Failure::operation(e.to_string()))
                .and_then(|report| answer(&report)),
        )
    }

    /// The chain's files imported in order, each into the node, answered with
    /// their reports added together.
    fn run_chain(&self, state: &State) -> crate::Result<Value> {
        let identity = self.common.client_identity(Self::name())?;
        let paths = self
            .files
            .iter()
            .map(|name| state.backups.path(name, false))
            .collect::<crate::Result<Vec<_>>>()?;
        let outcome = state.block_on(async {
            let node = state.node_on(self.common.node())?;
            let scope = state.scope_as(None, identity);
            let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())
                .map_err(|e| e.to_string())?;
            let chain = paths.len() > 1;
            let mut report = ImportReport::default();
            for path in &paths {
                let bytes = plain(path, keys.clone(), chain).map_err(|e| e.to_string())?;
                let mut upload = scope.scoped(&node).import_backup().await?;
                upload.push(bytes).await?;
                report.extend(upload.finish().await?);
            }
            Ok::<_, Box<dyn std::error::Error>>(report)
        });
        self.whole(
            outcome
                .map_err(|e| Failure::operation(e.to_string()))
                .and_then(|report| answer(&report)),
        )
    }

    /// The file the import reads: the backup kept under `file`, first
    /// overwritten with `content`, or copied from `copy_from`, when the action
    /// gives one. The two say where the file comes from, so one action cannot
    /// give both.
    fn path(&self, state: &State) -> crate::Result<PathBuf> {
        let path = state.backups.path(&self.file, self.missing_file)?;
        if !self.import_content.is_empty() && self.copy_from.is_some() {
            return Err(Failure::unsupported(
                "backup.import importContent and copyFrom: the file comes from one of them",
            ));
        }
        if !self.import_content.is_empty() {
            std::fs::write(&path, &self.import_content)
                .map_err(|e| Failure::operation(format!("failed to create file: {e}")))?;
        } else if let Some(source) = &self.copy_from {
            std::fs::copy(source, &path).map_err(|e| {
                Failure::operation(format!("failed to copy {source} to the backup file: {e}"))
            })?;
        }
        Ok(path)
    }

    /// The files the import reads: the chain `files` names, or the one `file`
    /// does.
    fn paths(&self, state: &State) -> crate::Result<Vec<PathBuf>> {
        match self.files.is_empty() {
            true => Ok(vec![self.path(state)?]),
            false => self
                .files
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect(),
        }
    }

    /// Only the in-process client chooses how the file is cut up, and
    /// revokes a permission while it pushes.
    fn refuse_piece(&self) -> crate::Result<()> {
        match (
            self.piece,
            &self.revoke_after_first_piece,
            &self.between_frames,
            self.stop_before_relationships,
            &self.before_relationships,
            self.before_trailer.is_empty(),
        ) {
            (None, None, None, false, None, true) => Ok(()),
            _ => Err(Failure::unsupported(
                "backup.import piece: only the in-process client pushes the file itself",
            )),
        }
    }

    /// `outcome`, with an error that is not `expected_error` whole, under
    /// `whole_error`, turned into an answer: the expected error is then
    /// missing, and the action fails showing the error it got.
    fn whole(&self, outcome: crate::Result<Value>) -> crate::Result<Value> {
        let (true, Some(expected), Err(failure)) =
            (self.whole_error, self.expected_error.as_ref(), &outcome)
        else {
            return outcome;
        };
        let text = failure.to_string();
        // The CLI logs the error, then prints it last as `Error: `; both it
        // and the HTTP client say the server returned it.
        let error = text.lines().rev().find(|line| !line.trim().is_empty());
        let error = error.unwrap_or_default().trim_end();
        let error = error.strip_prefix("Error: ").unwrap_or(error);
        let error = error
            .strip_prefix("server returned error: ")
            .unwrap_or(error);
        match error == expected.as_str() {
            true => outcome,
            false => Ok(json!({ "notTheWholeError": text })),
        }
    }
}

impl HttpRun for ImportBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            refuse_go(state, Self::name())?;
            action.refuse_piece()?;
            let paths = action.paths(state)?;
            let keys = identities(
                state,
                action.identity.as_deref(),
                action.passphrase.as_deref(),
            )?;
            let outcome: crate::Result<Value> = state
                .http_as(action.common.node(), identity, |client| async move {
                    let keys = keys.clone();
                    // A chain may mix encryption (`defra.backup.car.encrypt`).
                    let chain = paths.len() > 1;
                    let mut report = ImportReport::default();
                    for path in &paths {
                        report.extend(client.backup_import(path, keys.clone(), chain).await?);
                    }
                    Ok::<_, cli::Error>(report)
                })?
                .map_err(|e| Failure::operation(e.to_string()))
                .and_then(|report| answer(&report));
            action.whole(outcome)
        });
    }
}

impl CliRun for ImportBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            action.refuse_piece()?;
            let paths = action.paths(state)?;
            let files: Vec<String> = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            let mut args = vec!["backup", "import"];
            args.extend(files.iter().map(String::as_str));
            let identity_file = action
                .identity
                .as_ref()
                .map(|text| state.backups.key("identity.txt", text))
                .transpose()?;
            let identity_file = identity_file.map(|path| path.to_string_lossy().into_owned());
            if let Some(identity_file) = &identity_file {
                args.extend(["--key-identity", identity_file.as_str()]);
            }
            let passphrase = action
                .passphrase
                .as_ref()
                .map(|text| state.backups.key("passphrase.txt", text))
                .transpose()?;
            let passphrase = passphrase.map(|path| path.to_string_lossy().into_owned());
            if let Some(passphrase) = &passphrase {
                args.extend(["--passphrase-file", passphrase.as_str()]);
            }
            action.whole(
                state
                    .defra_client_as_harness(action.common.node(), None, identity, &args)
                    .map_err(Failure::operation)
                    .and_then(|printed| answer(&printed_report(&printed))),
            )
        });
    }
}

/// The answer for `report`: `{}` when the import skipped nothing.
fn answer(report: &ImportReport) -> crate::Result<Value> {
    serde_json::to_value(report)
        .map_err(|e| Failure::operation(format!("the import's report does not serialize: {e}")))
}

/// One frame of a backup file, as its seek table cuts it, or the bytes after
/// the last frame (the seek table itself).
struct Frame<'file> {
    bytes: &'file [u8],
    /// It holds a relationship record.
    relationship: bool,
    /// It holds a document record, or a frame before it did.
    body: bool,
    /// It holds the trailer.
    trailer: bool,
}

/// The CID of the header record of the file `bytes`, and the bytes cut into
/// their frames, by the seek table at the file's end, then the table's own
/// bytes.
fn frames(bytes: &[u8]) -> crate::Result<(Cid, Vec<Frame<'_>>)> {
    let refused = |e: car::Error| Failure::operation(format!("backup frames: {e}"));
    let mut whole = ArchiveReader::new(ReaderOptions::default()).map_err(refused)?;
    events(&mut whole, bytes).map_err(refused)?;
    whole.end();
    while whole.next_event().map_err(refused)?.is_some() {}
    let header = whole
        .root()
        .ok_or_else(|| Failure::operation("backup frames: the file names no header".to_owned()))?;
    let entries = whole
        .seek_table()
        .map(|table| table.entries().to_vec())
        .ok_or_else(|| {
            Failure::operation("backup frames: the file has no seek table".to_owned())
        })?;
    // A second reader, fed a frame at a time, tells what each frame holds.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).map_err(refused)?;
    let mut frames = Vec::with_capacity(entries.len() + 1);
    let mut at = 0usize;
    let mut body = false;
    for entry in entries {
        let end = at + entry.compressed as usize;
        let frame = bytes.get(at..end).ok_or_else(|| {
            Failure::operation("backup frames: a frame runs past the file".to_owned())
        })?;
        let events = events(&mut reader, frame).map_err(refused)?;
        let relationship = events.iter().any(|event| {
            matches!(
                event,
                Event::Record(Record::State(StateRecord::Relationship(_)))
            )
        });
        body |= events
            .iter()
            .any(|event| matches!(event, Event::Record(Record::Doc(_))));
        frames.push(Frame {
            bytes: frame,
            relationship,
            body,
            trailer: events
                .iter()
                .any(|event| matches!(event, Event::Trailer { .. })),
        });
        at = end;
    }
    let rest = &bytes[at..];
    let trailer = events(&mut reader, rest)
        .map_err(refused)?
        .iter()
        .any(|event| matches!(event, Event::Trailer { .. }));
    frames.push(Frame {
        bytes: rest,
        relationship: false,
        body,
        trailer,
    });
    Ok((header, frames))
}

/// The events `reader` gives for `bytes`, fed as it has room.
fn events(reader: &mut ArchiveReader, mut bytes: &[u8]) -> car::Result<Vec<Event>> {
    let mut events = Vec::new();
    while !bytes.is_empty() {
        let (now, later) = bytes.split_at(reader.input_room().clamp(1, bytes.len()));
        reader.feed(now)?;
        while let Some(event) = reader.next_event()? {
            events.push(event);
        }
        bytes = later;
    }
    Ok(events)
}

/// Pushes `frame`, then waits until the import has applied it. The import
/// reads its chunks one after another and applies each before it reads the
/// next, and a push waits while [`UPLOAD_FRAMES`] chunks are unread: once
/// `UPLOAD_FRAMES + 1` empty chunks have followed the frame in, the import
/// has read the first of them, so it is done with the frame. The wait is
/// bounded by [`FRAME_LIMIT`].
async fn applied(upload: &mut BackupUpload, frame: &[u8]) -> crate::Result<()> {
    let pushed = workers::timeout(FRAME_LIMIT, async {
        upload.push(frame.to_vec()).await?;
        for _ in 0..=UPLOAD_FRAMES {
            upload.push(Vec::new()).await?;
        }
        Ok::<_, db::Error>(())
    })
    .await
    .map_err(|_| {
        Failure::operation(format!(
            "the import did not apply a frame within {FRAME_LIMIT:?}"
        ))
    })?;
    pushed.map_err(|e| Failure::operation(e.to_string()))
}

/// Stops `upload` before its file ended and waits, within [`FRAME_LIMIT`],
/// for the import to settle what its whole records held.
async fn stop(upload: BackupUpload) -> crate::Result<()> {
    workers::timeout(FRAME_LIMIT, upload.stop())
        .await
        .map_err(|_| Failure::operation(format!("the import did not stop within {FRAME_LIMIT:?}")))
}

/// The report the CLI printed: a `Skipped <count> relationship(s) …` line,
/// then one `  policy=… resource=… object=… relation=… subject=…` line for
/// each skipped relationship (`defra.backup.car.import.access_control`); a
/// chain's files' reports added together. The count is the printed one and
/// the relationships the printed lines, so a count that disagrees with its
/// lines fails the comparison with the expected report.
fn printed_report(printed: &Value) -> ImportReport {
    let mut report = ImportReport::default();
    let Value::String(text) = printed else {
        return report;
    };
    for line in text.lines() {
        if let Some(count) = line
            .strip_prefix("Skipped ")
            .and_then(|rest| rest.split_whitespace().next())
        {
            report.skipped += count
                .parse::<usize>()
                .unwrap_or_else(|error| panic!("unreadable skipped count in {line:?}: {error}"));
            continue;
        }
        let line = line.trim_start();
        if !line.starts_with("policy=") {
            continue;
        }
        let field = |name: &str| {
            line.split_whitespace()
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .unwrap_or_default()
                .to_owned()
        };
        report.skipped_relationships.push(SkippedRelationship {
            policy: field("policy"),
            resource: field("resource"),
            object: field("object"),
            relation: field("relation"),
            subject: field("subject"),
        });
    }
    report
}
