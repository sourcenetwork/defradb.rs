use car::record::{PolicyRef, Record, StateRecord};
use car::{ArchiveReader, ArchiveWriter, Event, FrameWriter, ReaderOptions, WriterOptions};
use cid::Cid;
use defra_core::block::{generate_cid_from_bytes, Block, CrdtDelta, Encryption, Signature};
use defra_core::block_signature::{SignatureHeader, SignatureType};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use crate::test_case::State;

/// Damages a backup the test wrote, as a cut-off copy, a bad disk or a
/// careless or hostile tool would. First writes it again, a valid file,
/// with every rewrite asked for:
/// - `keys_dropped`: every encryption block left out, so no block whose
///   fields it opens finds its key;
/// - `prelude_padding`: that many bytes of blocks no node reads, right after
///   the header, before the definitions end;
/// - `stray_signatures`: that many signatures no block names, after the
///   first document record;
/// - `unsigned`: every signature dropped; the first block that named one
///   is kept as the capture `unsigned`;
/// - `late_block`: a block no record names, just before the trailer, kept
///   as the capture `lateBlock`;
/// - `end_padding`: that many bytes of blocks no record names, that do not
///   compress, just before the trailer;
/// - `version_policy`: each version record without a policy given this one;
/// - `version_collection`: each version record's collection replaced by the
///   collection ID captured under this name;
/// - `version_branchable`: each version record marked `@branchable`, as a
///   file written before a definition block carried the flag (or by a tool
///   that leaves it to the record) has it;
/// - `version_relations_dropped`: each version record's relation metadata and
///   field order cleared, as a file written before those keys existed;
/// - `relationship_object`: each relationship record's document replaced by
///   the capture of that name;
/// - `relationship_relation`: each relationship record's relation replaced
///   by this one;
/// - `policy_late`: each policy record moved to after the first document
///   record;
/// - `forge_genesis`: each document record whose heads hold no genesis
///   given the genesis of the first document whose heads hold its own,
///   that genesis block written again right after the record;
/// - `tamper_block`: the first block after the first document record with
///   its last byte flipped under the CID it had, kept as the capture
///   `tampered`; every other section as it was;
/// - `forge_coll`: each document record whose heads hold no genesis written
///   as a collection record of its collection with the same heads;
/// - `forge_parent`: the head of the first document record whose heads hold
///   no genesis replaced by a commit merging it with a parent the file does
///   not hold, written right after that head; the commit and the parent kept
///   as the captures `forged` and `ghost`;
/// - `forge_parent_later`: the same for the second such document record, so
///   an earlier document can fail on its own first;
/// - `missing_head_on_first`: a head no block in the file holds added to the
///   first document record's heads, kept as the capture `missingHead`, so
///   its head lookup is awaited while later documents merge;
/// - `missing_head_on_last`: the same for the last document record, kept as
///   the capture `missingHeadLast`;
/// - `missing_later_genesis`: the last document record's genesis replaced by
///   a block the file does not hold, so its head lookup fails after the
///   earlier documents' heads are queued to merge;
/// - `cut_before_trailer`: each section a frame of its own, and the file
///   ended before the trailer, the section before it left out with it, so
///   an import reads every frame but the last and stops for want of a
///   trailer;
/// - `tamper_seal`: the trailer's seal kept with one bit of its signature
///   flipped, so the seal no longer covers the file's claims and nothing
///   else in the file changes (`defra.backup.car.seal.verify`);
/// - `cut_after_document_blocks`: each section a frame of its own, and the
///   file ended after the first document record and this many blocks after
///   it, before any later record: an import reads those blocks and a full
///   write batch of them is stored, with the document's genesis mark, while
///   its head is never merged;
/// - `two_records_one_head`: the first two document records with a head
///   past their genesis both name the second's head, whose block is written
///   just before the trailer, so two records claim a head the file has not
///   delivered yet; the head is kept as the capture `repeatedHead`;
/// - `frame_each_section`: each section a frame of its own, the file whole,
///   so an import applies it a section at a time as its frames arrive;
/// - `forge_relationship_last`: a copy of the last relationship record, its
///   object replaced by the capture of that name, added right after it, so
///   a file holding 64 relationships or more holds the forgery past its
///   first 64.
///
/// Then keeps only its first `keep` bytes, and flips every bit of its middle
/// byte when `flip_middle` is set. The damaged copy is kept under `into`,
/// leaving `file` whole, or over `file` when `into` is empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DamageBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub into: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<usize>,
    #[serde(default)]
    pub flip_middle: bool,
    #[serde(default)]
    pub keys_dropped: bool,
    #[serde(default)]
    pub prelude_padding: usize,
    #[serde(default)]
    pub stray_signatures: usize,
    #[serde(default)]
    pub unsigned: bool,
    #[serde(default)]
    pub late_block: bool,
    #[serde(default)]
    pub end_padding: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_policy: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_collection: Option<String>,
    #[serde(default)]
    pub version_branchable: bool,
    #[serde(default)]
    pub version_relations_dropped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_object: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_relation: Option<String>,
    #[serde(default)]
    pub policy_late: bool,
    #[serde(default)]
    pub forge_genesis: bool,
    #[serde(default)]
    pub tamper_block: bool,
    #[serde(default)]
    pub forge_coll: bool,
    #[serde(default)]
    pub forge_parent: bool,
    #[serde(default)]
    pub forge_parent_later: bool,
    #[serde(default)]
    pub missing_head_on_first: bool,
    #[serde(default)]
    pub missing_head_on_last: bool,
    #[serde(default)]
    pub missing_later_genesis: bool,
    #[serde(default)]
    pub cut_before_trailer: bool,
    #[serde(default)]
    pub tamper_seal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_after_document_blocks: Option<usize>,
    #[serde(default)]
    pub two_records_one_head: bool,
    #[serde(default)]
    pub frame_each_section: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_relationship_last: Option<String>,
}

