use super::super::hook::{CompositeMergeHook, CompositePostCommitAction};
use super::*;
use blockstore::{Blockstore as _, DefraBlockstore};
use defra_core::block::{CollectionDeltaPayload, CompositeDeltaPayload, DAGLink, LwwDeltaPayload};
use defra_core::merge::MergeHandler as _;
use schema::CollectionVersion;
use storage::RegolithStore;

const USERS_SDL: &str = "type Users { name: String }";

#[test]
fn late_merge_cannot_displace_a_resynced_composite() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let handler = DbMergeHandler::new(db.clone(), Arc::new(DefraBlockstore::new(store, true)));
        let cid = Cid::default();
        let old = db.merged_composite_generation();
        let txn = db.new_txn(false).await.unwrap();
        db.invalidate_merged_composites_on_commit(&txn).unwrap();
        txn.force_commit().await.unwrap();

        let current = db.merged_composite_generation();
        assert!(current > old);
        handler.record_merged_composites(current, [cid]);
        assert!(handler.has_merged_composite(&cid));
        // The original merge resumes its post-commit work after re-sync.
        handler.clone().record_merged_composites(old, [cid]);
        assert!(handler.has_merged_composite(&cid));
    })
    .unwrap();
}

/// A purge or truncate returns only once its generation is final, however
/// long an earlier commit holds back the ordered callbacks: the re-sync the
/// caller starts next records at that generation.
#[test]
fn invalidation_commit_waits_for_its_ordered_generation_bump() {
    use regolith::sync::Event;
    use storage::corekv::OnCommit;

    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let earlier = db.new_txn(false).await.unwrap();
        earlier
            .systemstore()
            .unwrap()
            .set(b"earlier", b"commit")
            .await
            .unwrap();
        let (hook_entered, hook_release) = (Arc::clone(&entered), Arc::clone(&release));
        earlier
            .on_commit(OnCommit::OrderedAsync(Box::new(move || {
                Box::pin(async move {
                    hook_entered.set();
                    hook_release.wait().await;
                    Ok(())
                })
            })))
            .unwrap();

        let purge = async {
            entered.wait().await;
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(b"purge", b"commit")
                .await
                .unwrap();
            db.invalidate_merged_composites_on_commit(&txn).unwrap();
            db.invalidate_merged_collections_on_commit(&txn).unwrap();
            let begun = (
                db.merged_composite_generation(),
                db.merged_collection_generation(),
            );
            let commit = txn.force_commit();
            futures::pin_mut!(commit);
            for _ in 0..64 {
                assert!(
                    futures::poll!(commit.as_mut()).is_pending(),
                    "the commit returned before its generation bump"
                );
                workers::yield_now().await;
            }
            release.set();
            commit.await.unwrap();
            assert_eq!(db.merged_composite_generation(), begun.0 + 1);
            assert_eq!(db.merged_collection_generation(), begun.1 + 1);
        };
        let (committed, ()) = futures::join!(earlier.force_commit(), purge);
        committed.unwrap();
    })
    .unwrap();
}

fn users_collection() -> schema::CollectionVersion {
    query::parse_sdl(USERS_SDL).unwrap().remove(0)
}

fn users_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().version_id);
    &ID
}

fn users_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().collection_id);
    &ID
}

/// The last encodable successor is itself a valid, though exhausted, tip.
/// A receiver that refuses it loses a committed update from another node.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn another_node_can_replay_the_last_writable_successor() {
    workers::block_on(async {
        use query::{QueryExecutor as _, QueryRequest, QueryRunner};

        let priority = u64::MAX - 2;
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_string(),
                priority,
                collection_version_id: users_version_id().to_string(),
                data: crate::block::builder::encode_value_as_cbor(&NormalValue::String(
                    "ada".to_string(),
                ))
                .unwrap(),
            }),
            vec![],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        let genesis = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let root = genesis.generate_cid().unwrap();
        let doc = crate::block::builder::derive_doc_id(&root);
        let mut successor = None;
        for writer in [true, false] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::from_arc(store.clone()).unwrap());
            db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
                .await
                .unwrap();
            let blocks = Arc::new(DefraBlockstore::new(store, true));
            let handler = DbMergeHandler::new(db.clone(), blocks.clone());
            let metadata = || BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
            blocks.put(&field_cid, &field.to_dag_cbor().unwrap()).await.unwrap();
            let bytes = genesis.to_dag_cbor().unwrap();
            blocks.put(&root, &bytes).await.unwrap();
            assert!(matches!(
                handler.handle_block(&root, &bytes, metadata()).await.unwrap(),
                MergeOutcome::Merged
            ));
            let runner = QueryRunner::with_provider(
                crate::LensedAutoCommitFetcher::new(db.clone()),
                crate::DbCollectionProvider::new_arc(db.clone()),
            )
            .with_mutator(Arc::new(crate::AutoCommitMutator::new(db)));
            if writer {
                let update = runner.execute(QueryRequest::new(format!(
                    r#"mutation {{ update_Users(docID: "{doc}", input: {{name: "bob"}}) {{ name }} }}"#
                ))).await;
                assert!(update.errors.is_empty(), "{:?}", update.errors);
                let history = runner.execute(QueryRequest::new(format!(
                    r#"{{ _commits(docID: "{doc}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
                ))).await;
                let cid: Cid = history.data.unwrap()["_commits"][0]["cid"].as_str().unwrap().parse().unwrap();
                let bytes = blocks.get(&cid).await.unwrap().unwrap();
                let head = Block::from_dag_cbor(&bytes).unwrap();
                assert_eq!(head.delta.priority(), u64::MAX - 1);
                let mut children = Vec::new();
                for link in head.links.as_deref().unwrap() {
                    children.push((link.link, blocks.get(&link.link).await.unwrap().unwrap()));
                }
                successor = Some((cid, bytes, children));
            } else {
                let (cid, bytes, children) = successor.take().unwrap();
                for (child, data) in children {
                    blocks.put(&child, &data).await.unwrap();
                }
                blocks.put(&cid, &bytes).await.unwrap();
                assert!(matches!(
                    handler.handle_block(&cid, &bytes, metadata()).await.unwrap(),
                    MergeOutcome::Merged
                ));
                let result = runner.execute(QueryRequest::new("{ Users { name } }")).await;
                assert_eq!(result.data.unwrap()["Users"][0]["name"], "bob");
            }
        }
    })
    .unwrap();
}

struct DriverFailure {
    kind: u8,
    root: Cid,
}

