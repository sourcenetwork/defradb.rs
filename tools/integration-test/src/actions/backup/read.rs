//! The `backup.read` op: a backup the test wrote, read with the archive
//! reader as any tool would, answered with its layout (`defra.backup.car.format`).

use std::collections::{BTreeMap, BTreeSet};

use car::{ArchiveReader, Event, FrameReader, ReaderOptions, Record, SeekTableEntry, StateRecord};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta};
use rapidhash::{RapidHashMap, RapidHashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::files::backup_failure;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// What it answers, for a file whose reader accepted it:
///
/// - `root`: `"header"`, the CAR header's root being the header record's CID
///   (the reader refuses any other);
/// - `frames`: how many zstd frames the seek table names, and `framesAlone`:
///   whether each decompresses on its own, from where the table puts it, to
///   the size the table gives;
/// - `linksFirst`: whether every block comes after the blocks it names;
/// - `blocksOnce`: whether no block is in the file twice;
/// - `layout`: the file section by section: `header`, `blocks`, each state
///   record's kind (`version`, `policy`, `lens`, `relationship`),
///   `doc <collection>` and `coll <collection>` with the blocks after them
///   (`blocks <collection>` where those are another collection's, as chunk
///   deletes are), `trailer`; a run of the same section once;
/// - `versions`: each version record's collection and whether it is active;
/// - `policies` and `lenses`: how many records of each;
/// - `relationships`: each relationship record's relation, in file order;
/// - `fields`: by collection, the fields its documents' composites link.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Copied from this host path to the backup file before it is read, for a
    /// backup another tool wrote (`tools/go-convert`'s fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReadBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let path = state.backups.path(&self.file, false)?;
        if let Some(source) = &self.copy_from {
            std::fs::copy(source, &path).map_err(|e| {
                Failure::operation(format!("failed to copy {source} to the backup file: {e}"))
            })?;
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
        read(&bytes)
    }
}

impl Action for ReadBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Reading reads a file on the test's own host, whichever client reaches
/// the node.
impl HttpRun for ReadBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for ReadBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

fn archive_failure(error: car::Error) -> crate::Error {
    Failure::operation(error.to_string())
}

/// The layout of the file `bytes`, as [`ReadBackup`] answers it.
fn read(bytes: &[u8]) -> crate::Result<Value> {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).map_err(archive_failure)?;
    let mut layout = Layout::default();
    let mut rest = bytes;
    loop {
        let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
        match now.is_empty() {
            true => reader.end(),
            false => reader.feed(now).map_err(archive_failure)?,
        }
        while let Some(event) = reader.next_event().map_err(archive_failure)? {
            layout.event(event);
        }
        if now.is_empty() {
            break;
        }
        rest = later;
    }
    let root = match reader.root() {
        Some(_) => json!("header"),
        None => Value::Null,
    };
    let frames = reader
        .seek_table()
        .map(|table| table.entries().to_vec())
        .unwrap_or_default();
    let mut verifier = db::backup::Verifier::new(false);
    let mut file = verifier.file().map_err(backup_failure)?;
    let links_first = match file.feed(bytes) {
        Ok(()) => file.finish().is_ok(),
        Err(_) => false,
    };
    let names = &layout.names;
    let named = |id: &Cid| names.get(id).cloned().unwrap_or_else(|| id.to_string());
    let mut sections: Vec<String> = Vec::new();
    for section in &layout.sections {
        let label = section.label(named);
        if sections.last() != Some(&label) {
            sections.push(label);
        }
    }
    let versions: Vec<Value> = layout
        .versions
        .iter()
        .map(|(collection, active)| json!({ "collection": named(collection), "active": active }))
        .collect();
    let fields: serde_json::Map<String, Value> = layout
        .fields
        .iter()
        .map(|(collection, fields)| (named(collection), json!(fields)))
        .collect();
    Ok(json!({
        "root": root,
        "frames": frames.len(),
        "framesAlone": frames_alone(bytes, &frames),
        "linksFirst": links_first,
        "blocksOnce": !layout.twice,
        "layout": sections,
        "versions": versions,
        "policies": layout.policies,
        "lenses": layout.lenses,
        "relationships": layout.relationships,
        "fields": fields,
    }))
}