impl DamageBackup {
    fn rewrites(&self) -> bool {
        self.keys_dropped
            || self.prelude_padding > 0
            || self.stray_signatures > 0
            || self.unsigned
            || self.late_block
            || self.end_padding > 0
            || self.version_policy.is_some()
            || self.version_collection.is_some()
            || self.version_branchable
            || self.version_relations_dropped
            || self.relationship_object.is_some()
            || self.relationship_relation.is_some()
            || self.policy_late
            || self.forge_genesis
            || self.forge_coll
            || self.forge_parent
            || self.forge_parent_later
            || self.missing_head_on_first
            || self.missing_head_on_last
            || self.missing_later_genesis
            || self.cut_before_trailer
            || self.tamper_seal
            || self.cut_after_document_blocks.is_some()
            || self.two_records_one_head
            || self.frame_each_section
            || self.forge_relationship_last.is_some()
    }
}

impl Action for DamageBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let path = state
            .backups
            .path(&self.file, false)
            .unwrap_or_else(|e| panic!("no backup directory: {e}"));
        let mut bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        if self.rewrites() {
            let capture_string = |name: &String, what: &str| match state.captures.get(name) {
                Some(Value::String(value)) => value.clone(),
                other => panic!("capture {name} is not a {what}: {other:?}"),
            };
            let object = self
                .relationship_object
                .as_ref()
                .map(|name| capture_string(name, "document ID"));
            let forged_object = self
                .forge_relationship_last
                .as_ref()
                .map(|name| capture_string(name, "relationship object"));
            let version_collection = self.version_collection.as_ref().map(|name| {
                let value = capture_string(name, "collection ID");
                Cid::try_from(value.as_str())
                    .unwrap_or_else(|e| panic!("capture {name} is not a collection CID: {e}"))
            });
            let mut captured = Vec::new();
            bytes = rewrite(
                self,
                object.as_deref(),
                forged_object.as_deref(),
                version_collection.as_ref(),
                &bytes,
                &mut captured,
            )
            .unwrap_or_else(|e| panic!("rewrite {}: {e}", path.display()));
            capture(state, captured);
        }
        if self.tamper_block {
            let mut captured = Vec::new();
            bytes = tamper(&bytes, &mut captured)
                .unwrap_or_else(|e| panic!("tamper {}: {e}", path.display()));
            capture(state, captured);
        }
        if let Some(keep) = self.keep {
            bytes.truncate(keep);
        }
        if self.flip_middle {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0xff;
        }
        let into = match self.into.is_empty() {
            true => path,
            false => state
                .backups
                .path(&self.into, false)
                .unwrap_or_else(|e| panic!("no backup directory: {e}")),
        };
        std::fs::write(&into, bytes).unwrap_or_else(|e| panic!("write {}: {e}", into.display()));
    }
}