#[async_trait::async_trait]
impl CompositeMergeHook for DriverFailure {
    async fn on_protected_composite(
        &self,
        argument_0: &str,
        argument_1: &CollectionVersion,
        argument_2: &BlockMetadata<'_>,
        argument_3: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        self.on_protected_composite_merge(argument_0, argument_1, argument_2, argument_3)
            .await
            .map_err(crate::Error::from)
    }
}
impl DriverFailure {
    pub(crate) async fn on_protected_composite_merge(
        &self,
        _: &str,
        _: &CollectionVersion,
        _: &BlockMetadata<'_>,
        _: bool,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        Err(match self.kind {
            0 => MergeError::HistoryRequired,
            1 => MergeError::HistoryAborted(Box::new(HistoryRejection {
                root: self.root,
                context: [3; 32],
                generation: [4; 16],
                reason: "bad ancestor".into(),
                refusal: None,
            })),
            2 => MergeError::NeedsDecryptionKey(self.root),
            _ => MergeError::DepthExceeded {
                cid: self.root,
                depth: 99,
            },
        })
    }
}

/// A collection block layering `heads` over its links, at `priority`.
fn collection_block(
    documents: &[Cid],
    heads: &[Cid],
    priority: u64,
) -> (Cid, CollectionDeltaPayload, Block) {
    let payload = CollectionDeltaPayload {
        collection_version_id: users_version_id().to_string(),
        priority,
    };
    let block = Block::new(
        defra_core::block::CrdtDelta::Collection(payload.clone()),
        heads.to_vec(),
        documents
            .iter()
            .map(|cid| DAGLink::new("_head", *cid))
            .collect(),
    );
    let cid = block.generate_cid().unwrap();
    (cid, payload, block)
}

async fn user_heads(db: &DB) -> Vec<Cid> {
    let collection = db.get_collection("Users").unwrap().unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let heads = crate::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        collection.resolved_root_id(),
    )
    .await
    .unwrap();
    txn.discard().unwrap();
    heads.live
}

/// A reserved priority on a link is judged before any sibling link merges, so
/// a block naming one document that is fine and one that can never advance
/// leaves the first unmerged and installs no head.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_link_priority_is_judged_before_any_sibling_merges() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks.clone());

        let mut links = Vec::new();
        for priority in [1u64, u64::MAX] {
            let composite = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    status: 1,
                }),
                vec![],
                vec![],
            );
            let cid = composite.generate_cid().unwrap();
            blocks
                .put(&cid, &composite.to_dag_cbor().unwrap())
                .await
                .unwrap();
            links.push(cid);
        }

        let (cid, payload, block) = collection_block(&links, &[], 1);
        let doc = crate::block::builder::derive_doc_id(&links[0]);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let crate::Error::Merge(error) = handler
            .process_collection_delta(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap_err()
        else {
            panic!("a reserved link priority fails the collection block");
        };
        assert!(
            matches!(*error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(
            !handler.has_merged_composite(&links[0]),
            "the valid sibling must not merge before the refusal is judged"
        );
        assert!(user_heads(&db).await.is_empty());
    })
    .unwrap();
}

/// Fails only the document it names, so a root and its ancestor can differ.
struct FailOneDoc {
    doc: String,
    root: Cid,
}

#[async_trait::async_trait]
impl CompositeMergeHook for FailOneDoc {
    async fn on_protected_composite(
        &self,
        doc_id: &str,
        _: &CollectionVersion,
        _: &BlockMetadata<'_>,
        _: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        if doc_id != self.doc {
            return Ok(None);
        }
        Err(crate::Error::from(MergeError::HistoryAborted(Box::new(
            HistoryRejection {
                root: self.root,
                context: [3; 32],
                generation: [4; 16],
                reason: "bad ancestor".into(),
                refusal: None,
            },
        ))))
    }
}

/// A parent collection block whose own history is aborted stops the walk even
/// when the root is a later block: the root would otherwise install a head
/// over history this node refused.
#[test]
fn a_parent_history_abort_stops_the_root_from_installing_a_head() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks.clone());

        let ancestor_document = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let ancestor_document_cid = ancestor_document.generate_cid().unwrap();
        blocks
            .put(
                &ancestor_document_cid,
                &ancestor_document.to_dag_cbor().unwrap(),
            )
            .await
            .unwrap();
        handler.set_composite_merge_hook(Arc::new(FailOneDoc {
            doc: crate::block::builder::derive_doc_id(&ancestor_document_cid),
            root: ancestor_document_cid,
        }));

        let (ancestor_cid, _ancestor_payload, ancestor) =
            collection_block(&[ancestor_document_cid], &[], 1);
        blocks
            .put(&ancestor_cid, &ancestor.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let root_document = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 2,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let root_document_cid = root_document.generate_cid().unwrap();
        blocks
            .put(&root_document_cid, &root_document.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let (root_cid, root_payload, root) =
            collection_block(&[root_document_cid], &[ancestor_cid], 2);

        let doc = crate::block::builder::derive_doc_id(&root_document_cid);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let crate::Error::Merge(error) = handler
            .process_collection_delta(&root_cid, &root, &root_payload, &metadata, 0)
            .await
            .unwrap_err()
        else {
            panic!("the parent's abort fails the root");
        };
        assert!(matches!(*error, MergeError::HistoryAborted(_)), "{error:?}");

        assert!(user_heads(&db).await.is_empty());
    })
    .unwrap();
}

/// An optional read failure for one CID. All other reads reach the store.
struct FailingRead<B> {
    inner: B,
    failing: Option<Cid>,
}