/// One section of the file, before collections are named.
enum Section {
    Header,
    Blocks(Option<Cid>),
    State(&'static str),
    Doc(Cid),
    Coll(Cid),
    Trailer,
}

/// Names a collection by its definition's CID.
trait NameCallback: Fn(&Cid) -> String {}

impl<CallbackImplementation> NameCallback for CallbackImplementation where
    CallbackImplementation: Fn(&Cid) -> String + ?Sized
{
}

impl Section {
    fn label(&self, named: impl NameCallback) -> String {
        match self {
            Section::Header => "header".into(),
            Section::Blocks(None) => "blocks".into(),
            Section::Blocks(Some(collection)) => format!("blocks {}", named(collection)),
            Section::State(kind) => (*kind).into(),
            Section::Doc(collection) => format!("doc {}", named(collection)),
            Section::Coll(collection) => format!("coll {}", named(collection)),
            Section::Trailer => "trailer".into(),
        }
    }
}

/// What the reader met, in order.
#[derive(Default)]
struct Layout {
    sections: Vec<Section>,
    /// Each collection's name, by its definition block's CID.
    names: RapidHashMap<Cid, String>,
    /// Each version's collection, by the version's CID string.
    version_collections: RapidHashMap<String, Cid>,
    /// The collection of the doc or coll record the blocks follow.
    current: Option<Cid>,
    versions: Vec<(Cid, bool)>,
    policies: usize,
    lenses: usize,
    relationships: Vec<String>,
    fields: BTreeMap<Cid, BTreeSet<String>>,
    /// Every block's CID.
    seen: RapidHashSet<Cid>,
    /// Whether a block came twice.
    twice: bool,
}

impl Layout {
    fn event(&mut self, event: Event) {
        match event {
            Event::Header(_) => self.sections.push(Section::Header),
            Event::Block { cid, bytes } => self.block(cid, &bytes),
            Event::Unknown { .. } => self.block_of(None),
            Event::Record(Record::Doc(doc)) => {
                self.current = Some(doc.collection_id);
                self.sections.push(Section::Doc(doc.collection_id));
            }
            Event::Record(Record::Coll(coll)) => {
                self.current = Some(coll.collection_id);
                self.sections.push(Section::Coll(coll.collection_id));
            }
            Event::Record(Record::State(state)) => {
                self.current = None;
                let kind = match state {
                    StateRecord::Version(version) => {
                        self.version_collections
                            .insert(version.version_id.to_string(), version.collection_id);
                        self.versions.push((version.collection_id, version.active));
                        "version"
                    }
                    StateRecord::Policy(_) => {
                        self.policies += 1;
                        "policy"
                    }
                    StateRecord::Lens(_) => {
                        self.lenses += 1;
                        "lens"
                    }
                    StateRecord::Relationship(relationship) => {
                        self.relationships.push(relationship.relation);
                        "relationship"
                    }
                    StateRecord::Awaited(_) => "awaited",
                };
                self.sections.push(Section::State(kind));
            }
            Event::Record(_) => {}
            Event::Trailer { .. } => self.sections.push(Section::Trailer),
            Event::End => {}
        }
    }

    fn block(&mut self, cid: Cid, bytes: &[u8]) {
        self.twice |= !self.seen.insert(cid);
        let Ok(block) = Block::from_dag_cbor(bytes) else {
            return self.block_of(None);
        };
        if let CrdtDelta::CollectionDefinition(definition) = &block.delta {
            if let Some(name) = &definition.name {
                self.names.insert(cid, name.clone());
            }
        }
        let collection = block
            .delta
            .collection_version_id()
            .and_then(|version| self.version_collections.get(version).copied());
        if let (CrdtDelta::Composite(_), Some(collection)) = (&block.delta, collection) {
            let fields = self.fields.entry(collection).or_default();
            for link in block.links.iter().flatten() {
                fields.insert(link.name.clone());
            }
        }
        self.block_of(collection);
    }

    /// A block of `collection`, when it names one: part of the document or
    /// collection before it when that is its collection.
    fn block_of(&mut self, collection: Option<Cid>) {
        match self.current {
            Some(current) if collection.is_none_or(|collection| collection == current) => {}
            Some(_) => self.sections.push(Section::Blocks(collection)),
            None => self.sections.push(Section::Blocks(None)),
        }
    }
}

/// Whether each frame of `bytes` decompresses on its own, from where the
/// seek table `frames` puts it, to the size the table gives.
fn frames_alone(bytes: &[u8], frames: &[SeekTableEntry]) -> bool {
    let mut at = 0usize;
    frames.iter().all(|entry| {
        let end = at + entry.compressed as usize;
        let Some(frame) = bytes.get(at..end) else {
            return false;
        };
        at = end;
        let Ok(mut alone) = FrameReader::new(car::MAX_FRAME) else {
            return false;
        };
        if alone.feed(frame).is_err() {
            return false;
        }
        alone.end();
        matches!(
            alone.next_frame(),
            Ok(Some((decompressed, read)))
                if read == *entry && decompressed.len() == entry.uncompressed as usize
        )
    })
}