fn capture(state: &mut State, captured: Vec<(&'static str, Cid)>) {
    for (name, cid) in captured {
        state
            .captures
            .insert(name.to_owned(), Value::String(cid.to_string()));
    }
}

/// The backup `bytes` framed again section by section, as the writer would,
/// but with the first block after the first document record holding other
/// bytes than its CID names: the writer refuses such a block, so the
/// sections are framed here. That CID goes in `captured` as `tampered`.
fn tamper(bytes: &[u8], captured: &mut Vec<(&'static str, Cid)>) -> car::Result<Vec<u8>> {
    let options = WriterOptions::default();
    let mut frames = FrameWriter::new(options.frame_target, options.compression_level)?;
    let mut out = Vec::new();
    let mut after_doc = false;
    let section = |frames: &mut FrameWriter, cid: Option<&Cid>, body: &[u8]| {
        let mut item = cid.map(Cid::to_bytes).unwrap_or_default();
        item.extend_from_slice(body);
        let mut piece = Vec::with_capacity(item.len() + 10);
        car::encode_varint(item.len() as u64, &mut piece);
        piece.extend_from_slice(&item);
        frames.section(&piece)
    };
    for event in events(bytes)? {
        let (cid, body) = match event {
            Event::Header(header) => {
                let body = header.encode()?;
                let cid = car::record_cid(&body)?;
                let root = car::CarHeader::new(cid).encode()?;
                out.extend(section(&mut frames, None, &root)?);
                (cid, body)
            }
            Event::Block { cid, mut bytes } => {
                if after_doc && captured.is_empty() {
                    if let Some(last) = bytes.last_mut() {
                        *last ^= 0x01;
                    }
                    captured.push(("tampered", cid));
                }
                (cid, bytes)
            }
            Event::Record(record) => {
                after_doc |= matches!(record, Record::Doc(_));
                let body = record.encode()?;
                (car::record_cid(&body)?, body)
            }
            Event::Trailer { record, cid } => (cid, record.encode()?),
            Event::Unknown { .. } | Event::End => continue,
        };
        out.extend(section(&mut frames, Some(&cid), &body)?);
    }
    out.extend(frames.finish()?.0);
    Ok(out.concat())
}

/// Whether `bytes` are an encryption block, told apart as the import tells
/// them: neither a block nor a signature, and an encryption block's shape.
fn is_encryption(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes).is_err()
        && serde_ipld_dagcbor::from_slice::<Signature>(bytes).is_err()
        && Encryption::from_dag_cbor(bytes).is_ok()
}

fn is_signature(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes).is_err()
        && serde_ipld_dagcbor::from_slice::<Signature>(bytes).is_ok()
}

/// The largest block a padding writes.
const PAD_BLOCK: usize = 1 << 20;

/// Blocks no node reads, `total` bytes together, each its own: `seed` and a
/// counter fill them, so they compress unless `noisy`, when a xorshift
/// stream does.
fn padding(total: usize, seed: u8, noisy: bool) -> Vec<(Cid, Vec<u8>)> {
    let mut blocks = Vec::new();
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(seed);
    let mut left = total;
    let mut count = 0u32;
    while left > 0 {
        let size = left.clamp(4, PAD_BLOCK);
        let mut bytes = vec![seed; size];
        bytes[..4].copy_from_slice(&count.to_be_bytes());
        if noisy {
            for byte in bytes.iter_mut().skip(4) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *byte = state as u8;
            }
        }
        let cid = generate_cid_from_bytes(&bytes).expect("a CID for padding");
        blocks.push((cid, bytes));
        left = left.saturating_sub(size);
        count += 1;
    }
    blocks
}

/// Signatures no block names, `count` of them, each its own.
fn stray_signatures(count: usize) -> Vec<(Cid, Vec<u8>)> {
    (0..count)
        .map(|index| {
            let signature = Signature {
                header: SignatureHeader::new(
                    SignatureType::ES256K,
                    (index as u64).to_be_bytes().to_vec(),
                ),
                value: vec![0; 64],
            };
            let bytes = serde_ipld_dagcbor::to_vec(&signature).expect("a signature encodes");
            let cid = generate_cid_from_bytes(&bytes).expect("a CID for a signature");
            (cid, bytes)
        })
        .collect()
}