#[async_trait::async_trait]
impl<B> blockstore::Blockstore for FailingRead<B>
where
    B: blockstore::Blockstore,
{
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        if self.failing.as_ref() == Some(cid) {
            return Err(blockstore::Error::Storage(storage::Error::Other(
                "link read failed".to_string(),
            )));
        }
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

async fn put_user(blocks: &DefraBlockstore, name: &str) -> (Cid, Cid) {
    let field = lww("name", users_version_id(), name);
    let field_cid = field.generate_cid().unwrap();
    blocks
        .put(&field_cid, &field.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let user = composite(users_version_id(), vec![DAGLink::new("name", field_cid)]);
    let cid = user.generate_cid().unwrap();
    blocks
        .put(&cid, &user.to_dag_cbor().unwrap())
        .await
        .unwrap();
    (cid, field_cid)
}

enum PreflightFailure {
    UnreadableLink,
    UnreadableField,
    MissingField,
}

/// A link that could not be judged is not a link that passed: the walk stops
/// before merging any sibling, so no document is committed under a head the
/// block cannot install.
#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn an_unreadable_link_does_not_allow_a_sibling_commit() {
    standalone_sibling_preflight(PreflightFailure::UnreadableLink);
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn an_unreadable_field_blocks_a_standalone_sibling_before_commit() {
    standalone_sibling_preflight(PreflightFailure::UnreadableField);
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn a_missing_field_blocks_a_standalone_sibling_before_commit() {
    standalone_sibling_preflight(PreflightFailure::MissingField);
}

fn standalone_sibling_preflight(failure: PreflightFailure) {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = DefraBlockstore::new(store, true);
        let (linked, field) = put_user(&blocks, "ada").await;
        let (sibling, _) = put_user(&blocks, "bob").await;
        let (failing, expected) = match failure {
            PreflightFailure::UnreadableLink => (
                Some(linked),
                format!("linked block {linked} could not be read"),
            ),
            PreflightFailure::UnreadableField => (
                Some(field),
                format!("linked field block {field} could not be read"),
            ),
            PreflightFailure::MissingField => {
                blocks.delete(&field).await.unwrap();
                (None, format!("linked field block {field} not held"))
            }
        };
        let reader = Arc::new(FailingRead {
            inner: blocks,
            failing,
        });
        let handler = DbMergeHandler::new(db.clone(), reader);
        let (cid, payload, block) = collection_block(&[sibling, linked], &[], 1);
        let metadata =
            BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false);
        let outcome = handler
            .process_collection_delta(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap();
        assert!(
            matches!(&outcome, MergeOutcome::Skipped { terminal: false, reason }
                if reason.starts_with(&expected)),
            "{outcome:?}"
        );
        assert!(
            !handler.has_merged_composite(&sibling),
            "a sibling must not merge while a link is unjudged"
        );
        assert!(user_heads(&db).await.is_empty());
    })
    .unwrap();
}

/// The sibling commits after preflight but before the collection head transaction.
/// Lose just the earlier composite's publication at that boundary, leaving its
/// ownership and the handler's merged marker intact.
#[derive(Clone)]
struct LosePublicationAfterCommit {
    db: Arc<DB>,
    linked: Cid,
}

impl CompositeMergeHook for LosePublicationAfterCommit {
    fn post_commit_action(
        &self,
        _: &str,
        _: &CollectionVersion,
        _: &BlockMetadata<'_>,
        _: Vec<acp::DerivedRelationship>,
    ) -> Option<Box<dyn CompositePostCommitAction>> {
        Some(Box::new(self.clone()))
    }
}

#[async_trait::async_trait]
impl CompositePostCommitAction for LosePublicationAfterCommit {
    async fn run(self: Box<Self>) -> crate::Result<()> {
        let txn = self.db.new_txn(false).await?;
        let doc = crate::block::builder::derive_doc_id(&self.linked);
        let owner = crate::docid::map::get_doc_ref(&txn.systemstore()?, &doc)
            .await?
            .expect("the first collection block published its document");
        let key =
            storage::keys::HeadstorePriorityKey::new(owner.doc_short_id, 1, self.linked).bytes();
        let heads = txn.headstore()?;
        assert!(heads.has(&key).await?);
        heads.delete(&key).await?;
        drop(heads);
        // A post-commit error is logged, not returned to the merge caller.
        txn.force_commit()
            .await
            .expect("remove publication before the head transaction");
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn stale_publication_after_a_sibling_commit_keeps_the_original_collection_head() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks.clone());
        let (linked, field) = put_user(&blocks, "ada").await;
        let (original, payload, block) = collection_block(&[linked], &[], 1);
        let metadata =
            BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false);
        assert_eq!(
            handler
                .process_collection_delta(&original, &block, &payload, &metadata, 0)
                .await
                .unwrap(),
            MergeOutcome::Merged
        );
        assert_eq!(user_heads(&db).await, [original]);

        blocks.delete(&field).await.unwrap();
        let (sibling, _) = put_user(&blocks, "bob").await;
        handler.set_composite_merge_hook(Arc::new(LosePublicationAfterCommit {
            db: db.clone(),
            linked,
        }));
        let (root, payload, block) = collection_block(&[sibling, linked], &[original], 2);
        let outcome = handler
            .process_collection_delta(&root, &block, &payload, &metadata, 0)
            .await
            .unwrap();

        assert!(
            handler.has_merged_composite(&sibling),
            "preflight must let the complete sibling commit"
        );
        assert_eq!(
            outcome,
            MergeOutcome::retryable_skip(format!("linked field block {field} not held"))
        );
        assert!(!handler.has_merged_collection(&root));
        assert_eq!(user_heads(&db).await, [original]);
    })
    .unwrap();
}

