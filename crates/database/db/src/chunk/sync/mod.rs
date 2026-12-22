//! Keeps a parent's chunk documents in step with its text, in the parent's transaction.

mod lookup;
mod prefetch;
mod remove;
mod write;

pub(crate) use lookup::Stored;
pub(crate) use prefetch::embedding_requests;
pub(crate) use remove::{purge, remove, remove_superseded};
pub(crate) use write::chunk_document;

use std::sync::Arc;

use defra_core::encryption::EncryptionConfig;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::error::{QueryError, Result};
use query::mutator::DerivedWrite;
use query::prepared::PreparedInputMemo;
use rapidhash::RapidHashSet;
use schema::{CType, CollectionVersion};

use crate::chunk::hash::distinct;
use crate::chunk::owner::ChunkOwner;
use crate::collection::Collection;
use crate::database::DB;
use crate::event::emission::{FollowedParent, TxnBroadcaster};
use crate::index::IndexManager;
use crate::txn::DbTxn;

/// A chunk document a parent's delete purged here, named for its change notice.
pub(crate) struct PurgedChunk {
    pub(crate) collection: Collection,
    pub(crate) doc_id: document::DocID,
}

// As JSON, the form filtered replication matches against.
fn json(doc: &Document) -> Option<serde_json::Value> {
    Some(serde_json::Value::Object(
        doc.to_map().ok()?.into_iter().collect(),
    ))
}

/// The chunk documents one field's new text needs.
pub(crate) struct FieldChunks {
    collection: String,
    field: String,
    chunk_collection: String,
    chunks: Vec<(String, String)>,
    text: bool,
    encrypt: bool,
    /// The parent is protected, so its writer signs the chunks: a peer
    /// merges a chunk only from a signer who may update the parent.
    sign: bool,
}

fn ensure_text_chunk_plaintext(collection: &str, plan: &FieldChunks) -> Result<()> {
    if plan.text && plan.encrypt {
        return Err(QueryError::execution(format!(
            "@chunk on a Text CRDT field cannot be encrypted. Field: {collection}.{}",
            plan.field
        )));
    }
    Ok(())
}

/// Splits every chunked field this write sets to a text.
pub(crate) fn plan_chunks(
    schema: &CollectionVersion,
    doc: &Document,
    modified: Option<&RapidHashSet<String>>,
    encryption: Option<&EncryptionConfig>,
    cutters: &chunk_split::split::Cutters,
) -> Result<Vec<FieldChunks>> {
    let mut plans = Vec::new();
    for chunked in &schema.chunked_fields {
        let field = chunked.field_name.as_str();
        let written = match modified {
            Some(modified) => modified.contains(field),
            None => doc.get(field).is_some(),
        };
        if !written {
            continue;
        }
        // A text set to null uses no chunk, so its plan deletes them all.
        let chunks = match doc.get(field).and_then(NormalValue::as_str) {
            Some(text) => {
                let cutter = crate::chunk::chunk_cutter(&schema.name, chunked, cutters)
                    .map_err(|error| QueryError::execution(error.to_string()))?;
                let cut = cutter.cut(text);
                let chunks = distinct(&cut);
                // Peers refuse a chunk whose hash is not its text's, so a
                // cutter that misreports one must not get it stored here.
                if let Some(chunk) = chunks
                    .iter()
                    .find(|chunk| chunk.hash != chunk_split::hash::text_hash(&chunk.text))
                {
                    return Err(QueryError::execution(format!(
                        "@chunk cutter for {}.{field} returned a chunk whose hash {} is not its text's",
                        schema.name, chunk.hash
                    )));
                }
                chunks
                    .into_iter()
                    .map(|chunk| (chunk.text.clone(), chunk.hash.clone()))
                    .collect()
            }
            None => Vec::new(),
        };
        let is_text = schema
            .field_by_name(field)
            .is_some_and(|field| field.crdt_type == CType::Text);
        let plan = FieldChunks {
            collection: schema.name.clone(),
            field: field.to_string(),
            chunk_collection: chunked.collection(&schema.name),
            chunks,
            text: is_text,
            encrypt: encryption.is_some_and(|config| config.should_encrypt_field(field)),
            sign: schema.policy.is_some(),
        };
        ensure_text_chunk_plaintext(&schema.name, &plan)?;
        plans.push(plan);
    }
    Ok(plans)
}

/// Drops the plans of fields an update no longer writes. A text that did
/// not change keeps its chunks, and the parent's block has no link to name.
pub(crate) fn keep_written(plans: &mut Vec<FieldChunks>, written: &RapidHashSet<String>) {
    plans.retain(|plan| written.contains(&plan.field));
}