fn events(bytes: &[u8]) -> car::Result<Vec<Event>> {
    let mut reader = ArchiveReader::new(ReaderOptions::default())?;
    let mut events = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (now, later) = rest.split_at(reader.input_room().clamp(1, rest.len()));
        reader.feed(now)?;
        while let Some(event) = reader.next_event()? {
            events.push(event);
        }
        rest = later;
    }
    events.extend(reader.finish()?);
    Ok(events)
}

/// The backup `bytes` written again, a valid file, with `damage`'s rewrites;
/// `object` and `forged_object` are the captures `relationship_object` and
/// `forge_relationship_last` name; the CIDs it keeps as captures go in
/// `captured`.
fn rewrite(
    damage: &DamageBackup,
    object: Option<&str>,
    forged_object: Option<&str>,
    version_collection: Option<&Cid>,
    bytes: &[u8],
    captured: &mut Vec<(&'static str, Cid)>,
) -> car::Result<Vec<u8>> {
    // A cut file has a frame a section, so every section before the cut is a
    // whole frame a reader applies.
    let cut = damage.cut_before_trailer || damage.cut_after_document_blocks.is_some();
    let options = match cut || damage.frame_each_section {
        true => WriterOptions {
            frame_target: 1,
            ..WriterOptions::default()
        },
        false => WriterOptions::default(),
    };
    let mut writer = ArchiveWriter::new(options)?;
    let mut out = Vec::new();
    let mut late_policies: Vec<Record> = Vec::new();
    let mut first_doc = true;
    let mut doc_blocks = 0usize;
    let mut repeated_head: Option<Cid> = None;
    let mut repeated_block: Option<(Cid, Vec<u8>)> = None;
    let all = events(bytes)?;
    // Two documents name the second one's head, whose block leaves its place
    // for the trailer.
    if damage.two_records_one_head {
        let mut docs = all.iter().filter_map(|event| match event {
            Event::Record(Record::Doc(doc)) if !doc.heads.contains(&doc.genesis) => Some(doc),
            _ => None,
        });
        let target = docs.nth(1).map(|doc| doc.heads[0]);
        repeated_head = target;
        if let Some(head) = target {
            captured.push(("repeatedHead", head));
        }
    }
    let mut renamed_first = false;
    // The genesis a forged record names, with its block.
    let fresh: Option<(Cid, Vec<u8>)> = damage
        .forge_genesis
        .then(|| {
            all.iter().find_map(|event| match event {
                Event::Record(Record::Doc(doc)) if doc.heads.contains(&doc.genesis) => {
                    Some(doc.genesis)
                }
                _ => None,
            })
        })
        .flatten()
        .and_then(|genesis| {
            all.iter().find_map(|event| match event {
                Event::Block { cid, bytes } if *cid == genesis => Some((*cid, bytes.clone())),
                _ => None,
            })
        });
    let mut forged_block: Option<(Cid, Vec<u8>)> = None;
    let last_document = all
        .iter()
        .filter(|event| matches!(event, Event::Record(Record::Doc(_))))
        .count();
    let mut documents = 0usize;
    let missing_genesis = damage.missing_later_genesis.then(|| {
        generate_cid_from_bytes(b"a genesis the backup leaves out").expect("a CID for the genesis")
    });
    let missing_head = damage.missing_head_on_first.then(|| {
        generate_cid_from_bytes(b"a head the backup leaves out").expect("a CID for the head")
    });
    let missing_head_last = damage.missing_head_on_last.then(|| {
        generate_cid_from_bytes(b"a last head the backup leaves out")
            .expect("a CID for the last head")
    });
    let forged = (damage.forge_parent || damage.forge_parent_later)
        .then(|| forge_parent(&all, damage.forge_parent_later))
        .flatten();
    if let Some(forged) = &forged {
        captured.extend([("forged", forged.cid), ("ghost", forged.ghost)]);
    }
    let last_relationship = all
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Record(Record::State(StateRecord::Relationship(_)))
            )
        })
        .count();
    let mut relationships = 0usize;
    for event in all {
        if let Some(limit) = damage.cut_after_document_blocks {
            if !first_doc
                && doc_blocks >= limit
                && !matches!(event, Event::Unknown { .. } | Event::End)
            {
                break;
            }
        }
        let mut chunks = Vec::new();
        match event {
            Event::Header(header) => {
                chunks.extend(writer.header(&header)?);
                for (cid, bytes) in padding(damage.prelude_padding, 0x5a, false) {
                    chunks.extend(writer.block(&cid, &bytes)?);
                }
            }
            Event::Block { bytes, .. } if damage.keys_dropped && is_encryption(&bytes) => continue,
            Event::Block { bytes, .. } if damage.unsigned && is_signature(&bytes) => continue,
            Event::Block { cid, bytes } if repeated_head == Some(cid) => {
                repeated_block = Some((cid, bytes));
            }
            Event::Block { cid, bytes } => {
                if damage.unsigned
                    && !captured.iter().any(|(name, _)| *name == "unsigned")
                    && Block::from_dag_cbor(&bytes).is_ok_and(|block| block.signature.is_some())
                {
                    captured.push(("unsigned", cid));
                }
                chunks.extend(writer.block(&cid, &bytes)?);
                if let Some(forged) = forged.as_ref().filter(|forged| forged.head == cid) {
                    chunks.extend(writer.block(&forged.cid, &forged.bytes)?);
                }
                if !first_doc && damage.cut_after_document_blocks.is_some() {
                    doc_blocks += 1;
                }
            }
            Event::Record(Record::Doc(doc))
                if damage.forge_coll && !doc.heads.contains(&doc.genesis) =>
            {
                let coll = car::record::CollRecord::new(doc.collection_id, doc.heads.clone());
                chunks.extend(writer.record(&Record::Coll(coll))?);
            }
            Event::Record(Record::State(StateRecord::Policy(policy))) if damage.policy_late => {
                late_policies.push(Record::State(StateRecord::Policy(policy)));
                continue;
            }
            Event::Record(mut record) => {
                if let (Record::Doc(doc), Some((genesis, block))) = (&mut record, &fresh) {
                    if !doc.heads.contains(&doc.genesis) {
                        doc.genesis = *genesis;
                        forged_block = Some((*genesis, block.clone()));
                    }
                }
                if let (Record::Doc(doc), Some(forged)) = (&mut record, &forged) {
                    for head in doc.heads.iter_mut().filter(|head| **head == forged.head) {
                        *head = forged.cid;
                    }
                }
                if let Record::Doc(doc) = &mut record {
                    documents += 1;
                    if documents == 1 {
                        if let Some(ghost) = missing_head {
                            if !doc.heads.contains(&ghost) {
                                doc.heads.push(ghost);
                                doc.heads.sort_by_key(Cid::to_string);
                                captured.push(("missingHead", ghost));
                            }
                        }
                    }
                    if documents == last_document {
                        if let Some(genesis) = missing_genesis {
                            doc.genesis = genesis;
                        }
                        if let Some(ghost) = missing_head_last {
                            if !doc.heads.contains(&ghost) {
                                doc.heads.push(ghost);
                                doc.heads.sort_by_key(Cid::to_string);
                                captured.push(("missingHeadLast", ghost));
                            }
                        }
                    }
                }
                match &mut record {
                    Record::State(StateRecord::Version(version)) => {
                        if let Some(collection_id) = version_collection {
                            version.collection_id = *collection_id;
                        }
                        if damage.version_branchable {
                            version.branchable = true;
                        }
                        if let (None, Some((id, resource))) =
                            (&version.policy, &damage.version_policy)
                        {
                            version.policy = Some(PolicyRef {
                                id: id.clone(),
                                resource: resource.clone(),
                            });
                        }
                        if damage.version_relations_dropped {
                            version.relations.clear();
                            version.field_order.clear();
                        }
                    }
                    Record::State(StateRecord::Relationship(relationship)) => {
                        if let Some(object) = object {
                            relationship.object = object.to_owned();
                        }
                        if let Some(relation) = &damage.relationship_relation {
                            relationship.relation = relation.clone();
                        }
                    }
                    _ => {}
                }
                if let (Record::Doc(doc), Some(head)) = (&mut record, repeated_head) {
                    if !doc.heads.contains(&doc.genesis) && !renamed_first {
                        doc.heads = vec![head];
                        renamed_first = true;
                    }
                }
                let doc = matches!(record, Record::Doc(_));
                chunks.extend(writer.record(&record)?);
                if let Some((cid, bytes)) = forged_block.take() {
                    chunks.extend(writer.block(&cid, &bytes)?);
                }
                if let (Record::State(StateRecord::Relationship(relationship)), Some(object)) =
                    (&record, forged_object)
                {
                    relationships += 1;
                    if relationships == last_relationship {
                        let mut forgery = relationship.clone();
                        forgery.object = object.to_owned();
                        let forgery = Record::State(StateRecord::Relationship(forgery));
                        chunks.extend(writer.record(&forgery)?);
                    }
                }
                if doc && first_doc {
                    first_doc = false;
                    for (cid, bytes) in stray_signatures(damage.stray_signatures) {
                        chunks.extend(writer.block(&cid, &bytes)?);
                    }
                    for record in late_policies.drain(..) {
                        chunks.extend(writer.record(&record)?);
                    }
                }
            }
            Event::Trailer { .. } if cut => break,
            Event::Trailer { record, .. } if damage.tamper_seal => {
                // The trailer written again with its seal's signature one bit
                // off: the claims are the sections' own, so only the seal
                // fails (`defra.backup.car.seal.verify`).
                let mut seal = record.seal.clone().ok_or_else(|| {
                    car::Error::Seal("a file with no seal has none to tamper".to_owned())
                })?;
                let last = seal.value.last_mut().ok_or_else(|| {
                    car::Error::Seal("a seal holds no signature to tamper".to_owned())
                })?;
                *last ^= 0x01;
                chunks.extend(writer.finish_with(Some(&seal))?.chunks);
            }
            Event::Trailer { .. } => {
                if let Some((cid, bytes)) = repeated_block.take() {
                    chunks.extend(writer.block(&cid, &bytes)?);
                }
                if damage.late_block {
                    let (cid, bytes) = padding(64, 0x1a, false).remove(0);
                    captured.push(("lateBlock", cid));
                    chunks.extend(writer.block(&cid, &bytes)?);
                }
                for (cid, bytes) in padding(damage.end_padding, 0x3c, true) {
                    chunks.extend(writer.block(&cid, &bytes)?);
                }
                chunks.extend(writer.finish()?.chunks);
            }
            Event::Unknown { .. } | Event::End => continue,
        }
        out.extend(chunks.concat());
    }
    Ok(out)
}