/// An unreadable link must not mask a readable sibling that can never advance:
/// the sibling is judged, and the block is refused for its own content rather
/// than skipped as merely incomplete.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn an_unreadable_link_does_not_mask_a_reserved_sibling() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store.clone(), true));

        let unreadable = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let unreadable_cid = unreadable.generate_cid().unwrap();
        blocks
            .put(&unreadable_cid, &unreadable.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let reserved = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: u64::MAX,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let reserved_cid = reserved.generate_cid().unwrap();
        blocks
            .put(&reserved_cid, &reserved.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let failing = Arc::new(FailingRead {
            inner: DefraBlockstore::new(store, true),
            failing: Some(unreadable_cid),
        });
        let handler = DbMergeHandler::new(db, failing);
        let (cid, payload, block) = collection_block(&[unreadable_cid, reserved_cid], &[], 1);
        let metadata =
            BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false);
        let crate::Error::Merge(error) = handler
            .process_collection_delta(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap_err()
        else {
            panic!("a reserved sibling fails the block");
        };
        assert!(
            matches!(*error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
    })
    .unwrap();
}

/// A reserved priority in a field block under a valid composite is judged
/// before that composite's sibling merges.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_field_priority_is_judged_before_any_sibling_merges() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store.clone(), true));
        let handler = DbMergeHandler::new(db, blocks.clone());

        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_string(),
                priority: u64::MAX,
                collection_version_id: users_version_id().to_string(),
                data: crate::block::builder::encode_value_as_cbor(&NormalValue::String(
                    "ada".to_string(),
                ))
                .unwrap(),
            }),
            vec![],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blocks
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let composite_cid = composite.generate_cid().unwrap();
        blocks
            .put(&composite_cid, &composite.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let readable = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let readable_cid = readable.generate_cid().unwrap();
        blocks
            .put(&readable_cid, &readable.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let (cid, payload, block) = collection_block(&[readable_cid, composite_cid], &[], 1);
        let doc = crate::block::builder::derive_doc_id(&readable_cid);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let crate::Error::Merge(error) = handler
            .process_collection_delta(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap_err()
        else {
            panic!("a reserved field fails the block");
        };
        assert!(
            matches!(*error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(!handler.has_merged_composite(&readable_cid));

        // Deliver the composite itself, bypassing collection preflight.
        let doc = crate::block::builder::derive_doc_id(&composite_cid);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let CrdtDelta::Composite(payload) = &composite.delta else {
            unreachable!()
        };
        let error = handler
            .process_composite_delta_merge(&composite_cid, &composite, payload, &metadata, false, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(!handler.has_merged_composite(&composite_cid));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_field_fails_before_a_missing_link_and_on_standalone_delivery() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String, city: String }",
        )
        .await
        .unwrap();
        let users = db.get_collection("Users").unwrap().unwrap();
        let version = &users.schema().version_id;
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks.clone());
        let mut field = lww("name", version, "ada");
        field.delta.set_priority(u64::MAX);
        let cid = field.generate_cid().unwrap();
        blocks
            .put(&cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let missing = lww("city", version, "London").generate_cid().unwrap();
        let root = composite(
            version,
            vec![DAGLink::new("name", cid), DAGLink::new("city", missing)],
        );
        let root_cid = root.generate_cid().unwrap();
        let doc = crate::block::builder::derive_doc_id(&root_cid);
        let metadata =
            BlockMetadata::normal(&doc, users.collection_id(), "peer", Some("peer"), false);
        let CrdtDelta::Composite(payload) = &root.delta else {
            unreachable!()
        };
        let error = handler
            .process_composite_delta_merge(&root_cid, &root, payload, &metadata, false, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(!handler.has_merged_composite(&root_cid));

        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let short_id = crate::collection::require_persisted_collection_short_id(
            &system,
            users.collection_id(),
        )
        .await
        .unwrap();
        let doc_short_id = db
            .resolve_or_allocate_doc_short_id(&system, short_id, &doc)
            .await
            .unwrap();
        let result = handler
            .merge_field_in_txn_merge(
                &mut txn.datastore().unwrap(),
                &txn.headstore().unwrap(),
                &cid,
                &field.delta,
                metadata.collection_id,
                &doc,
                doc_short_id,
            )
            .await;
        assert!(matches!(result, Err(MergeError::UnadvanceablePriority)));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_collection_root_and_a_reserved_composite_ancestor_are_not_applied() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db, blocks.clone());
        let mut parent = composite(users_version_id(), vec![]);
        parent.delta.set_priority(u64::MAX);
        let parent_cid = parent.generate_cid().unwrap();
        blocks
            .put(&parent_cid, &parent.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let doc = crate::block::builder::derive_doc_id(&parent_cid);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let payload = CompositeDeltaPayload {
            collection_version_id: users_version_id().into(),
            priority: 2,
            status: 1,
        };
        let root = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![parent_cid],
            vec![],
        );
        let root_cid = root.generate_cid().unwrap();
        let error = handler
            .process_composite_delta_merge(&root_cid, &root, &payload, &metadata, false, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(!handler.has_merged_composite(&parent_cid));
        assert!(!handler.has_merged_composite(&root_cid));

        let valid = composite(users_version_id(), vec![]);
        let valid_cid = valid.generate_cid().unwrap();
        blocks
            .put(&valid_cid, &valid.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let (cid, payload, block) = collection_block(&[valid_cid], &[], u64::MAX);
        let error = handler
            .process_collection_delta_merge(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(error, MergeError::UnadvanceablePriority),
            "{error:?}"
        );
        assert!(!handler.has_merged_collection(&cid));
        assert!(!handler.has_merged_composite(&valid_cid));

        // Incoming frames go through the transactional guard, not the standalone walk.
        let (cid, _, frame) = collection_block(&[], &[], u64::MAX);
        let outcome = handler
            .handle_block(&cid, &frame.to_dag_cbor().unwrap(), metadata)
            .await
            .unwrap();
        assert_eq!(
            outcome,
            defra_core::merge::MergeOutcome::rejected(
                MergeError::UnadvanceablePriority.to_string()
            )
        );
        assert!(!handler.has_merged_collection(&cid));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_reserved_composite_root_is_refused_before_identity_deferral() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        db.set_merge_governance(
            crate::merge::governance::MergeGovernance::new(["Users"])
                .with_validator(Arc::new(AwaitImmutableWriter)),
        );
        let handler = DbMergeHandler::new(db.clone(), Arc::new(DefraBlockstore::new(store, true)));
        let payload = CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority: u64::MAX,
            status: 1,
        };
        let genesis = Block::new(CrdtDelta::Composite(payload.clone()), vec![], vec![]);
        let missing = genesis.generate_cid().unwrap();
        let update = Block::new(CrdtDelta::Composite(payload.clone()), vec![missing], vec![]);
        for block in [genesis, update] {
            let cid = block.generate_cid().unwrap();
            let doc = crate::block::builder::derive_doc_id(&cid);
            let metadata =
                BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
            let error = handler
                .process_composite_delta_merge(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap_err();
            assert!(
                matches!(error, MergeError::UnadvanceablePriority),
                "{error:?}"
            );
            assert_eq!(handler.deferred_composites(), 0);

            let txn = db.new_txn(false).await.unwrap();
            let error = handler
                .process_composite_delta_in_txn(
                    &txn.datastore().unwrap(),
                    &txn.headstore().unwrap(),
                    &txn.systemstore().unwrap(),
                    &cid,
                    &block,
                    &payload,
                    &metadata,
                    false,
                    &cid_set(),
                    &cid_set(),
                    &SegQueue::new(),
                    &SegQueue::new(),
                    &SegQueue::new(),
                    0,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(error, MergeError::UnadvanceablePriority),
                "{error:?}"
            );
            assert_eq!(handler.deferred_composites(), 0);
        }

        // With an admissible priority the same missing parent really does defer.
        let payload = CompositeDeltaPayload {
            priority: 2,
            ..payload
        };
        let update = Block::new(CrdtDelta::Composite(payload.clone()), vec![missing], vec![]);
        let cid = update.generate_cid().unwrap();
        let doc = crate::block::builder::derive_doc_id(&missing);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let outcome = handler
            .process_composite_delta_merge(&cid, &update, &payload, &metadata, false, 0)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            MergeOutcome::Skipped {
                terminal: false,
                ..
            }
        ));
        assert_eq!(handler.deferred_composites(), 1);
    })
    .unwrap();
}

/// A reserved priority is judged where the frame is read: the walk reaches a
/// frame's parents first, so a missing grandparent must not turn an
/// unadvanceable ancestor into an incomplete-history retry. The pager reports
/// a terminal rejection as `HistoryAborted` carrying its reason.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn a_paged_reserved_ancestor_precedes_its_missing_parent() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let mut handler =
            DbMergeHandler::new(db.clone(), blocks.clone()).with_single_history_turn();
        handler.history_mode = true;

        let missing = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let missing_cid = missing.generate_cid().unwrap();
        let ancestor = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: u64::MAX,
                status: 1,
            }),
            vec![missing_cid],
            vec![],
        );
        let ancestor_cid = ancestor.generate_cid().unwrap();
        blocks
            .put(&ancestor_cid, &ancestor.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let root = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 2,
                status: 1,
            }),
            vec![ancestor_cid],
            vec![],
        );
        let root_cid = root.generate_cid().unwrap();
        blocks
            .put(&root_cid, &root.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let doc = crate::block::builder::derive_doc_id(&root_cid);
        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            let collection = db.get_collection("Users").unwrap().unwrap();
            db.resolve_or_allocate_doc_short_id(
                &systemstore,
                crate::collection::require_persisted_collection_short_id(
                    &systemstore,
                    collection.collection_id(),
                )
                .await
                .unwrap(),
                &doc,
            )
            .await
            .unwrap();
            crate::docid::map::set_block_doc_id_mapping(&systemstore, &root_cid.to_string(), &doc)
                .await
                .unwrap();
        }
        txn.force_commit().await.unwrap();

        let payload = match &root.delta {
            CrdtDelta::Composite(payload) => payload,
            _ => unreachable!(),
        };
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        // A valid root enters the batch pager. Its ancestor is not a
        // separate delivery, so the root priority check cannot reject it.
        let txn = db.new_txn(false).await.unwrap();
        let error = handler
            .process_composite_delta_in_txn(
                &txn.datastore().unwrap(),
                &txn.headstore().unwrap(),
                &txn.systemstore().unwrap(),
                &root_cid,
                &root,
                payload,
                &metadata,
                false,
                &super::super::cid_set(),
                &super::super::cid_set(),
                &SegQueue::new(),
                &SegQueue::new(),
                &SegQueue::new(),
                0,
            )
            .await
            .unwrap_err();
        let MergeError::HistoryAborted(rejection) = error else {
            panic!("expected pager rejection, got {error:?}");
        };
        assert_eq!(rejection.root, root_cid);
        assert_eq!(
            rejection.reason,
            MergeError::UnadvanceablePriority.to_string()
        );
    })
    .unwrap();
}