/// Marks the plans whose field the parent's next block encrypts, by
/// [`crate::block::builder::encrypts_field`]'s rule over `heads`, the parent's
/// heads before this update. The update's new blocks are encrypted that way,
/// so the chunks must be too. A create has no earlier blocks, so its plans
/// keep only the explicit config.
pub(crate) async fn inherit_encryption(
    plans: &mut [FieldChunks],
    collection: &str,
    blockstore: &datastore::NamespaceView,
    heads: &crate::block::builder::DocHeadsSnapshot,
) -> Result<()> {
    let mut doc_scope = crate::block::builder::DocScope::new(Some(heads), None);
    for plan in plans.iter_mut().filter(|plan| !plan.encrypt) {
        plan.encrypt = crate::block::builder::encrypts_field_at(
            blockstore,
            heads,
            &mut doc_scope,
            &plan.field,
        )
        .await
        .map_err(QueryError::execution)?;
        ensure_text_chunk_plaintext(collection, plan)?;
    }
    Ok(())
}

/// What a chunk write needs from the parent's write.
pub(crate) struct ChunkWrites<'a> {
    pub(crate) db: &'a DB,
    pub(crate) txn: &'a DbTxn,
    pub(crate) context: &'a RequestContext,
    pub(crate) prepared_inputs: Option<&'a PreparedInputMemo>,
    pub(crate) broadcaster: Option<&'a Arc<dyn TxnBroadcaster>>,
    pub(crate) follows: Option<FollowedParent>,
}

/// A chunk collection opened for writes in one transaction.
pub(crate) struct ChunkCollection {
    pub(crate) collection: Collection,
    pub(crate) datastore: datastore::NamespaceView,
    pub(crate) systemstore: datastore::NamespaceView,
    pub(crate) index_manager: IndexManager,
    index_name: String,
}