/// A commit that merges a document's head with a parent no file holds.
struct ForgedParent {
    /// The head it replaces in its document's record.
    head: Cid,
    cid: Cid,
    bytes: Vec<u8>,
    /// The parent the file does not hold.
    ghost: Cid,
}

/// The head of the first (or, with `later`, the second) document record
/// whose heads hold no genesis, a document updated since it was created,
/// merged with a parent no file holds: the head's own commit, one priority
/// higher, naming both as its parents, unsigned.
fn forge_parent(all: &[Event], later: bool) -> Option<ForgedParent> {
    let block_of = |head: &Cid| {
        all.iter().find_map(|event| match event {
            Event::Block { cid, bytes } if cid == head => Block::from_dag_cbor(bytes).ok(),
            _ => None,
        })
    };
    // A document's composite head past its genesis: its field heads are
    // merged through it, never on their own. `later` skips the first such
    // document, so an earlier document can fail on its own first.
    let mut seen = 0usize;
    let (head, mut block) = all.iter().find_map(|event| match event {
        Event::Record(Record::Doc(doc)) => {
            let found = doc.heads.iter().find_map(|head| {
                let block = block_of(head)?;
                (*head != doc.genesis && matches!(block.delta, CrdtDelta::Composite(_)))
                    .then_some((*head, block))
            })?;
            seen += 1;
            (seen > usize::from(later)).then_some(found)
        }
        _ => None,
    })?;
    let ghost = generate_cid_from_bytes(b"a parent the backup leaves out").ok()?;
    let mut heads = vec![head, ghost];
    heads.sort_by_key(Cid::to_string);
    block.heads = Some(heads);
    block.delta.set_priority(block.delta.priority() + 1);
    block.signature = None;
    let bytes = block.to_dag_cbor().ok()?;
    let cid = generate_cid_from_bytes(&bytes).ok()?;
    Some(ForgedParent {
        head,
        cid,
        bytes,
        ghost,
    })
}