/// A blockstore that answers the first read of `once` and fails every later
/// one, as a transient storage failure between judging a link and merging it
/// would.
struct FailsAfterFirstRead<B> {
    inner: B,
    once: Cid,
    reads: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl<B> blockstore::Blockstore for FailsAfterFirstRead<B>
where
    B: blockstore::Blockstore,
{
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        if *cid == self.once && self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Err(blockstore::Error::Storage(storage::Error::Other(
                "second read failed".to_string(),
            )));
        }
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

/// The merge uses the field block the walk judged: a second read that fails
/// after a sibling committed cannot leave the document half-applied.
#[test]
fn a_collection_merges_the_field_it_judged() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store.clone(), true));

        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_string(),
                priority: 1,
                collection_version_id: users_version_id().to_string(),
                data: crate::block::builder::encode_value_as_cbor(&NormalValue::String(
                    "ada".to_string(),
                ))
                .unwrap(),
            }),
            vec![],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blocks
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let composite_cid = composite.generate_cid().unwrap();
        blocks
            .put(&composite_cid, &composite.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let failing = Arc::new(FailsAfterFirstRead {
            inner: DefraBlockstore::new(store, true),
            once: field_cid,
            reads: std::sync::atomic::AtomicUsize::new(0),
        });
        let handler = DbMergeHandler::new(db, failing);

        let (cid, payload, block) = collection_block(&[composite_cid], &[], 1);
        let doc = crate::block::builder::derive_doc_id(&composite_cid);
        let metadata =
            BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
        let outcome = handler
            .process_collection_delta(&cid, &block, &payload, &metadata, 0)
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged, "{outcome:?}");
        assert!(handler.has_merged_composite(&composite_cid));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn an_unreadable_field_requires_an_applied_composite() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let field = lww("name", users_version_id(), "ada")
            .generate_cid()
            .unwrap();
        let document = composite(users_version_id(), vec![DAGLink::new("name", field)]);
        let cid = document.generate_cid().unwrap();
        let failing = Arc::new(FailsAfterFirstRead {
            inner: DefraBlockstore::new(store, true),
            once: field,
            reads: std::sync::atomic::AtomicUsize::new(1),
        });
        failing
            .put(&cid, &document.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let handler = DbMergeHandler::new(db.clone(), failing);
        let (root, payload, block) = collection_block(&[cid], &[], 1);
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let heads = txn.headstore().unwrap();
        let doc = crate::block::builder::derive_doc_id(&cid);
        crate::docid::map::set_doc_id_mapping(&system, 1, 1, &doc)
            .await
            .unwrap();
        crate::docid::map::set_block_doc_id_mapping(&system, &cid.to_string(), &doc)
            .await
            .unwrap();
        // Replacement can mark an old CID handled without publishing it.
        handler
            .merged_composites
            .insert(cid, handler.db.merged_composite_generation());
        let batch = super::super::cid_set();
        batch.insert(cid, ());
        let collections = super::super::cid_set();
        let attempt = || async {
            handler
                .process_collection_delta_in_txn(
                    &txn.datastore().unwrap(),
                    &heads,
                    &system,
                    &root,
                    &block,
                    &payload,
                    &BlockMetadata::normal(
                        &doc,
                        users_collection_id(),
                        "peer",
                        Some("peer"),
                        false,
                    ),
                    &batch,
                    &collections,
                    &SegQueue::new(),
                    &SegQueue::new(),
                    &SegQueue::new(),
                    0,
                )
                .await
                .unwrap()
        };
        assert!(matches!(
            attempt().await,
            MergeOutcome::Skipped {
                terminal: false,
                ..
            }
        ));
        assert!(!collections.contains_key(&root));

        // Stage publication without committing or changing the handler.
        let set = crate::block::heads::document::load(&heads, 1)
            .await
            .unwrap();
        let mut write = storage::merge::head_set::Write::default();
        let head = storage::keys::headstore::HeadstoreDocKey::new(1, "C", cid);
        crate::block::heads::document::publish(&heads, &set, &mut write, &head, 1, &[])
            .await
            .unwrap();
        assert_eq!(
            attempt().await,
            MergeOutcome::terminal_skip(MergeOutcome::NO_LINKED_COMPOSITES_NEEDED_MERGING)
        );
        assert!(collections.contains_key(&root));
        let _ = txn.discard();
    })
    .unwrap();
}