impl ChunkWrites<'_> {
    /// A filtered replicator decides each chunk by `parent`. A chunk has none of its fields.
    pub(crate) fn following(mut self, parent: FollowedParent) -> Self {
        self.follows = Some(parent);
        self
    }

    /// Makes the chunk documents match `plans`, encrypted as each plan says
    /// (see [`inherit_encryption`]); each new one names its field's link in `commit`.
    pub(crate) async fn sync_chunks(
        &self,
        parent_doc_id: &str,
        commit: &[u8],
        plans: Vec<FieldChunks>,
    ) -> Result<Vec<DerivedWrite>> {
        let links = defra_core::block::Block::from_dag_cbor(commit)
            .map_err(|e| QueryError::execution(format!("parent block: {e}")))?
            .links
            .unwrap_or_default();
        let mut missing = Vec::new();
        let mut first_miss = None;
        for plan in plans {
            let owner = ChunkOwner {
                collection: &plan.collection,
                field: &plan.field,
                doc_id: parent_doc_id,
            };
            let source = links
                .iter()
                .find(|link| link.name == plan.field)
                .map(|link| link.link);
            let target = self
                .open(&plan.chunk_collection)
                .await
                .map_err(|error| owner.name_in(error))?;
            let planned: RapidHashSet<&str> =
                plan.chunks.iter().map(|(_, hash)| hash.as_str()).collect();
            // TODO(https://github.com/sourcenetwork/defradb.rs/issues/3381): reuse trusts the vector of a chunk any peer sent.
            let stored = target
                .stored_of(parent_doc_id)
                .await
                .map_err(|error| owner.name_in(error))?;
            let settled = target
                .settle(
                    parent_doc_id,
                    &planned,
                    &stored,
                    source.as_ref(),
                    source.as_ref(),
                )
                .await
                .map_err(|error| owner.name_in(error))?;
            let mut docs = Vec::new();
            for (text, hash) in plan.chunks {
                if settled.held.contains(&hash) {
                    continue;
                }
                let mut doc = Self::chunk_document(&target, parent_doc_id, text, hash.clone())
                    .map_err(|error| owner.name_in(error))?;
                let named = match self
                    .imported_source(&target, parent_doc_id, &hash)
                    .map_err(|error| owner.name_in(error))?
                {
                    // The commit is the backup's, so the chunk must not wait for it to merge here.
                    Some(named) => {
                        crate::docid::map::set_block_doc_id_mapping(
                            &target.systemstore,
                            &named.to_string(),
                            parent_doc_id,
                        )
                        .await
                        .map_err(|e| owner.name_in(QueryError::execution(e.to_string())))?;
                        named
                    }
                    None => source.ok_or_else(|| {
                        owner.name_in(QueryError::execution("parent block has no field link"))
                    })?,
                };
                crate::chunk::source::set_source(&mut doc, &named)
                    .map_err(|e| owner.name_in(QueryError::execution(e.to_string())))?;
                if let Some(miss) = self
                    .embed(&target.collection, &mut doc)
                    .map_err(|error| owner.name_in(error))?
                {
                    first_miss.get_or_insert(miss);
                }
                docs.push((doc, hash));
            }
            missing.push((
                plan.collection,
                plan.field,
                target,
                settled.delete,
                plan.encrypt,
                plan.sign,
                docs,
            ));
        }
        // On a miss nothing is written; every miss is noted for one wave.
        if let Some(miss) = first_miss {
            return Err(QueryError::NeedsInput(miss));
        }
        let mut written = Vec::new();
        for (collection, field, target, unneeded, encrypt, sign, docs) in missing {
            let owner = ChunkOwner {
                collection: &collection,
                field: &field,
                doc_id: parent_doc_id,
            };
            for doc_short_id in unneeded {
                written.extend(
                    self.delete(&target, doc_short_id)
                        .await
                        .map_err(|error| owner.name_in(error))?,
                );
            }
            for (doc, hash) in docs {
                let write = self
                    .create(&target, parent_doc_id, doc, hash, encrypt, sign)
                    .await
                    .map_err(|error| owner.name_in(error))?;
                written.push(write);
            }
        }
        Ok(written)
    }

    /// Removes all chunk documents of `parent_doc_id` from this node's state,
    /// writing no chunk block: the parent's delete block is the only one
    /// replicated (`defra.chunk.replicate.delete.parent_only`). It returns what
    /// it purged, so the caller publishes one change notice per chunk.
    pub(crate) async fn delete_all(
        &self,
        parent: &CollectionVersion,
        parent_doc_id: &str,
    ) -> Result<Vec<PurgedChunk>> {
        let mut purged = Vec::new();
        for chunked in &parent.chunked_fields {
            let owner = ChunkOwner {
                collection: &parent.name,
                field: &chunked.field_name,
                doc_id: parent_doc_id,
            };
            purged.extend(
                self.delete_field(&owner, &chunked.collection(&parent.name))
                    .await
                    .map_err(|error| owner.name_in(error))?,
            );
        }
        Ok(purged)
    }

    async fn delete_field(
        &self,
        owner: &ChunkOwner<'_>,
        chunk_collection: &str,
    ) -> Result<Vec<PurgedChunk>> {
        let target = self.open(chunk_collection).await?;
        let mut purged = Vec::new();
        for doc_short_id in target.chunks_of(owner.doc_id).await? {
            if let Some(doc_id) = purge(&target, doc_short_id).await? {
                purged.push(PurgedChunk {
                    collection: target.collection.clone(),
                    doc_id,
                });
            }
        }
        Ok(purged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_planning_refuses_encryption_for_text_crdt_fields() {
        let schema = query::parse_sdl("type Note { body: String @chunk @crdt(type: text) }")
            .unwrap()
            .into_iter()
            .find(|collection| collection.name == "Note")
            .unwrap();
        let mut doc = Document::new(schema.clone());
        doc.set("body", NormalValue::String("plain text".into()))
            .unwrap();

        let cutters = chunk_split::split::Cutters::default();
        assert_eq!(
            plan_chunks(&schema, &doc, None, None, &cutters)
                .unwrap()
                .len(),
            1
        );
        let encryption = EncryptionConfig {
            encrypt_fields: vec!["body".into()],
            ..Default::default()
        };
        assert!(matches!(
            plan_chunks(&schema, &doc, None, Some(&encryption), &cutters),
            Err(QueryError::Execution(message))
                if message == "@chunk on a Text CRDT field cannot be encrypted. Field: Note.body"
        ));
    }

    /// A peer-written definition's cutter this node lacks refuses the write, rather than cut another way.
    #[test]
    fn a_write_to_a_field_whose_cutter_this_node_lacks_is_refused() {
        let cutters = chunk_split::split::Cutters::default();
        let mut schema = query::parse_sdl("type Note { body: String @chunk }")
            .unwrap()
            .into_iter()
            .find(|collection| collection.name == "Note")
            .unwrap();
        schema.chunked_fields[0].cutter = "scenes".into();
        let mut doc = Document::new(schema.clone());
        doc.set("body", NormalValue::String("plain text".into()))
            .unwrap();

        assert!(matches!(
            plan_chunks(&schema, &doc, None, None, &cutters),
            Err(QueryError::Execution(message))
                if message == "cannot cut or check the chunks of Note.body: @chunk cutter 'scenes' is not provided by this node, which provides 'text'. Upgrade the node to write or check these chunks"
        ));
    }

    /// A cutter that reports a hash other than its text's refuses the write,
    /// since peers would refuse the chunk.
    #[test]
    fn a_chunk_whose_hash_is_not_its_texts_is_refused() {
        struct Misreporting;
        impl chunk_split::split::Cutter for Misreporting {
            fn name(&self) -> &'static str {
                "misreporting"
            }
            fn version(&self) -> u32 {
                1
            }
            fn cut(&self, source: &str) -> Vec<chunk_split::split::Chunk> {
                vec![chunk_split::split::Chunk {
                    start: 0,
                    end: source.chars().count(),
                    text: source.to_string(),
                    hash: "00".repeat(32),
                }]
            }
        }
        let cutters = chunk_split::split::Cutters::new([chunk_split::split::Registration::new(
            "misreporting",
            |_| Misreporting,
        )])
        .unwrap();
        let mut schema = query::parse_sdl("type Note { body: String @chunk }")
            .unwrap()
            .into_iter()
            .find(|collection| collection.name == "Note")
            .unwrap();
        schema.chunked_fields[0].cutter = "misreporting".into();
        let mut doc = Document::new(schema.clone());
        doc.set("body", NormalValue::String("plain text".into()))
            .unwrap();

        assert!(matches!(
            plan_chunks(&schema, &doc, None, None, &cutters),
            Err(QueryError::Execution(message))
                if message.contains("returned a chunk whose hash")
        ));
    }

    /// A merge rebuild whose cutter reports a hash other than its text's is
    /// refused before any chunk is stored, as the write path refuses it.
    #[test]
    fn a_rebuilt_chunk_whose_hash_is_not_its_texts_is_refused() {
        struct Misreporting;
        impl chunk_split::split::Cutter for Misreporting {
            fn name(&self) -> &'static str {
                "misreporting"
            }
            fn version(&self) -> u32 {
                1
            }
            fn cut(&self, source: &str) -> Vec<chunk_split::split::Chunk> {
                vec![chunk_split::split::Chunk {
                    start: 0,
                    end: source.chars().count(),
                    text: source.to_string(),
                    hash: "00".repeat(32),
                }]
            }
        }
        let cutters = chunk_split::split::Cutters::new([chunk_split::split::Registration::new(
            "misreporting",
            |_| Misreporting,
        )])
        .unwrap();
        workers::block_on(async {
            let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
            let db = Arc::new(
                DB::from_arc_with_options(store, crate::DbOptions::default().with_cutters(cutters))
                    .unwrap(),
            );
            let schema = r#"type Note { body: String @chunk(cutter: "misreporting") }"#;
            db.add_collection(&defra_core::RequestContext::ambient(), schema)
                .await
                .unwrap();
            let collection = db.get_collection("Note").unwrap().unwrap();
            let mut doc = Document::new(collection.schema_arc());
            doc.set("body", NormalValue::String("Some text.".into()))
                .unwrap();
            let merging: cid::Cid = "bafyreidykglsfhoixmivffc5uwhcgshx4j465xwqntbmu43nb2dzqwfvae"
                .parse()
                .unwrap();
            let commits = [("body".to_string(), merging)];
            let mut head_write = storage::merge::head_set::Write::default();
            head_write.add(&crate::block::heads::document::name("body", &merging), 1);
            let mut heads = storage::merge::head_set::Set::default();
            heads.apply(&head_write);
            let doc_id = document::DocID::new_v0_from_seed("rebuilt chunk parent");
            let doc_id = doc_id.to_string();
            let txn = db.new_txn(false).await.unwrap();
            let error = crate::chunk::rebuild::reconcile(
                db.as_ref(),
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                crate::chunk::rebuild::MergedParent {
                    collection: &collection,
                    doc_short_id: 1,
                    doc_id: &doc_id,
                    doc: &doc,
                    commits: &commits,
                    heads: &heads,
                    encrypted: false,
                },
            )
            .await
            .unwrap_err();
            assert!(
                matches!(
                    &error,
                    crate::merge::merge_handler::MergeError::MergeFailed(message)
                        if message.contains(
                            "@chunk cutter for Note.body returned a chunk whose hash"
                        )
                ),
                "{error}"
            );
            let chunks = db.get_collection("Note__body_chunk").unwrap().unwrap();
            let stored = chunks
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap();
            assert!(stored.is_empty(), "{stored:?}");
            txn.discard().unwrap();
        })
        .unwrap();
    }
}