/// Two headless composites that link the same field block: the block is read
/// once, both composites are judged, and neither is left unjudged. A re-read
/// of a block already judged could fail and strand a sibling that merged.
#[test]
fn a_field_block_shared_by_two_documents_is_judged_once() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store.clone(), true));
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_string(),
                priority: 1,
                collection_version_id: users_version_id().to_string(),
                data: crate::block::builder::encode_value_as_cbor(&NormalValue::String(
                    "ada".to_string(),
                ))
                .unwrap(),
            }),
            vec![],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blocks
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let mut document_links = Vec::new();
        for priority in [1, 2] {
            let composite = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    status: 1,
                }),
                vec![],
                vec![DAGLink::new("name", field_cid)],
            );
            let cid = composite.generate_cid().unwrap();
            blocks
                .put(&cid, &composite.to_dag_cbor().unwrap())
                .await
                .unwrap();
            document_links.push(cid);
        }

        let reader = Arc::new(FailsAfterFirstRead {
            inner: DefraBlockstore::new(store, true),
            once: field_cid,
            reads: std::sync::atomic::AtomicUsize::new(0),
        });
        let handler = DbMergeHandler::new(db, reader.clone());
        let (_, _, block) = collection_block(&document_links, &[], 1);
        let judged = handler.judge_linked_priorities(&block).await.unwrap();
        assert!(judged.unjudged.is_none(), "{:?}", judged.unjudged);
        assert_eq!(judged.blocks.len(), 2);
        assert_eq!(reader.reads.load(std::sync::atomic::Ordering::Relaxed), 1);
    })
    .unwrap();
}

const IMMUTABLE_GRANTS_SDL: &str = "type Grants { writer: String @immutable }";
const RESTRICTED_SDL: &str = "type Restricted { name: String }";

/// Refuses writes to `Restricted`; other governed composites defer until a
/// `Grants` document carries the required writer.
struct AwaitImmutableWriter;

#[async_trait::async_trait]
impl crate::merge::governance::MergeValidator for AwaitImmutableWriter {
    async fn validate(
        &self,
        candidate: &crate::merge::governance::MergeCandidate<'_>,
        view: &dyn crate::merge::governance::MergeView,
    ) -> crate::Result<crate::merge::governance::MergeVerdict> {
        if candidate.collection.name == "Restricted" {
            return Err(
                crate::merge::MergeError::MergeFailed("restricted by application".into()).into(),
            );
        }
        let writer = NormalValue::String("ada".to_string());
        if !view
            .find_documents("Grants", "writer", &writer)
            .await?
            .is_empty()
        {
            return Ok(crate::merge::governance::MergeVerdict::Accept);
        }
        Ok(crate::merge::governance::MergeVerdict::defer(
            "grant not merged",
            [crate::merge::governance::Awaited::immutable_field(
                "Grants", "writer", writer,
            )],
        ))
    }
}

fn lww(field: &str, version: &str, value: &str) -> Block {
    Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field.to_string(),
            priority: 1,
            collection_version_id: version.to_string(),
            data: crate::block::builder::encode_value_as_cbor(&NormalValue::String(
                value.to_string(),
            ))
            .unwrap(),
        }),
        vec![],
        vec![],
    )
}

fn composite(version: &str, links: Vec<DAGLink>) -> Block {
    Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version.to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        links,
    )
}

/// A collection block that merges a composite setting an `@immutable` field
/// owes a wake-up to whatever deferred on that field. The keys are taken from
/// the bytes the merge judged, so a second read failing after the commit cannot
/// drop it.
#[test]
fn collection_commit_releases_an_immutable_field_waiter() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), IMMUTABLE_GRANTS_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        db.set_merge_governance(
            crate::merge::governance::MergeGovernance::new(["Users"])
                .with_validator(Arc::new(AwaitImmutableWriter)),
        );
        let grants = query::parse_sdl(IMMUTABLE_GRANTS_SDL).unwrap().remove(0);
        let blocks = std::sync::Arc::new(DefraBlockstore::new(store.clone(), true));
        let put = |block: Block| {
            let blocks = blocks.clone();
            async move {
                let cid = block.generate_cid().unwrap();
                blocks
                    .put(&cid, &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                cid
            }
        };

        // A governed document that waits for a writer none has set yet.
        let name = lww("name", users_version_id(), "ada");
        let name_cid = put(name).await;
        let note = composite(users_version_id(), vec![DAGLink::new("name", name_cid)]);
        let note_data = note.to_dag_cbor().unwrap();
        let note_cid = put(note).await;

        // The grant that settles it, arriving in a collection block.
        let writer = lww("writer", &grants.version_id, "ada");
        let writer_cid = put(writer).await;
        let grant = composite(&grants.version_id, vec![DAGLink::new("writer", writer_cid)]);
        let grant_cid = put(grant).await;
        let collection = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: grants.version_id.clone(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", grant_cid)],
        );
        let collection_data = collection.to_dag_cbor().unwrap();
        let collection_cid = put(collection).await;

        // The judging read of the `writer` block is the last successful one.
        let handler = DbMergeHandler::new(
            db.clone(),
            std::sync::Arc::new(FailsAfterFirstRead {
                inner: DefraBlockstore::new(store, true),
                once: writer_cid,
                reads: std::sync::atomic::AtomicUsize::new(0),
            }),
        );
        let metadata =
            BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false);
        let deferred = handler
            .handle_block(&note_cid, &note_data, metadata)
            .await
            .unwrap();
        assert!(
            matches!(deferred, MergeOutcome::Skipped { .. }),
            "{deferred:?}"
        );
        assert_eq!(handler.deferred_composites(), 1);
        assert!(!handler.has_merged_composite(&grant_cid));

        let metadata =
            BlockMetadata::normal("", &grants.collection_id, "peer", Some("peer"), false);
        let merged = handler
            .handle_block(&collection_cid, &collection_data, metadata)
            .await
            .unwrap();
        assert!(merged.is_merged(), "{merged:?}");
        assert_eq!(
            handler.deferred_composites(),
            0,
            "the deferred document must be re-driven"
        );
        assert!(handler.has_merged_composite(&note_cid));
    })
    .unwrap();
}

/// The batch entry owes the same wake-up: its callback runs after the commit
/// on a handler without the judged bytes, so the keys must be taken at merge
/// time there too.
#[test]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn a_batch_commit_releases_an_immutable_field_waiter() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), IMMUTABLE_GRANTS_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        db.set_merge_governance(
            crate::merge::governance::MergeGovernance::new(["Users"])
                .with_validator(Arc::new(AwaitImmutableWriter)),
        );
        let grants = query::parse_sdl(IMMUTABLE_GRANTS_SDL).unwrap().remove(0);
        let blocks = std::sync::Arc::new(DefraBlockstore::new(store.clone(), true));
        let put = |block: Block| {
            let blocks = blocks.clone();
            async move {
                let cid = block.generate_cid().unwrap();
                blocks
                    .put(&cid, &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                cid
            }
        };
        // A governed document that waits for a writer none has set yet.
        let name = lww("name", users_version_id(), "ada");
        let name_cid = put(name).await;
        let note = composite(users_version_id(), vec![DAGLink::new("name", name_cid)]);
        let note_data = note.to_dag_cbor().unwrap();
        let note_cid = put(note).await;

        let writer = lww("writer", &grants.version_id, "ada");
        let writer_cid = put(writer).await;
        let grant = composite(&grants.version_id, vec![DAGLink::new("writer", writer_cid)]);
        let grant_cid = put(grant).await;
        let collection = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: grants.version_id.clone(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", grant_cid)],
        );
        let collection_data = collection.to_dag_cbor().unwrap();
        let collection_cid = put(collection).await;

        let handler = DbMergeHandler::new(
            db.clone(),
            std::sync::Arc::new(FailsAfterFirstRead {
                inner: DefraBlockstore::new(store, true),
                once: writer_cid,
                reads: std::sync::atomic::AtomicUsize::new(0),
            }),
        );
        let metadata =
            BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false);
        let deferred = handler
            .handle_block(&note_cid, &note_data, metadata)
            .await
            .unwrap();
        assert!(
            matches!(deferred, MergeOutcome::Skipped { .. }),
            "{deferred:?}"
        );
        assert_eq!(handler.deferred_composites(), 1);
        let results = handler
            .handle_block_batch(&[defra_core::merge::MergeBlock {
                cid: collection_cid,
                block_data: bytes::Bytes::from(collection_data),
                doc_id: String::new(),
                collection_id: grants.collection_id.clone(),
                creator: "peer".to_string(),
                sender_peer: Some("peer".to_string()),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }])
            .await;
        assert!(results[0].is_ok(), "{results:?}");
        assert_eq!(
            handler.deferred_composites(),
            0,
            "the batch callback drops the wake-up"
        );
    })
    .unwrap();
}

/// Discarding a grant after the application refuses a later write must not
/// wake the grant's waiter. Committing the grant afterward must still wake it.
#[test]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn a_discarded_batch_keeps_an_immutable_field_waiter_deferred() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), IMMUTABLE_GRANTS_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), RESTRICTED_SDL)
            .await
            .unwrap();
        db.set_merge_governance(
            crate::merge::governance::MergeGovernance::new(["Users", "Restricted"])
                .with_validator(Arc::new(AwaitImmutableWriter)),
        );
        let grants = query::parse_sdl(IMMUTABLE_GRANTS_SDL).unwrap().remove(0);
        let blocks = std::sync::Arc::new(DefraBlockstore::new(store, true));
        let put = |block: Block| {
            let blocks = blocks.clone();
            async move {
                let cid = block.generate_cid().unwrap();
                blocks
                    .put(&cid, &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                cid
            }
        };
        let writer = lww("writer", &grants.version_id, "ada");
        let writer_cid = put(writer).await;
        let grant = composite(&grants.version_id, vec![DAGLink::new("writer", writer_cid)]);
        let grant_cid = put(grant).await;
        let collection = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: grants.version_id.clone(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", grant_cid)],
        );
        let collection_data = collection.to_dag_cbor().unwrap();
        let collection_cid = put(collection).await;

        let name = put(lww("name", users_version_id(), "ada")).await;
        let note = composite(users_version_id(), vec![DAGLink::new("name", name)]);
        let note_data = note.to_dag_cbor().unwrap();
        let note_cid = put(note).await;

        let restricted = query::parse_sdl(RESTRICTED_SDL).unwrap().remove(0);
        let name = put(lww("name", &restricted.version_id, "ada")).await;
        let refused = composite(&restricted.version_id, vec![DAGLink::new("name", name)]);
        let refused_data = refused.to_dag_cbor().unwrap();
        let refused_cid = put(refused).await;

        let handler = DbMergeHandler::new(db, blocks);
        let deferred = handler
            .handle_block(
                &note_cid,
                &note_data,
                BlockMetadata::normal("", users_collection_id(), "peer", Some("peer"), false),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                deferred,
                MergeOutcome::Skipped {
                    terminal: false,
                    ..
                }
            ),
            "{deferred:?}"
        );
        assert_eq!(handler.deferred_composites(), 1);

        let delivery = |cid, data: Vec<u8>, collection_id| defra_core::merge::MergeBlock {
            cid,
            block_data: bytes::Bytes::from(data),
            doc_id: String::new(),
            collection_id,
            creator: "peer".into(),
            sender_peer: Some("peer".into()),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            verified_creator: None,
        };
        let batch = [
            delivery(collection_cid, collection_data, grants.collection_id),
            delivery(refused_cid, refused_data, restricted.collection_id),
        ];
        let error = handler.try_batch_merge(&batch).await.unwrap_err();
        assert!(
            matches!(&error, crate::Error::Merge(source)
                if matches!(source.as_ref(), crate::merge::MergeError::MergeFailed(reason)
                    if reason.contains("restricted by application"))),
            "{error:?}"
        );
        assert!(!handler.has_merged_composite(&grant_cid));
        assert!(!handler.has_merged_composite(&note_cid));
        assert_eq!(
            handler.deferred_composites(),
            1,
            "the waiter must not be released by the discarded grant"
        );

        let results = handler.handle_block_batch(&batch[..1]).await;
        assert!(
            matches!(results.as_slice(), [Ok(outcome)] if outcome.is_merged()),
            "{results:?}"
        );
        assert!(handler.has_merged_composite(&note_cid));
        assert_eq!(handler.deferred_composites(), 0);
    })
    .unwrap();
}

/// The note sees only committed grants, so it defers even though the earlier
/// member of this batch applied its grant. The post-commit callback must use
/// the recorded immutable key: the grant's field cannot be read again.
#[test]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn a_batch_commit_releases_a_waiter_registered_after_its_grant() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), IMMUTABLE_GRANTS_SDL)
            .await
            .unwrap();
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        db.set_merge_governance(
            crate::merge::governance::MergeGovernance::new(["Users"])
                .with_validator(Arc::new(AwaitImmutableWriter)),
        );
        let grants = query::parse_sdl(IMMUTABLE_GRANTS_SDL).unwrap().remove(0);
        let blocks = Arc::new(DefraBlockstore::new(Arc::clone(&store), true));
        let put = |block: Block| {
            let blocks = blocks.clone();
            async move {
                let cid = block.generate_cid().unwrap();
                blocks
                    .put(&cid, &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                cid
            }
        };

        let writer = lww("writer", &grants.version_id, "ada");
        let writer_cid = put(writer).await;
        let grant = composite(&grants.version_id, vec![DAGLink::new("writer", writer_cid)]);
        let grant_cid = put(grant).await;
        let grant_collection = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: grants.version_id.clone(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", grant_cid)],
        );
        let grant_collection_data = grant_collection.to_dag_cbor().unwrap();
        let grant_collection_cid = put(grant_collection).await;

        let name = lww("name", users_version_id(), "ada");
        let name_cid = put(name).await;
        let note = composite(users_version_id(), vec![DAGLink::new("name", name_cid)]);
        let note_data = note.to_dag_cbor().unwrap();
        let note_cid = put(note).await;

        let handler = DbMergeHandler::new(
            db,
            Arc::new(FailsAfterFirstRead {
                inner: DefraBlockstore::new(store, true),
                once: writer_cid,
                reads: std::sync::atomic::AtomicUsize::new(0),
            }),
        );
        let results = handler
            .try_batch_merge(&[
                defra_core::merge::MergeBlock {
                    cid: grant_collection_cid,
                    block_data: bytes::Bytes::from(grant_collection_data),
                    doc_id: String::new(),
                    collection_id: grants.collection_id.clone(),
                    creator: "peer".to_string(),
                    sender_peer: Some("peer".to_string()),
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    verified_creator: None,
                },
                defra_core::merge::MergeBlock {
                    cid: note_cid,
                    block_data: bytes::Bytes::from(note_data),
                    doc_id: String::new(),
                    collection_id: users_collection_id().to_string(),
                    creator: "peer".to_string(),
                    sender_peer: Some("peer".to_string()),
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    verified_creator: None,
                },
            ])
            .await
            .unwrap();
        assert!(
            matches!(
                results.as_slice(),
                [
                    Ok(MergeOutcome::Merged),
                    Ok(MergeOutcome::Skipped { reason, terminal: false }),
                ] if reason == "grant not merged"
            ),
            "{results:?}"
        );
        assert!(handler.has_merged_composite(&grant_cid));
        assert!(!handler.has_merged_composite(&note_cid));

        // Drain only ready entries; do not give the governance sweep a
        // chance to rediscover the note from storage.
        handler.redrive_deferred().await;
        assert!(
            handler.has_merged_composite(&note_cid),
            "the commit must release the waiter filed after its own grant"
        );
        assert_eq!(handler.deferred_composites(), 0);
    })
    .unwrap();
}

/// Two attempts against the same node stage the same grant: one aborts, one
/// commits. The aborted attempt's wake keys are its own, so discarding them
/// cannot strip the committing attempt's release.
#[test]
fn attempts_do_not_share_wake_keys() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db, blocks);
        let grant = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let grant_cid = grant.generate_cid().unwrap();

        let committing = handler.with_fresh_wakes();
        let aborting = handler.with_fresh_wakes();
        committing.record_wakes(
            grant_cid,
            vec![crate::merge::governance::WaitKey::immutable_field(
                "Users",
                "name",
                &NormalValue::String("ada".to_string()),
            )
            .unwrap()],
        );
        assert_eq!(committing.recorded_wake_count(), 1);

        // The other attempt's transaction is discarded.
        aborting.clear_wakes();

        assert_eq!(
            committing.recorded_wake_count(),
            1,
            "an aborted attempt stripped the committing attempt's wake keys"
        );
        assert_eq!(
            aborting.recorded_wake_count(),
            0,
            "the aborting attempt kept a key"
        );
    })
    .unwrap();
}

#[test]
fn standalone_collection_preserves_linked_driver_errors() {
    workers::block_on(async {
        for kind in [1, 0, 2, 3] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::from_arc(store.clone()).unwrap());
            db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
                .await
                .unwrap();
            let blocks = Arc::new(DefraBlockstore::new(store, true));
            let handler = DbMergeHandler::new(db, blocks.clone());
            let composite = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority: 1,
                    status: 1,
                }),
                vec![],
                vec![],
            );
            let root = composite.generate_cid().unwrap();
            blocks
                .put(&root, &composite.to_dag_cbor().unwrap())
                .await
                .unwrap();
            handler.set_composite_merge_hook(Arc::new(DriverFailure { kind, root }));
            let payload = CollectionDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
            };
            let carrier = Block::new(
                CrdtDelta::Collection(payload.clone()),
                vec![],
                vec![DAGLink::new("_head", root)],
            );
            let cid = carrier.generate_cid().unwrap();
            let doc = crate::block::builder::derive_doc_id(&root);
            let metadata =
                BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
            let error = handler
                .process_collection_delta(&cid, &carrier, &payload, &metadata, 0)
                .await
                .unwrap_err();
            let crate::Error::Merge(error) = error else {
                panic!("expected the owning merge error, got {error:?}");
            };
            match (kind, *error) {
                (0, MergeError::HistoryRequired) => {}
                (1, MergeError::HistoryAborted(rejection)) => {
                    assert_eq!(rejection.root, root);
                    assert_eq!(rejection.context, [3; 32]);
                    assert_eq!(rejection.generation, [4; 16]);
                    assert_eq!(rejection.reason, "bad ancestor");
                }
                (2, MergeError::NeedsDecryptionKey(cid)) => assert_eq!(cid, root),
                (3, MergeError::DepthExceeded { cid, depth: 99 }) => assert_eq!(cid, root),
                (_, error) => panic!("driver error {kind} was replaced: {error}"),
            }
        }
    })
    .unwrap();
}
