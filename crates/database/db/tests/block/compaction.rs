use cid::Cid;
use db::{block::compaction::SliceLimits, DB};
use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};
use storage::{corekv::Key, RegolithStore};

fn block(priority: u64, parents: Vec<Cid>) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "collection".into(),
            priority,
            status: 1,
        }),
        parents,
        Vec::new(),
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

#[test]
fn compaction_slice_keeps_cut_and_excludes_the_previous_boundary() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let (base, _) = block(1, vec![]);
        let (left, left_bytes) = block(2, vec![base]);
        let (right, right_bytes) = block(3, vec![base]);
        let (cut, cut_bytes) = block(4, vec![left, right]);
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.blockstore().unwrap();
        for (cid, bytes) in [
            (left, &left_bytes),
            (right, &right_bytes),
            (cut, &cut_bytes),
        ] {
            store.set(&cid.to_bytes(), bytes).await.unwrap();
        }
        drop(store);
        txn.commit().await.unwrap();

        let bytes = left_bytes.len() + right_bytes.len() + cut_bytes.len();
        let limits = SliceLimits { blocks: 3, bytes };
        let slice = db
            .inspect_compaction_slice(cut, &[base], limits)
            .await
            .unwrap();
        assert_eq!(slice.depth, 2);
        assert_eq!(slice.bytes, bytes);
        assert_eq!(slice.blocks.len(), 3);
        assert_eq!(slice.blocks.last().unwrap().0, cut);
        assert!(db.inspect_compaction_slice(cut, &[], limits).await.is_err());
        assert!(db
            .inspect_compaction_slice(
                cut,
                &[base],
                SliceLimits {
                    bytes: bytes - 1,
                    ..limits
                }
            )
            .await
            .is_err());
    })
    .unwrap();
}

#[test]
fn checkpoint_registry_requires_evidence_and_preserves_the_first_record() {
    use db::block::compaction::{
        Checkpoint, CheckpointEvidence, CheckpointStore, CheckpointVerifier, CompactionAuthority,
        CompactionSlice,
    };

    struct Verify;

    #[async_trait::async_trait]
    impl CompactionAuthority for Verify {
        async fn authorize(
            &self,
            cut: &Cid,
            previous: &[Cid],
            state_summary: &[u8],
            slice: &CompactionSlice,
        ) -> db::Result<CheckpointEvidence> {
            assert!(!previous.contains(cut));
            assert!(slice.blocks.iter().all(|(cid, _)| !previous.contains(cid)));
            assert_eq!(&slice.blocks.last().unwrap().0, cut);
            Ok(CheckpointEvidence::AuthoritySigned(state_summary.to_vec()))
        }
    }

    impl CheckpointVerifier for Verify {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            if matches!(&checkpoint.evidence, CheckpointEvidence::AuthoritySigned(summary) if summary == &checkpoint.state_summary)
            {
                Ok(())
            } else {
                Err(db::Error::Other("untrusted checkpoint".into()))
            }
        }
    }

    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let (ancestor, ancestor_raw) = block(1, vec![]);
        let (cut, raw) = block(2, vec![ancestor]);
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&ancestor.to_bytes(), &ancestor_raw)
            .await
            .unwrap();
        txn.blockstore()
            .unwrap()
            .set(&cut.to_bytes(), &raw)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let registry = CheckpointStore::new(&db, Verify);
        let record_limits = SliceLimits {
            blocks: 8,
            bytes: 4096,
        };
        let invalid = Checkpoint {
            cut,
            previous: Vec::new(),
            history_root: [0; 32],
            state_summary: vec![1],
            evidence: CheckpointEvidence::AuthoritySigned(vec![0]),
        };
        assert!(registry.record(&invalid, record_limits).await.is_err());
        assert_eq!(registry.get(&cut).await.unwrap(), None);
        assert_eq!(registry.candidates(&cut).await.unwrap(), None);

        let mut wrong_history = invalid.clone();
        wrong_history.evidence = CheckpointEvidence::AuthoritySigned(vec![1]);
        let error = registry
            .record(&wrong_history, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("history commitment mismatch"));
        assert_eq!(registry.get(&cut).await.unwrap(), None);

        let mut invalid_boundary = invalid.clone();
        invalid_boundary.evidence = CheckpointEvidence::AuthoritySigned(vec![1]);
        invalid_boundary.previous = vec![cut];
        let error = registry
            .record(&invalid_boundary, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("invalid compaction boundaries"));
        invalid_boundary.previous = vec![block(2, vec![]).0];
        let error = registry
            .record(&invalid_boundary, record_limits)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("missing prior compaction checkpoint"));
        assert_eq!(registry.get(&cut).await.unwrap(), None);

        let summary = vec![1; defra_core::car::CAR_MAX_CHECKPOINT_BYTES / 2];
        let oversized = Checkpoint {
            cut,
            previous: Vec::new(),
            history_root: db::block::compaction::history_root([&ancestor]),
            state_summary: summary.clone(),
            evidence: CheckpointEvidence::AuthoritySigned(summary),
        };
        let error = registry
            .record(&oversized, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("sync notice byte limit"));
        assert_eq!(registry.get(&cut).await.unwrap(), None);
        assert_eq!(registry.candidates(&cut).await.unwrap(), None);

        let checkpoint = registry
            .certify(
                &Verify,
                cut,
                &[],
                SliceLimits {
                    blocks: 2,
                    bytes: raw.len() + ancestor_raw.len(),
                },
                vec![1],
            )
            .await
            .unwrap();
        registry.record(&checkpoint, record_limits).await.unwrap();
        let mut conflict = checkpoint.clone();
        conflict.state_summary.push(2);
        assert!(registry.record(&conflict, record_limits).await.is_err());
        conflict.evidence = CheckpointEvidence::AuthoritySigned(vec![1, 2]);
        let error = registry.record(&conflict, record_limits).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("conflicting compaction checkpoint"));
        assert_eq!(registry.get(&cut).await.unwrap(), Some(checkpoint));
        assert_eq!(
            registry.candidates(&cut).await.unwrap(),
            Some(vec![ancestor])
        );

        assert_eq!(
            registry
                .preview_pruning(&cut, &[cut], record_limits)
                .await
                .unwrap(),
            Some(vec![ancestor]),
        );
        assert_eq!(
            registry
                .preview_pruning(&cut, &[ancestor], record_limits)
                .await
                .unwrap(),
            Some(vec![]),
        );
        assert!(registry
            .preview_pruning(
                &cut,
                &[ancestor],
                SliceLimits {
                    blocks: 1,
                    bytes: 4096,
                }
            )
            .await
            .is_err());

        use db::{block::heads::document, docid::map};
        use storage::keys::headstore::HeadstoreDocKey;

        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        map::set_doc_id_mapping(&system, 1, 1, "doc").await.unwrap();
        for cid in [cut, ancestor] {
            map::set_block_doc_id_mapping(&system, &cid.to_string(), "doc")
                .await
                .unwrap();
        }
        let heads = txn.headstore().unwrap();
        let state = document::load(&heads, 1).await.unwrap();
        let mut write = Default::default();
        document::publish(
            &heads,
            &state,
            &mut write,
            &HeadstoreDocKey::new(1, "C", cut),
            2,
            &[],
        )
        .await
        .unwrap();
        document::commit(&heads, 1, &write, None).await.unwrap();
        drop(heads);
        drop(system);
        txn.commit().await.unwrap();
        assert_eq!(
            registry
                .preview_document_pruning(&cut, 1, record_limits)
                .await
                .unwrap(),
            Some(vec![ancestor]),
        );

        let txn = db.new_txn(false).await.unwrap();
        map::set_block_doc_id_mapping(&txn.systemstore().unwrap(), &ancestor.to_string(), "other")
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_eq!(
            registry
                .preview_document_pruning(&cut, 1, record_limits)
                .await
                .unwrap(),
            Some(vec![]),
        );

        let collection = Block::new(
            CrdtDelta::Collection(defra_core::CollectionDeltaPayload {
                collection_version_id: "collection".into(),
                priority: 1,
            }),
            vec![],
            vec![defra_core::DAGLink::new("_C", ancestor)],
        );
        let collection_cid = collection.generate_cid().unwrap();
        let txn = db.new_txn(false).await.unwrap();
        {
            let system = txn.systemstore().unwrap();
            map::delete_block_doc_id_mapping(&system, &ancestor.to_string(), "other")
                .await
                .unwrap();
            txn.blockstore()
                .unwrap()
                .set(
                    &collection_cid.to_bytes(),
                    &collection.to_dag_cbor().unwrap(),
                )
                .await
                .unwrap();
            let heads = txn.headstore().unwrap();
            let state = db::block::heads::collection_set(&heads, 1).await.unwrap();
            db::block::heads::publish_collection_block(&heads, 1, &state, collection_cid, 1, &[])
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();
        assert_eq!(
            registry
                .preview_document_pruning(&cut, 1, record_limits)
                .await
                .unwrap(),
            Some(vec![]),
        );

        assert_eq!(registry.active_document_cut(1).await.unwrap(), None);
        registry
            .activate_document_checkpoint(&cut, 1, record_limits)
            .await
            .unwrap();
        registry
            .activate_document_checkpoint(&cut, 1, record_limits)
            .await
            .unwrap();
        assert_eq!(registry.active_document_cut(1).await.unwrap(), Some(cut));

        assert_eq!(registry.prune_compacted(1, record_limits).await.unwrap(), 0);

        let (other_root, other_raw) = block(50, vec![]);
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&other_root.to_bytes(), &other_raw)
            .await
            .unwrap();
        let heads = txn.headstore().unwrap();
        let state = document::load(&heads, 1).await.unwrap();
        let mut write = Default::default();
        document::publish(
            &heads,
            &state,
            &mut write,
            &HeadstoreDocKey::new(1, "C", other_root),
            50,
            &[cut],
        )
        .await
        .unwrap();
        document::commit(&heads, 1, &write, None).await.unwrap();
        drop(heads);
        txn.commit().await.unwrap();
        let error = registry
            .preview_document_pruning(&cut, 1, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("every live composite head"));

        let (unrelated_cut, unrelated_raw) = block(2, vec![]);
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&unrelated_cut.to_bytes(), &unrelated_raw)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let unrelated_checkpoint = Checkpoint {
            cut: unrelated_cut,
            previous: vec![cut],
            history_root: [0; 32],
            state_summary: vec![2],
            evidence: CheckpointEvidence::AuthoritySigned(vec![2]),
        };
        let error = registry
            .record(&unrelated_checkpoint, record_limits)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("unreachable compaction boundary"));
        assert_eq!(registry.get(&unrelated_cut).await.unwrap(), None);

        let (next, next_raw) = block(2, vec![cut]);
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&next.to_bytes(), &next_raw)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let unrelated = Checkpoint {
            cut: next,
            previous: vec![],
            history_root: [0; 32],
            state_summary: vec![2],
            evidence: CheckpointEvidence::AuthoritySigned(vec![2]),
        };
        let error = registry
            .record(
                &unrelated,
                SliceLimits {
                    blocks: 1,
                    bytes: 4096,
                },
            )
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("compaction slice exceeds block limit"));
        assert_eq!(registry.get(&next).await.unwrap(), None);

        let successor = registry
            .certify(
                &Verify,
                next,
                &[cut],
                SliceLimits {
                    blocks: 1,
                    bytes: next_raw.len(),
                },
                vec![2],
            )
            .await
            .unwrap();
        assert_eq!(successor.previous, vec![cut]);
        assert_eq!(registry.get(&next).await.unwrap(), Some(successor));
        assert_eq!(registry.candidates(&next).await.unwrap(), Some(vec![]));

        let (side, side_raw) = block(4, vec![cut]);
        let (merged, merged_raw) = block(5, vec![next, side]);
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.blockstore().unwrap();
        store.set(&side.to_bytes(), &side_raw).await.unwrap();
        store.set(&merged.to_bytes(), &merged_raw).await.unwrap();
        drop(store);
        txn.commit().await.unwrap();

        registry
            .certify(&Verify, side, &[cut], record_limits, vec![4])
            .await
            .unwrap();
        let mut merge = registry
            .certify(&Verify, merged, &[next, side], record_limits, vec![5])
            .await
            .unwrap();
        merge.previous.reverse();
        registry.record(&merge, record_limits).await.unwrap();
        assert!(registry
            .record(
                &merge,
                SliceLimits {
                    blocks: 1,
                    ..record_limits
                }
            )
            .await
            .is_err());

        use storage::{corekv::Key, keys::headstore::HeadstoreColSetKey};

        let txn = db.new_txn(false).await.unwrap();
        {
            let heads = txn.headstore().unwrap();
            heads
                .delete(&HeadstoreColSetKey::new(1).bytes())
                .await
                .unwrap();
            let mut write = storage::merge::head_set::Write::default();
            write.supersede(&document::name("C", &other_root));
            write.add(&document::name("C", &cut), 2);
            document::commit(&heads, 1, &write, None).await.unwrap();
        }
        txn.commit().await.unwrap();
        let pending = storage::keys::blockstore::ToMergeIndexKey::new(ancestor).bytes();
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore().unwrap().set(&pending, &[]).await.unwrap();
        txn.commit().await.unwrap();
        assert_eq!(registry.prune_compacted(1, record_limits).await.unwrap(), 0);
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore().unwrap().delete(&pending).await.unwrap();
        let (pending_root, pending_bytes) = block(20, vec![ancestor]);
        let pending = storage::keys::blockstore::ToMergeIndexKey::new(pending_root).bytes();
        let blocks = txn.blockstore().unwrap();
        blocks
            .set(&pending_root.to_bytes(), &pending_bytes)
            .await
            .unwrap();
        blocks.set(&pending, &[]).await.unwrap();
        drop(blocks);
        txn.commit().await.unwrap();
        assert_eq!(registry.prune_compacted(1, record_limits).await.unwrap(), 0);

        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore().unwrap().delete(&pending).await.unwrap();
        txn.commit().await.unwrap();
        assert!(db
            .compaction_checkpoint_for_block(&ancestor)
            .await
            .unwrap()
            .is_none());
        assert_eq!(registry.prune_compacted(1, record_limits).await.unwrap(), 1);
        let (served_cut, bytes) = db
            .compaction_checkpoint_for_block(&ancestor)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(served_cut, cut);
        let served: db::block::compaction::CheckpointNoticeEvidence =
            ciborium::from_reader(bytes.as_slice()).unwrap();
        served.verify(&Verify, &cut, &ancestor).unwrap();
        assert!(served.verify(&Verify, &cut, &other_root).is_err());
        assert!(served.verify(&Verify, &next, &ancestor).is_err());
        let receiver = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let receiving = CheckpointStore::new(&receiver, Verify);
        let notice = defra_core::car::CarCheckpoint {
            missing: ancestor,
            cut,
            evidence: bytes,
        };
        assert!(receiving
            .stage_car_checkpoint(&other_root, &notice)
            .await
            .is_err());
        receiving
            .stage_car_checkpoint(&ancestor, &notice)
            .await
            .unwrap();
        receiving
            .stage_car_checkpoint(&ancestor, &notice)
            .await
            .unwrap();
        assert_eq!(
            receiving
                .staged_checkpoint_cuts(&ancestor, 1)
                .await
                .unwrap(),
            vec![cut],
        );
        assert!(receiving
            .staged_checkpoint_cuts(&ancestor, 0)
            .await
            .is_err());
        assert!(receiving
            .staged_checkpoint_cuts(&other_root, 1)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            receiving.staged_checkpoint(&ancestor, &cut).await.unwrap(),
            Some(served.clone())
        );
        assert_eq!(receiving.active_document_cut(1).await.unwrap(), None);
        let mut trailing = notice.clone();
        trailing.evidence.push(0);
        assert!(receiving
            .stage_car_checkpoint(&ancestor, &trailing)
            .await
            .is_err());

        let txn = receiver.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&cut.to_bytes(), &raw)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let refused = receiving
            .restore_staged_checkpoint(&ancestor, &cut, 1, |txn, _| {
                Box::pin(async move {
                    txn.systemstore()?
                        .set(b"/test/checkpoint-state", b"incomplete")
                        .await?;
                    Err(db::Error::Other("incomplete state".into()))
                })
            })
            .await;
        assert!(refused.is_err());
        let probe = receiver.new_txn(true).await.unwrap();
        assert!(probe
            .systemstore()
            .unwrap()
            .get(b"/test/checkpoint-state")
            .await
            .unwrap()
            .is_none());
        drop(probe);

        receiving
            .restore_staged_checkpoint(&ancestor, &cut, 1, |txn, checkpoint| {
                Box::pin(async move {
                    let system = txn.systemstore()?;
                    system
                        .set(b"/test/checkpoint-state", &checkpoint.state_summary)
                        .await?;
                    map::set_doc_id_mapping(&system, 1, 1, "doc").await?;
                    map::set_block_doc_id_mapping(&system, &checkpoint.cut.to_string(), "doc")
                        .await?;
                    let heads = txn.headstore()?;
                    let mut write = storage::merge::head_set::Write::default();
                    write.add(&document::name("C", &checkpoint.cut), 2);
                    document::commit(&heads, 1, &write, None).await
                })
            })
            .await
            .unwrap();
        assert_eq!(receiving.active_document_cut(1).await.unwrap(), Some(cut));
        assert!(receiver
            .compaction_checkpoint_for_block(&ancestor)
            .await
            .unwrap()
            .is_some());
        receiving
            .restore_staged_checkpoint(&ancestor, &cut, 1, |_, _| panic!("already restored"))
            .await
            .unwrap();

        let mut oldest = None;
        for priority in 100..166 {
            let (pending_cut, _) = block(priority, vec![ancestor]);
            let pending = db::block::compaction::CheckpointNoticeEvidence {
                checkpoint: Checkpoint {
                    cut: pending_cut,
                    ..served.checkpoint.clone()
                },
                witness: served.witness.clone(),
            };
            let mut evidence = Vec::new();
            ciborium::into_writer(&pending, &mut evidence).unwrap();
            receiving
                .stage_car_checkpoint(
                    &ancestor,
                    &defra_core::car::CarCheckpoint {
                        missing: ancestor,
                        cut: pending_cut,
                        evidence,
                    },
                )
                .await
                .unwrap();
            oldest.get_or_insert(pending_cut);
        }
        assert!(receiving
            .staged_checkpoint(&ancestor, &oldest.unwrap())
            .await
            .unwrap()
            .is_none());
        assert!(receiver
            .compaction_checkpoint_for_block(&ancestor)
            .await
            .unwrap()
            .is_some());

        assert_eq!(Some(served.checkpoint), registry.get(&cut).await.unwrap());
        assert_eq!(registry.prune_compacted(1, record_limits).await.unwrap(), 0);
        assert_eq!(
            registry
                .checkpoint_for_removed_block(1, &ancestor)
                .await
                .unwrap(),
            registry.get(&cut).await.unwrap(),
        );
        assert!(registry
            .checkpoint_for_removed_block(2, &ancestor)
            .await
            .unwrap()
            .is_none());

        let error = registry
            .activate_document_checkpoint(&merged, 1, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("skips the active cut"));
        assert_eq!(registry.active_document_cut(1).await.unwrap(), Some(cut));

        let mut encrypted = Block::from_dag_cbor(&next_raw).unwrap();
        encrypted.encryption = Some(block(3, vec![]).0);
        let encrypted_cut = encrypted.generate_cid().unwrap();
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&encrypted_cut.to_bytes(), &encrypted.to_dag_cbor().unwrap())
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let encrypted_checkpoint = Checkpoint {
            cut: encrypted_cut,
            previous: vec![cut],
            history_root: [0; 32],
            state_summary: vec![3],
            evidence: CheckpointEvidence::AuthoritySigned(vec![3]),
        };
        let error = registry
            .record(&encrypted_checkpoint, record_limits)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("encrypted compaction slices"));
        assert_eq!(registry.get(&encrypted_cut).await.unwrap(), None);
    })
    .unwrap();
}

#[test]
fn checkpoint_digest_binds_deployment_cut_and_summary() {
    use db::block::compaction::checkpoint_digest;

    let (left, _) = block(1, vec![]);
    let (right, _) = block(2, vec![]);
    let (cut, _) = block(3, vec![left, right]);
    let root = db::block::compaction::history_root([&left, &right]);
    assert_eq!(root, db::block::compaction::history_root([&right, &left]));
    assert_ne!(root, db::block::compaction::history_root([&left]));
    let digest = checkpoint_digest(b"test-east", &cut, &[left, right], &[7; 32], b"state");
    assert_ne!(
        digest,
        checkpoint_digest(b"test-east", &cut, &[left, right], &[8; 32], b"state")
    );
    assert_eq!(
        digest,
        checkpoint_digest(b"test-east", &cut, &[right, left], &[7; 32], b"state")
    );
    assert_ne!(
        digest,
        checkpoint_digest(b"test-west", &cut, &[left, right], &[7; 32], b"state")
    );
    assert_ne!(
        digest,
        checkpoint_digest(b"test-east", &left, &[left, right], &[7; 32], b"state")
    );
    assert_ne!(
        digest,
        checkpoint_digest(b"test-east", &cut, &[left], &[7; 32], b"state")
    );
    assert_ne!(
        digest,
        checkpoint_digest(b"test-east", &cut, &[left, right], &[7; 32], b"stale")
    );
}

#[test]
fn checkpoint_history_witness_covers_odd_and_even_levels() {
    use db::block::compaction::{history_root, HistoryWitness};

    let candidates: Vec<_> = (1..=5).map(|priority| block(priority, vec![]).0).collect();
    let expected = history_root(&candidates);
    for cid in &candidates {
        let (root, witness) = HistoryWitness::for_cid(&candidates, cid).unwrap();
        assert_eq!(expected, root);
        assert!(witness.verify(cid, &expected));
        let other = candidates
            .iter()
            .find(|candidate| *candidate != cid)
            .unwrap();
        assert!(!witness.verify(other, &expected));
        assert!(!witness.verify(cid, &[0; 32]));
    }
    assert!(HistoryWitness::for_cid(&candidates, &block(6, vec![]).0).is_none());
}

#[test]
fn lww_checkpoint_snapshot_binds_current_heads_and_state() {
    use std::sync::Arc;

    use db::{block::compaction::LwwCheckpointSnapshot, AutoCommitMutator};
    use defra_core::RequestContext;
    use document::{Document, NormalValue};
    use query::DocMutator;

    use db::block::compaction::{
        Checkpoint, CheckpointEvidence, CheckpointStore, CheckpointVerifier, CompactionAuthority,
        CompactionSlice,
    };

    struct TestAuthority;
    #[async_trait::async_trait]
    impl CompactionAuthority for TestAuthority {
        async fn authorize(
            &self,
            _: &Cid,
            _: &[Cid],
            summary: &[u8],
            _: &CompactionSlice,
        ) -> db::Result<CheckpointEvidence> {
            Ok(CheckpointEvidence::AuthoritySigned(summary.to_vec()))
        }
    }
    impl CheckpointVerifier for TestAuthority {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            if checkpoint.evidence
                == CheckpointEvidence::AuthoritySigned(checkpoint.state_summary.clone())
            {
                Ok(())
            } else {
                Err(db::Error::Other("invalid test checkpoint evidence".into()))
            }
        }
    }

    workers::block_on(async {
        async fn field_head(db: &DB, composite: Cid, field: &str) -> Cid {
            let txn = db.new_txn(true).await.unwrap();
            let raw = txn
                .blockstore()
                .unwrap()
                .get(&composite.to_bytes())
                .await
                .unwrap()
                .unwrap();
            *defra_core::Block::from_dag_cbor(&raw)
                .unwrap()
                .get_link_by_name(field)
                .unwrap()
        }

        const SDL: &str = "type Entry { title: String @index(unique: true) quantity: Int }";
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mut doc = Document::new(crate::common::schema::parsed(SDL));
        doc.set("title", NormalValue::String("first".into()))
            .unwrap();
        doc.set("quantity", NormalValue::Int(7)).unwrap();
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator.create("Entry", doc).await.unwrap().doc_id;

        let initial = db::block::reader::read_latest_composite_block(&db, &doc_id.to_string())
            .await
            .unwrap()
            .cid;
        let initial_title = field_head(&db, initial, "title").await;
        let mut update = Document::new(crate::common::schema::parsed(SDL));
        update.set_id(doc_id.clone());
        update
            .set("title", NormalValue::String("intermediate".into()))
            .unwrap();
        mutator
            .update("Entry", update, ["title".to_owned()].into_iter().collect())
            .await
            .unwrap();
        let intermediate = db::block::reader::read_latest_composite_block(&db, &doc_id.to_string())
            .await
            .unwrap()
            .cid;
        let intermediate_title = field_head(&db, intermediate, "title").await;
        let mut update = Document::new(crate::common::schema::parsed(SDL));
        update.set_id(doc_id.clone());
        update
            .set("title", NormalValue::String("second".into()))
            .unwrap();
        mutator
            .update("Entry", update, ["title".to_owned()].into_iter().collect())
            .await
            .unwrap();
        let cut = db::block::reader::read_latest_composite_block(&db, &doc_id.to_string())
            .await
            .unwrap()
            .cid;
        let cut_title = field_head(&db, cut, "title").await;
        assert_ne!(initial_title, intermediate_title);
        assert_ne!(intermediate_title, cut_title);
        assert!(db
            .export_lww_checkpoint_snapshot("Entry", &doc_id.to_string(), initial)
            .await
            .is_err());
        let snapshot = db
            .export_lww_checkpoint_snapshot("Entry", &doc_id.to_string(), cut)
            .await
            .unwrap();
        assert_eq!(snapshot.cut, cut);
        assert_eq!(snapshot.fields["title"].priority, 3);
        assert_eq!(snapshot.fields["quantity"].priority, 1);
        assert!(snapshot
            .heads
            .iter()
            .any(|head| head.field == "C" && head.cid == cut));
        let round_trip: LwwCheckpointSnapshot =
            ciborium::from_reader(snapshot.encode().unwrap().as_slice()).unwrap();
        assert_eq!(round_trip, snapshot);
        let limits = SliceLimits {
            blocks: 64,
            bytes: 64 * 1024,
        };
        let historic = db
            .export_historical_lww_checkpoint("Entry", &doc_id.to_string(), intermediate, limits)
            .await
            .unwrap();
        assert_eq!(historic.cut, intermediate);
        assert_eq!(historic.fields["title"].priority, 2);
        assert_eq!(historic.fields["quantity"], snapshot.fields["quantity"]);
        assert_ne!(
            historic.fields["title"].value,
            snapshot.fields["title"].value
        );
        assert_eq!(
            db.export_historical_lww_checkpoint("Entry", &doc_id.to_string(), cut, limits)
                .await
                .unwrap(),
            snapshot,
        );
        assert!(db
            .export_historical_lww_checkpoint(
                "Entry",
                &doc_id.to_string(),
                intermediate,
                SliceLimits {
                    blocks: 1,
                    bytes: limits.bytes
                },
            )
            .await
            .is_err());
        let from = db.new_txn(true).await.unwrap();
        let source_short =
            db::docid::map::get_doc_ref(&from.systemstore().unwrap(), &doc_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .doc_short_id;
        drop(from);
        let source = CheckpointStore::new(db.as_ref(), TestAuthority);
        source
            .certify(&TestAuthority, cut, &[], limits, snapshot.encode().unwrap())
            .await
            .unwrap();
        source
            .activate_document_checkpoint(&cut, source_short, limits)
            .await
            .unwrap();
        assert!(source.prune_compacted(source_short, limits).await.unwrap() >= 4);
        {
            let txn = db.new_txn(true).await.unwrap();
            let blocks = txn.blockstore().unwrap();
            for pruned in [initial, intermediate, initial_title, intermediate_title] {
                assert!(!blocks.has(&pruned.to_bytes()).await.unwrap());
            }
            assert!(blocks.has(&cut.to_bytes()).await.unwrap());
            assert!(blocks.has(&cut_title.to_bytes()).await.unwrap());
        }
        let (_, evidence) = db
            .compaction_checkpoint_for_block(&initial)
            .await
            .unwrap()
            .unwrap();
        let notice = defra_core::car::CarCheckpoint {
            missing: initial,
            cut,
            evidence,
        };

        let mut receiver = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
        let bus: Arc<dyn events::Bus> = Arc::new(events::ChannelBus::new());
        receiver.set_event_bus(bus.clone());
        let receiver = Arc::new(receiver);
        receiver
            .add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mut owner = Document::new(crate::common::schema::parsed(SDL));
        owner.set("title", NormalValue::String("second".into())).unwrap();
        owner.set("quantity", NormalValue::Int(9)).unwrap();
        let owner_id = AutoCommitMutator::new(receiver.clone())
            .create("Entry", owner)
            .await
            .unwrap()
            .doc_id;
        let mut conflicts = bus.subscribe(&[events::EventName::UniqueIndexConflict]);
        let target = CheckpointStore::new(&receiver, TestAuthority);
        target
            .stage_car_checkpoint(&initial, &notice)
            .await
            .unwrap();
        let heads = target
            .staged_lww_restore_heads(
                &initial,
                &cut,
                &doc_id.to_string(),
                &snapshot.collection_version,
                64,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(heads.contains(&cut));
        assert!(target
            .staged_lww_restore_heads(&initial, &cut, &doc_id.to_string(), "wrong-version", 64)
            .await
            .is_err());
        let wrong = target
            .recover_staged_lww(
                "Entry",
                &doc_id.to_string(),
                &initial,
                &cut,
                limits,
                |_, _| async { Ok(bytes::Bytes::from_static(b"wrong block")) },
            )
            .await;
        assert!(wrong.is_err());

        // A cut fetched through the replication store can already be queued for merge.
        let pending_cut = storage::keys::blockstore::ToMergeIndexKey::new(cut).bytes();
        {
            let source_txn = db.new_txn(true).await.unwrap();
            let raw_cut = source_txn
                .blockstore()
                .unwrap()
                .get(&cut.to_bytes())
                .await
                .unwrap()
                .unwrap();
            let txn = receiver.new_txn(false).await.unwrap();
            let blocks = txn.blockstore().unwrap();
            blocks.set(&cut.to_bytes(), &raw_cut).await.unwrap();
            blocks.set(&pending_cut, &[]).await.unwrap();
            drop(blocks);
            txn.commit().await.unwrap();
        }

        target
            .recover_staged_lww(
                "Entry",
                &doc_id.to_string(),
                &initial,
                &cut,
                limits,
                |cid, max_bytes| {
                    let db = &db;
                    async move {
                        let txn = db.new_txn(true).await?;
                        let blocks = txn.blockstore()?;
                        let key = cid.to_bytes();
                        assert!(blocks.get_size(&key).await?.unwrap() <= max_bytes);
                        Ok(blocks.get(&key).await?.unwrap())
                    }
                },
            )
            .await
            .unwrap();
        let message = workers::timeout(std::time::Duration::from_secs(5), conflicts.recv())
            .await
            .expect("checkpoint conflict event")
            .expect("subscription open");
        let conflict = message.as_unique_index_conflict().unwrap();
        let mut ids = [owner_id.to_string(), doc_id.to_string()];
        ids.sort();
        assert_eq!(conflict.winner_doc_id, ids[0]);
        assert_eq!(conflict.unindexed_doc_id, ids[1]);
        {
            let txn = receiver.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(db::docid::map::get_doc_ref(&system, &owner_id.to_string())
                .await
                .unwrap()
                .is_some());
            assert!(db::docid::map::get_doc_ref(&system, &doc_id.to_string())
                .await
                .unwrap()
                .is_some());
        }
        {
            use query::{QueryExecutor, QueryRequest};
            let runner = query::QueryRunner::with_provider(
                db::LensedAutoCommitFetcher::new(receiver.clone()),
                db::DbCollectionProvider::new_arc(receiver.clone()),
            );
            let response = runner
                .execute(QueryRequest::new(format!(
                    r#"{{ _documentArrivals(collection: "Entry", after: "0", docID: ["{}"]) {{ entries {{ docID }} }} }}"#,
                    doc_id,
                )))
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let entries = response.data.unwrap()["_documentArrivals"]["entries"]
                .as_array()
                .unwrap()
                .clone();
            assert!(
                entries.iter().any(|entry| entry["docID"] == doc_id.to_string()),
                "restored document missing from arrivals: {entries:?}"
            );
        }
        {
            let txn = receiver.new_txn(true).await.unwrap();
            assert!(!txn.blockstore().unwrap().has(&pending_cut).await.unwrap());
        }
        target
            .recover_staged_lww(
                "Entry",
                &doc_id.to_string(),
                &initial,
                &cut,
                limits,
                |_, _| async { panic!("restored heads are already available") },
            )
            .await
            .unwrap();
        let (_, evidence) = db
            .compaction_checkpoint_for_block(&intermediate)
            .await
            .unwrap()
            .unwrap();
        target
            .stage_car_checkpoint(
                &intermediate,
                &defra_core::car::CarCheckpoint {
                    missing: intermediate,
                    cut,
                    evidence: evidence.clone(),
                },
            )
            .await
            .unwrap();
        target
            .restore_lww_checkpoint("Entry", &doc_id.to_string(), &intermediate, &cut)
            .await
            .unwrap();
        assert!(conflicts.try_recv().is_err(), "replay repeated the conflict");
        {
            use query::{QueryExecutor, QueryRequest};
            let runner = query::QueryRunner::with_provider(
                db::LensedAutoCommitFetcher::new(receiver.clone()),
                db::DbCollectionProvider::new_arc(receiver.clone()),
            );
            let response = runner.execute(QueryRequest::new(
                r#"{ _documentUpdates(collection: "Entry", after: "0") { entries { docID } } }"#,
            )).await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(response.data.unwrap()["_documentUpdates"]["entries"], serde_json::json!([]));
        }
        assert_eq!(
            receiver
                .compaction_checkpoint_for_block(&intermediate)
                .await
                .unwrap(),
            Some((cut, evidence)),
        );
        {
            use blockstore::{Blockstore, DefraBlockstore};
            use db::merge::merge_handler::DbMergeHandler;
            use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler, MergeOutcome};

            receiver
                .add_collection(&RequestContext::ambient(), "type Other @branchable { title: String }")
                .await
                .unwrap();
            let entry = receiver.get_collection("Entry").unwrap().unwrap();
            let other = receiver.get_collection("Other").unwrap().unwrap();
            assert_eq!(
                receiver
                    .compacted_collection_links(entry.version_id(), &[initial, cut])
                    .await
                    .unwrap(),
                [initial],
            );
            assert!(receiver
                .compacted_collection_links(other.version_id(), &[initial])
                .await
                .unwrap()
                .is_empty());

            let store = Arc::new(DefraBlockstore::new(receiver.store().clone(), true));
            let handler = DbMergeHandler::new(receiver.clone(), store.clone());
            for (name, batch, expected) in [
                ("Entry", false, true),
                ("Entry", true, true),
                ("Other", false, false),
                ("Other", true, false),
            ] {
                let collection = receiver.get_collection(name).unwrap().unwrap();
                let wrapper = Block::new(
                    CrdtDelta::Collection(defra_core::CollectionDeltaPayload {
                        collection_version_id: collection.version_id().to_owned(),
                        priority: 1 + u64::from(batch),
                    }),
                    vec![],
                    vec![defra_core::DAGLink::new("", initial)],
                );
                let cid = wrapper.generate_cid().unwrap();
                let bytes = wrapper.to_dag_cbor().unwrap();
                store.put(&cid, &bytes).await.unwrap();
                let outcome = if batch {
                    handler
                        .handle_block_batch(&[MergeBlock {
                            cid,
                            block_data: bytes.into(),
                            doc_id: String::new(),
                            collection_id: collection.collection_id().to_owned(),
                            creator: String::new(),
                            sender_peer: None,
                            is_explicit_replicator: false,
                            explicit_replay_authorization: None,
                            verified_creator: None,
                        }])
                        .await
                        .pop()
                        .unwrap()
                        .unwrap()
                } else {
                    handler
                        .handle_block(
                            &cid,
                            &bytes,
                            BlockMetadata::normal("", collection.collection_id(), "", None, false),
                        )
                        .await
                        .unwrap()
                };
                assert!(
                    matches!(outcome, MergeOutcome::Skipped { terminal, .. } if terminal == expected),
                    "{name}, batch={batch}: {outcome:?}"
                );
                let txn = receiver.new_txn(true).await.unwrap();
                let heads = db::block::heads::live_collection_heads(
                    &txn.headstore().unwrap(),
                    collection.resolved_root_id(),
                )
                .await
                .unwrap();
                assert_eq!(heads.live.contains(&cid), expected);
            }
            assert!(!store.has(&initial).await.unwrap());
        }
        let restored = receiver
            .export_lww_checkpoint_snapshot("Entry", &doc_id.to_string(), cut)
            .await
            .unwrap();
        assert_eq!(restored, snapshot);
        for replica in [&db, &receiver] {
            let collection = replica.get_collection("Entry").unwrap().unwrap();
            let fetcher = db::read::versioned::VersionedFetcher::new(Arc::new(
                replica.new_txn(true).await.unwrap(),
            ));
            let documents = fetcher
                .get_documents_at_cid(
                    &cut.to_string(),
                    Some(&doc_id.to_string()),
                    Some(collection.resolved_root_id()),
                    collection.schema_arc(),
                )
                .await
                .unwrap();
            assert_eq!(documents.len(), 1);
            assert_eq!(
                documents[0].get("title"),
                Some(&NormalValue::String("second".into()))
            );
            assert_eq!(documents[0].get("quantity"), Some(&NormalValue::Int(7)));
            let doc_id = doc_id.to_string();
            for expected in [Some(doc_id.as_str()), None] {
                let result = fetcher
                    .get_documents_at_cid(
                        &initial.to_string(),
                        expected,
                        Some(collection.resolved_root_id()),
                        collection.schema_arc(),
                    )
                    .await;
                assert!(
                    matches!(result, Err(db::Error::HistoryCompacted { .. })),
                    "{result:?}"
                );
            }
            drop(fetcher);
            let mut update = Document::new(collection.schema_arc());
            update.set_id(document::DocID::from_string(&doc_id).unwrap());
            update
                .set("title", NormalValue::String("third".into()))
                .unwrap();
            AutoCommitMutator::new(Arc::clone(replica))
                .update("Entry", update, ["title".to_owned()].into_iter().collect())
                .await
                .unwrap();
            let later = db::block::reader::read_latest_composite_block(replica, &doc_id)
                .await
                .unwrap()
                .cid;
            assert_eq!(
                replica
                    .export_historical_lww_checkpoint("Entry", &doc_id, cut, limits)
                    .await
                    .unwrap(),
                snapshot,
            );
            let live = replica
                .export_lww_checkpoint_snapshot("Entry", &doc_id, later)
                .await
                .unwrap();
            assert_eq!(
                replica
                    .export_historical_lww_checkpoint("Entry", &doc_id, later, limits)
                    .await
                    .unwrap(),
                live,
            );
            let fetcher = db::read::versioned::VersionedFetcher::new(Arc::new(
                replica.new_txn(true).await.unwrap(),
            ));
            let documents = fetcher
                .get_documents_at_cid(
                    &later.to_string(),
                    Some(&doc_id),
                    Some(collection.resolved_root_id()),
                    collection.schema_arc(),
                )
                .await
                .unwrap();
            assert_eq!(documents.len(), 1);
            assert_eq!(
                documents[0].get("title"),
                Some(&NormalValue::String("third".into()))
            );
            assert_eq!(documents[0].get("quantity"), Some(&NormalValue::Int(7)));
            drop(fetcher);
            if Arc::ptr_eq(replica, &db) {
                let mut update = Document::new(collection.schema_arc());
                update.set_id(document::DocID::from_string(&doc_id).unwrap());
                update
                    .set("title", NormalValue::String("fourth".into()))
                    .unwrap();
                mutator
                    .update("Entry", update, ["title".to_owned()].into_iter().collect())
                    .await
                    .unwrap();
                let next_cut = db::block::reader::read_latest_composite_block(replica, &doc_id)
                    .await
                    .unwrap()
                    .cid;
                let next_snapshot = replica
                    .export_historical_lww_checkpoint("Entry", &doc_id, next_cut, limits)
                    .await
                    .unwrap();
                source
                    .certify(
                        &TestAuthority,
                        next_cut,
                        &[cut],
                        limits,
                        next_snapshot.encode().unwrap(),
                    )
                    .await
                    .unwrap();
                source
                    .activate_document_checkpoint(&next_cut, source_short, limits)
                    .await
                    .unwrap();
                assert!(source.prune_compacted(source_short, limits).await.unwrap() > 0);
                assert_eq!(
                    replica
                        .export_historical_lww_checkpoint("Entry", &doc_id, next_cut, limits)
                        .await
                        .unwrap(),
                    next_snapshot,
                );
                assert_eq!(
                    replica
                        .compaction_checkpoint_for_block(&later)
                        .await
                        .unwrap()
                        .map(|(checkpoint, _)| checkpoint),
                    Some(next_cut),
                );
            }
        }
    })
    .unwrap();
}

#[test]
fn compaction_requires_a_common_cut_and_keeps_both_live_branches() {
    // The same cut invariant applies to ordinary and proof-profile history.
    check_common_cut(defra_core::BlockCidProfile::Sha2_256);
    check_common_cut(defra_core::BlockCidProfile::Blake2s256);
}

fn check_common_cut(profile: defra_core::BlockCidProfile) {
    use db::block::compaction::{Checkpoint, CheckpointStore, CheckpointVerifier};
    use db::{block::heads::document, docid::map};
    use storage::keys::headstore::HeadstoreDocKey;

    struct Verified;
    impl CheckpointVerifier for Verified {
        fn verify(&self, _checkpoint: &Checkpoint) -> db::Result<()> {
            Ok(())
        }
    }

    workers::block_on(async move {
        let block = |priority, parents| {
            let (_, raw) = block(priority, parents);
            (profile.cid(&raw).unwrap(), raw)
        };
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let limits = SliceLimits {
            blocks: 16,
            bytes: 16 * 1024,
        };
        let (genesis, genesis_raw) = block(1, vec![]);
        let (cut, cut_raw) = block(2, vec![genesis]);
        let (left, left_raw) = block(3, vec![cut]);
        let (right, right_raw) = block(4, vec![cut]);
        let txn = db.new_txn(false).await.unwrap();
        {
            let blocks = txn.blockstore().unwrap();
            let system = txn.systemstore().unwrap();
            map::set_doc_id_mapping(&system, 1, 1, "doc").await.unwrap();
            for (cid, raw) in [
                (genesis, genesis_raw),
                (cut, cut_raw),
                (left, left_raw),
                (right, right_raw),
            ] {
                blocks.set(&cid.to_bytes(), &raw).await.unwrap();
                map::set_block_doc_id_mapping(&system, &cid.to_string(), "doc")
                    .await
                    .unwrap();
            }

            let heads = txn.headstore().unwrap();
            let state = document::load(&heads, 1).await.unwrap();
            let mut write = Default::default();
            for (head, priority) in [(left, 3), (right, 4)] {
                document::publish(
                    &heads,
                    &state,
                    &mut write,
                    &HeadstoreDocKey::new(1, "C", head),
                    priority,
                    &[],
                )
                .await
                .unwrap();
            }
            document::commit(&heads, 1, &write, None).await.unwrap();
        }
        txn.commit().await.unwrap();

        let checkpoints = CheckpointStore::new(&db, Verified);
        for (head, candidates) in [(left, vec![cut, genesis]), (cut, vec![genesis])] {
            let (history_root, _) =
                db::block::compaction::HistoryWitness::for_cid(&candidates, &genesis).unwrap();
            checkpoints
                .record(
                    &Checkpoint {
                        cut: head,
                        previous: vec![],
                        history_root,
                        state_summary: vec![],
                        evidence: db::block::compaction::CheckpointEvidence::AuthoritySigned(vec![
                            1,
                        ]),
                    },
                    limits,
                )
                .await
                .unwrap();
        }

        let rejected = checkpoints
            .activate_document_checkpoint(&left, 1, limits)
            .await
            .unwrap_err();
        assert!(rejected.to_string().contains("every live composite head"));
        assert_eq!(checkpoints.active_document_cut(1).await.unwrap(), None);
        checkpoints
            .activate_document_checkpoint(&cut, 1, limits)
            .await
            .unwrap();
        assert_eq!(checkpoints.prune_compacted(1, limits).await.unwrap(), 1);
        let txn = db.new_txn(true).await.unwrap();
        let blocks = txn.blockstore().unwrap();
        assert!(!blocks.has(&genesis.to_bytes()).await.unwrap());
        for cid in [cut, left, right] {
            assert!(blocks.has(&cid.to_bytes()).await.unwrap());
        }
    })
    .unwrap();
}

#[test]
fn compaction_watermark_requires_authority_and_advances_monotonically() {
    use db::block::compaction::{
        checkpoint_digest, Checkpoint, CheckpointEvidence, CheckpointStore, CheckpointVerifier,
        CollectionTombstoneWatermark, FinalizedTombstone,
    };

    fn digest(checkpoint: &Checkpoint) -> Vec<u8> {
        checkpoint_digest(
            b"test deployment",
            &checkpoint.cut,
            &checkpoint.previous,
            &checkpoint.history_root,
            &checkpoint.state_summary,
        )
        .to_vec()
    }

    struct Verify;
    impl CheckpointVerifier for Verify {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            if checkpoint.evidence == CheckpointEvidence::AuthoritySigned(digest(checkpoint)) {
                Ok(())
            } else {
                Err(db::Error::Other("invalid checkpoint evidence".into()))
            }
        }
    }

    fn signed(watermark: &CollectionTombstoneWatermark, cut: Cid) -> Checkpoint {
        let mut checkpoint = Checkpoint {
            cut,
            previous: vec![],
            history_root: [0; 32],
            state_summary: watermark.encode().unwrap(),
            evidence: CheckpointEvidence::AuthoritySigned(Vec::new()),
        };
        checkpoint.evidence = CheckpointEvidence::AuthoritySigned(digest(&checkpoint));
        checkpoint
    }

    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let registry = CheckpointStore::new(&db, Verify);
        let (genesis, _) = block(1, vec![]);
        let (deleted_head, _) = block(2, vec![genesis]);
        let watermark = CollectionTombstoneWatermark {
            collection_id: "collection".into(),
            epoch: 7,
            predecessor: None,
            tombstones: vec![FinalizedTombstone {
                document_id: document::DocID::new_v0(genesis).to_string(),
                deleted_head,
                covered_heads: Vec::new(),
            }],
        };
        let first = signed(&watermark, deleted_head);
        assert!(registry
            .install_collection_watermark("other", &first)
            .await
            .is_err());
        let mut unsigned = first.clone();
        unsigned.evidence = CheckpointEvidence::StateProof(digest(&unsigned));
        assert!(registry
            .install_collection_watermark("collection", &unsigned)
            .await
            .is_err());
        assert!(registry
            .install_collection_watermark("collection", &signed(&watermark, genesis))
            .await
            .is_err());

        for _ in 0..2 {
            assert_eq!(
                registry
                    .install_collection_watermark("collection", &first)
                    .await
                    .unwrap(),
                watermark
            );
        }
        let later = CollectionTombstoneWatermark {
            epoch: 8,
            predecessor: Some(CollectionTombstoneWatermark::checkpoint_link(&first)),
            ..watermark.clone()
        };
        let mut forged = signed(&later, deleted_head);
        forged.evidence = first.evidence.clone();
        assert!(registry
            .install_collection_watermark("collection", &forged)
            .await
            .is_err());
        registry
            .install_collection_watermark("collection", &signed(&later, deleted_head))
            .await
            .unwrap();
        assert!(registry
            .install_collection_watermark("collection", &first)
            .await
            .is_err());

        use db::{AutoCommitMutator, merge::{DbMergeHandler, MergeError}};
        use defra_core::{merge::BlockMetadata, RequestContext};
        use document::{Document, NormalValue};
        use query::DocMutator;
        use std::sync::Arc;

        const SDL: &str = "type Entry { title: String }";
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), SDL).await.unwrap();
        let collection = db.get_collection("Entry").unwrap().unwrap();
        let collection_id = collection.collection_id();
        let mutator = AutoCommitMutator::new(db.clone());
        let mut doc = Document::new(crate::common::schema::parsed(SDL));
        doc.set("title", NormalValue::String("retire this document".into())).unwrap();
        let doc_id = mutator.create("Entry", doc).await.unwrap().doc_id;
        let original = db::block::reader::read_latest_composite_block(db.as_ref(), &doc_id.to_string()).await.unwrap().cid;
        let original_data = {
            let txn = db.new_txn(true).await.unwrap();
            txn.blockstore().unwrap().get(&original.to_bytes()).await.unwrap().unwrap()
        };
        mutator.delete("Entry", &doc_id).await.unwrap();
        let deletion = db::block::reader::read_latest_composite_block(db.as_ref(), &doc_id.to_string()).await.unwrap().cid;
        let aliases = document::DocID::new_v0(block(55, vec![]).0).to_string();
        {
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            let doc_ref = db::docid::map::get_doc_ref(&system, &doc_id.to_string()).await.unwrap().unwrap();
            db::docid::map::set_doc_id_alias(&system, doc_ref.collection_short_id, doc_ref.doc_short_id, &aliases).await.unwrap();
            drop(system);
            txn.commit().await.unwrap();
        }

        let registry = CheckpointStore::new(db.as_ref(), Verify);
        let watermark = CollectionTombstoneWatermark {
            collection_id: collection_id.to_owned(),
            epoch: 1,
            predecessor: None,
            tombstones: vec![FinalizedTombstone { document_id: doc_id.to_string(), deleted_head: original, covered_heads: Vec::new() }],
        };
        let first = signed(&watermark, original);
        registry.install_collection_watermark(collection_id, &first).await.unwrap();
        assert_eq!(registry.evict_finalized_tombstones("Entry").await.unwrap(), 0);
        let limits = SliceLimits { blocks: 32, bytes: 32 * 1024 };
        let prepared = db
            .prepare_finalized_tombstone("Entry", &doc_id, &[original], limits)
            .await
            .unwrap();
        assert_eq!(prepared.deleted_head, deletion);
        assert!(db
            .prepare_finalized_tombstone("Entry", &doc_id, &[block(99, vec![]).0], limits)
            .await
            .is_err());
        let watermark = CollectionTombstoneWatermark {
            epoch: 2,
            predecessor: Some(CollectionTombstoneWatermark::checkpoint_link(&first)),
            tombstones: vec![prepared],
            ..watermark
        };
        let second = signed(&watermark, deletion);
        registry.install_collection_watermark(collection_id, &second).await.unwrap();
        let next_cut = block(91, vec![]).0;
        let next = CollectionTombstoneWatermark {
            collection_id: collection_id.to_owned(),
            epoch: 4,
            predecessor: Some(CollectionTombstoneWatermark::checkpoint_link(&second)),
            tombstones: vec![FinalizedTombstone {
                document_id: document::DocID::new_v0(next_cut).to_string(),
                deleted_head: next_cut,
                covered_heads: Vec::new(),
            }],
        };
        registry
            .install_collection_watermark(collection_id, &signed(&next, next_cut))
            .await
            .unwrap();
        assert_eq!(registry.evict_finalized_tombstones("Entry").await.unwrap(), 0);
        assert_eq!(registry.evict_tombstones_at_epoch("Entry", 2).await.unwrap(), 1);
        assert_eq!(registry.evict_tombstones_at_epoch("Entry", 2).await.unwrap(), 0);
        assert_eq!(registry.evict_finalized_tombstones("Entry").await.unwrap(), 0);
        {
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(db::docid::map::get_doc_ref(&system, &doc_id.to_string()).await.unwrap().is_none());
            let blocks = txn.blockstore().unwrap();
            assert!(!blocks.has(&deletion.to_bytes()).await.unwrap());
            assert!(matches!(
                db::docid::map::set_doc_id_mapping(&system, 1, 5, &aliases).await,
                Err(db::Error::HistoryCompacted { .. })
            ));
        }

        for diverged in [false, true] {
            let stale = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
            stale.add_collection(&RequestContext::ambient(), SDL).await.unwrap();
            let stale_mutator = AutoCommitMutator::new(stale.clone());
            let mut stale_doc = Document::new(crate::common::schema::parsed(SDL));
            stale_doc.set("title", NormalValue::String("retire this document".into())).unwrap();
            assert_eq!(stale_mutator.create("Entry", stale_doc).await.unwrap().doc_id, doc_id);
            if diverged {
                let mut edit = Document::new(crate::common::schema::parsed(SDL));
                edit.set_id(doc_id.clone());
                edit.set("title", NormalValue::String("offline edit".into())).unwrap();
                stale_mutator.update("Entry", edit, ["title".to_owned()].into_iter().collect()).await.unwrap();
            }
            let stale_registry = CheckpointStore::new(stale.as_ref(), Verify);
            stale_registry.install_collection_watermark(collection_id, &first).await.unwrap();
            stale_registry.install_collection_watermark(collection_id, &second).await.unwrap();
            assert_eq!(
                stale_registry.evict_tombstones_at_epoch("Entry", 2).await.unwrap(),
                usize::from(!diverged),
            );
            let txn = stale.new_txn(true).await.unwrap();
            assert_eq!(
                db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id.to_string())
                    .await
                    .unwrap()
                    .is_some(),
                diverged,
            );
        }

        let fresh = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        fresh.add_collection(&RequestContext::ambient(), SDL).await.unwrap();
        let fresh_registry = CheckpointStore::new(fresh.as_ref(), Verify);
        assert_eq!(
            registry.collection_watermark_epochs_after(collection_id, 0, 2).await.unwrap(),
            [1, 2],
        );
        assert_eq!(
            registry.collection_watermark_epochs_after(collection_id, 2, 2).await.unwrap(),
            [4],
        );
        assert!(registry
            .collection_watermark_epochs_after("another-collection", 0, 2)
            .await
            .unwrap()
            .is_empty());
        let previous = registry
            .collection_watermark_at_epoch(collection_id, 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(previous.cut, original);
        assert!(registry
            .collection_watermark_at_epoch(collection_id, 3)
            .await
            .unwrap()
            .is_none());
        let evidence = registry
            .collection_watermark_at_epoch(collection_id, 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(evidence, signed(&watermark, deletion));
        assert!(fresh_registry
            .install_collection_watermark(collection_id, &evidence)
            .await
            .is_err());
        let initial_watermark = CollectionTombstoneWatermark {
            predecessor: None,
            ..watermark
        };
        fresh_registry
            .install_collection_watermark(collection_id, &signed(&initial_watermark, deletion))
            .await
            .unwrap();
        {
            let txn = fresh.new_txn(false).await.unwrap();
            assert!(matches!(
                db::docid::map::set_doc_id_mapping(
                    &txn.systemstore().unwrap(), 1, 1, &doc_id.to_string(),
                ).await,
                Err(db::Error::HistoryCompacted { .. })
            ));
        }

        for replica in [&db, &fresh] {
            let schema = replica.get_collection("Entry").unwrap().unwrap().schema_arc();
            let fetcher = db::read::versioned::VersionedFetcher::new(Arc::new(
                replica.new_txn(true).await.unwrap(),
            ));
            let id = doc_id.to_string();
            let deletion_cid = deletion.to_string();
            assert!(matches!(
                fetcher.get_document_at_cid(&deletion_cid, Some(&id), schema.clone()).await,
                Err(db::Error::HistoryCompacted { doc_id, checkpoint })
                    if doc_id == id && checkpoint == deletion_cid
            ));

            assert!(matches!(
                fetcher.get_document_at_cid(&deletion_cid, None, schema.clone()).await,
                Err(db::Error::HistoryCompacted { doc_id, checkpoint })
                    if doc_id == id && checkpoint == deletion_cid
            ));
            let mut protected = (*schema).clone();
            protected.policy_cid = Some(deletion_cid.clone());
            assert!(matches!(
                fetcher.get_document_at_cid(&deletion_cid, Some(&id), Arc::new(protected)).await,
                Err(db::Error::Serialization(_))
            ));
            assert!(matches!(
                fetcher.get_document_at_cid(&original.to_string(), Some(&id), schema).await,
                Err(db::Error::Serialization(_))
            ));
        }

        let blocks = Arc::new(blockstore::DefraBlockstore::new(db.store().clone(), true));
        let handler = DbMergeHandler::new(db.clone(), blocks);
        let doc_id = doc_id.to_string();
        let block = Block::from_dag_cbor(&original_data).unwrap();
        let CrdtDelta::Composite(payload) = &block.delta else { panic!("expected composite") };
        let metadata = BlockMetadata::normal(&doc_id, collection_id, "", None, false);
        let error = handler.process_composite_delta(&original, &block, payload, &metadata, false, 0).await.unwrap_err();
        assert!(matches!(error, db::Error::Merge(error) if matches!(*error, MergeError::DocumentRetired { checkpoint } if checkpoint == deletion)));
    })
    .unwrap();
}

#[test]
fn hybrid_compaction_requires_both_proofs_of_the_same_statement() {
    use db::block::compaction::{
        checkpoint_digest, Checkpoint, CheckpointEvidence, CheckpointVerifier,
        HybridCheckpointVerifier,
    };

    struct Verify {
        domain: &'static [u8],
        authority: bool,
    }
    impl CheckpointVerifier for Verify {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            let bytes = match &checkpoint.evidence {
                CheckpointEvidence::AuthoritySigned(bytes) if self.authority => bytes,
                CheckpointEvidence::StateProof(bytes) if !self.authority => bytes,
                _ => return Err(db::Error::Other("wrong evidence type".into())),
            };
            if bytes.as_slice() != digest(self.domain, checkpoint) {
                return Err(db::Error::Other(
                    "evidence does not bind the checkpoint".into(),
                ));
            }
            Ok(())
        }
    }
    fn digest(domain: &[u8], checkpoint: &Checkpoint) -> [u8; 32] {
        checkpoint_digest(
            domain,
            &checkpoint.cut,
            &checkpoint.previous,
            &checkpoint.history_root,
            &checkpoint.state_summary,
        )
    }

    let verifier = HybridCheckpointVerifier::new(
        Verify {
            domain: b"authority",
            authority: true,
        },
        Verify {
            domain: b"state proof",
            authority: false,
        },
    );
    let mut checkpoint = Checkpoint {
        cut: block(2, vec![]).0,
        previous: vec![block(1, vec![]).0],
        history_root: [7; 32],
        state_summary: vec![3],
        evidence: CheckpointEvidence::StateProof(vec![]),
    };
    let authority = digest(b"authority", &checkpoint).to_vec();
    let state_proof = digest(b"state proof", &checkpoint).to_vec();
    checkpoint.evidence = CheckpointEvidence::Hybrid {
        authority: authority.clone(),
        state_proof: state_proof.clone(),
    };
    verifier.verify(&checkpoint).unwrap();

    let mut other = checkpoint.clone();
    other.state_summary.push(4);
    other.evidence = CheckpointEvidence::Hybrid {
        authority: authority.clone(),
        state_proof: digest(b"state proof", &other).to_vec(),
    };
    assert!(verifier.verify(&other).is_err());
    other.evidence = CheckpointEvidence::Hybrid {
        authority: digest(b"authority", &other).to_vec(),
        state_proof: state_proof.clone(),
    };
    assert!(verifier.verify(&other).is_err());
    for evidence in [
        CheckpointEvidence::AuthoritySigned(authority),
        CheckpointEvidence::StateProof(state_proof),
    ] {
        checkpoint.evidence = evidence;
        assert!(verifier.verify(&checkpoint).is_err());
    }
}

#[test]
fn compaction_binds_proven_field_heads_and_winners_to_the_snapshot() {
    use db::block::compaction::{
        LwwCheckpointField, LwwCheckpointHead, LwwCheckpointSnapshot, ProvenLwwField,
    };
    use std::collections::BTreeMap;

    let (cut, _) = block(3, vec![]);
    let (head, _) = block(2, vec![]);
    let snapshot = LwwCheckpointSnapshot {
        cut,
        document_id: "doc".into(),
        collection_version: "version".into(),
        deleted: false,
        heads: vec![
            LwwCheckpointHead {
                field: "C".into(),
                cid: cut,
                priority: 3,
            },
            LwwCheckpointHead {
                field: "title".into(),
                cid: head,
                priority: 2,
            },
        ],
        fields: BTreeMap::from([(
            "title".into(),
            LwwCheckpointField {
                priority: 4,
                value: vec![7],
                winner: Some(head),
            },
        )]),
    };
    let claim = || ProvenLwwField {
        field: "title",
        head,
        head_priority: 2,
        winner_priority: 4,
        winner: head,
        winner_value: &[7],
    };
    snapshot.verify_proven_fields([claim()]).unwrap();
    assert!(snapshot
        .verify_proven_fields([ProvenLwwField {
            winner: cut,
            ..claim()
        }])
        .is_err());
    assert!(snapshot.verify_proven_fields([]).is_err());
    assert!(snapshot.verify_proven_fields([claim(), claim()]).is_err());
    assert!(snapshot
        .verify_proven_fields([ProvenLwwField {
            head: cut,
            ..claim()
        }])
        .is_err());
    assert!(snapshot
        .verify_proven_fields([ProvenLwwField {
            winner_value: &[8],
            ..claim()
        }])
        .is_err());
    assert!(snapshot
        .verify_proven_fields([ProvenLwwField {
            winner_priority: 2,
            ..claim()
        }])
        .is_err());
}

#[test]
fn compaction_replays_proof_profile_with_binary_cid_ties() {
    use std::sync::Arc;

    use db::AutoCommitMutator;
    use defra_core::{BlockCidProfile, DAGLink, LwwDeltaPayload, RequestContext};
    use document::{Document, NormalValue};
    use query::DocMutator;

    struct Verify([u8; 32]);

    impl db::block::compaction::CheckpointVerifier for Verify {
        fn verify(&self, checkpoint: &db::block::compaction::Checkpoint) -> db::Result<()> {
            if checkpoint.history_root != self.0 {
                return Err(db::Error::Other(
                    "unexpected proof history commitment".into(),
                ));
            }
            Ok(())
        }
    }

    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        let sdl = "type Entry { title: String }";
        db.add_collection(&RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let mut doc = Document::new(crate::common::schema::parsed(sdl));
        doc.set("title", NormalValue::String("initial".into()))
            .unwrap();
        let doc_id = AutoCommitMutator::new(db.clone())
            .create("Entry", doc)
            .await
            .unwrap()
            .doc_id;
        let collection = db.get_collection("Entry").unwrap().unwrap();
        let profile = BlockCidProfile::Blake2s256;
        let field = |value: &[u8]| {
            let block = Block::new(
                CrdtDelta::Lww(LwwDeltaPayload {
                    field_name: "title".into(),
                    priority: 2,
                    collection_version_id: collection.version_id().into(),
                    data: value.to_vec(),
                }),
                vec![],
                vec![],
            );
            let cid = block.generate_cid_with_profile(profile).unwrap();
            (cid, block)
        };
        let value_order_winner = field(&[0x62, b'a', b'a']);
        let cid_order_winner = (0..=99)
            .map(|number| {
                let value = format!("{number:02}");
                field(&[0x62, value.as_bytes()[0], value.as_bytes()[1]])
            })
            .find(|(cid, _)| cid.to_bytes() > value_order_winner.0.to_bytes())
            .unwrap();
        // The bytewise value ordering prefers "aa", while the proof profile
        // prefers the larger binary CID of the numeric string.
        let cut = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: collection.version_id().into(),
                priority: 2,
                status: 1,
            }),
            vec![],
            vec![
                DAGLink::new("title", value_order_winner.0),
                DAGLink::new("title", cid_order_winner.0),
            ],
        );
        let cut_cid = cut.generate_cid_with_profile(profile).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let blocks = txn.blockstore().unwrap();
        for (cid, block) in [(cut_cid, cut), value_order_winner, cid_order_winner.clone()] {
            blocks
                .set(&cid.to_bytes(), &block.to_dag_cbor().unwrap())
                .await
                .unwrap();
        }
        db::docid::map::set_block_doc_id_mapping(
            &system,
            &cut_cid.to_string(),
            &doc_id.to_string(),
        )
        .await
        .unwrap();
        drop((system, blocks));
        txn.commit().await.unwrap();
        let limits = SliceLimits {
            blocks: 8,
            bytes: 8192,
        };
        let snapshot = db
            .export_historical_lww_checkpoint_with_profile(
                "Entry",
                &doc_id.to_string(),
                cut_cid,
                limits,
                profile,
            )
            .await
            .unwrap();
        let CrdtDelta::Lww(winning_delta) = cid_order_winner.1.delta else {
            panic!("expected LWW delta");
        };
        assert_eq!(snapshot.fields["title"].winner, Some(cid_order_winner.0));
        assert_eq!(snapshot.fields["title"].value, winning_delta.data);
        let slice = db
            .inspect_compaction_slice(cut_cid, &[], limits)
            .await
            .unwrap();
        assert_eq!(slice.blocks.len(), 3);
        let history_root = slice.history_root(&cut_cid);
        let registry =
            db::block::compaction::CheckpointStore::new(db.as_ref(), Verify(history_root));
        let checkpoint = db::block::compaction::Checkpoint {
            cut: cut_cid,
            previous: Vec::new(),
            history_root,
            state_summary: snapshot.encode().unwrap(),
            evidence: db::block::compaction::CheckpointEvidence::StateProof(Vec::new()),
        };
        registry.record(&checkpoint, limits).await.unwrap();
        assert_eq!(registry.get(&cut_cid).await.unwrap(), Some(checkpoint));
        assert!(db
            .export_historical_lww_checkpoint("Entry", &doc_id.to_string(), cut_cid, limits)
            .await
            .is_err());
    })
    .unwrap();
}

#[test]
fn protected_checkpoint_requires_current_read_access_and_preserves_ownership() {
    use std::sync::Arc;

    use acp::{DocumentACP, PersistentZanzibarStore, ZanzibarDocumentACP};
    use db::block::compaction::{
        Checkpoint, CheckpointEvidence, CheckpointNoticeEvidence, CheckpointStore,
        CheckpointVerifier, CollectionTombstoneWatermark, FinalizedTombstone, HistoryWitness,
        LwwCheckpointHead, LwwCheckpointSnapshot,
    };

    struct Verify;

    impl CheckpointVerifier for Verify {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            if checkpoint.evidence
                == CheckpointEvidence::AuthoritySigned(checkpoint.state_summary.clone())
            {
                return Ok(());
            }
            Err(db::Error::Other("invalid test checkpoint evidence".into()))
        }
    }

    workers::block_on(async {
        let node =
            identity::RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
        let database = Arc::new(
            DB::with_options(
                RegolithStore::in_memory().unwrap(),
                db::DbOptions::default().with_node_identity(node),
            )
            .unwrap(),
        );
        let reader = database.node_did().unwrap();
        let owner =
            identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        database
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Entry @policy(id: "policy1", resource: "entries") { title: String }"#,
            )
            .await
            .unwrap();
        let acp: Arc<dyn DocumentACP> = Arc::new(ZanzibarDocumentACP::new(Arc::new(
            PersistentZanzibarStore::from_store(database.store().clone()),
        )));
        database.set_document_acp(acp.clone());

        let (missing, _) = block(1, vec![]);
        let (missing2, _) = block(2, vec![]);
        let doc_id = document::DocID::new_v0(missing).to_string();
        let schema = database.get_collection("Entry").unwrap().unwrap();
        let composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: schema.version_id().to_owned(),
                priority: 2,
                status: 1,
            }),
            vec![missing],
            vec![],
        );
        let cut = composite.generate_cid().unwrap();
        let summary = LwwCheckpointSnapshot {
            cut,
            document_id: doc_id.clone(),
            collection_version: schema.version_id().to_owned(),
            deleted: false,
            fields: Default::default(),
            heads: vec![LwwCheckpointHead {
                field: "C".into(),
                cid: cut,
                priority: 2,
            }],
        }
        .encode()
        .unwrap();
        let (history_root, witness) =
            HistoryWitness::for_cid(&[missing, missing2], &missing).unwrap();
        let checkpoint = Checkpoint {
            cut,
            previous: vec![],
            history_root,
            state_summary: summary.clone(),
            evidence: CheckpointEvidence::AuthoritySigned(summary),
        };
        let mut evidence = Vec::new();
        ciborium::into_writer(
            &CheckpointNoticeEvidence {
                checkpoint: checkpoint.clone(),
                witness,
            },
            &mut evidence,
        )
        .unwrap();
        let checkpoints = CheckpointStore::new(&database, Verify);
        checkpoints
            .stage_car_checkpoint(
                &missing,
                &defra_core::car::CarCheckpoint {
                    missing,
                    cut,
                    evidence,
                },
            )
            .await
            .unwrap();
        let limits = SliceLimits {
            blocks: 1,
            bytes: 4096,
        };
        let composite = &composite;
        async fn refused_fetch(_: Cid, _: usize) -> db::Result<bytes::Bytes> {
            panic!("denied reader requested a head")
        }
        let fetch = |cid: Cid, _: usize| async move {
            assert_eq!(cid, cut);
            Ok(bytes::Bytes::from(composite.to_dag_cbor().unwrap()))
        };
        let denied = checkpoints
            .recover_staged_lww("Entry", &doc_id, &missing, &cut, limits, refused_fetch)
            .await
            .unwrap_err();
        assert!(
            denied
                .to_string()
                .contains("checkpoint document has no live ACP registration"),
            "{denied}"
        );
        {
            let txn = database.new_txn(true).await.unwrap();
            assert!(!txn
                .blockstore()
                .unwrap()
                .has(&cut.to_bytes())
                .await
                .unwrap());
        }
        acp.register_doc_object(&owner, "policy1", "entries", &doc_id, &[])
            .await
            .unwrap();
        acp.add_actor_relationship(
            &owner,
            &reader,
            "policy1",
            "entries",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();
        let revoke = || {
            acp.delete_actor_relationship(
                &owner,
                &reader,
                "policy1",
                "entries",
                &doc_id,
                "reader",
                &[],
            )
        };
        let revoked = checkpoints
            .recover_staged_lww(
                "Entry",
                &doc_id,
                &missing,
                &cut,
                limits,
                |cid, limit| async move {
                    let head = fetch(cid, limit).await?;
                    revoke().await.unwrap();
                    Ok(head)
                },
            )
            .await
            .unwrap_err();
        assert!(
            revoked
                .to_string()
                .contains("checkpoint document is not readable by this replica"),
            "{revoked}"
        );
        let denied = checkpoints
            .recover_staged_lww("Entry", &doc_id, &missing, &cut, limits, refused_fetch)
            .await
            .unwrap_err();
        assert!(
            denied
                .to_string()
                .contains("checkpoint document is not readable by this replica"),
            "{denied}"
        );
        assert!(checkpoints.get(&cut).await.unwrap().is_none());
        {
            let txn = database.new_txn(true).await.unwrap();
            assert!(!txn
                .blockstore()
                .unwrap()
                .has(&cut.to_bytes())
                .await
                .unwrap());
        }
        acp.add_actor_relationship(
            &owner,
            &reader,
            "policy1",
            "entries",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();
        checkpoints
            .recover_staged_lww("Entry", &doc_id, &missing, &cut, limits, fetch)
            .await
            .unwrap();
        assert_eq!(
            acp.get_doc_owner("policy1", "entries", &doc_id)
                .await
                .unwrap(),
            Some(owner.clone()),
        );
        assert!(checkpoints.get(&cut).await.unwrap().is_some());
        acp.delete_actor_relationship(
            &owner,
            &reader,
            "policy1",
            "entries",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();
        let (_, witness2) = HistoryWitness::for_cid(&[missing, missing2], &missing2).unwrap();
        let mut evidence2 = Vec::new();
        ciborium::into_writer(
            &CheckpointNoticeEvidence {
                checkpoint: checkpoint.clone(),
                witness: witness2,
            },
            &mut evidence2,
        )
        .unwrap();
        checkpoints
            .stage_car_checkpoint(
                &missing2,
                &defra_core::car::CarCheckpoint {
                    missing: missing2,
                    cut,
                    evidence: evidence2,
                },
            )
            .await
            .unwrap();
        let denied = checkpoints
            .restore_lww_checkpoint("Entry", &doc_id, &missing2, &cut)
            .await
            .unwrap_err();
        assert!(
            denied
                .to_string()
                .contains("checkpoint document is not readable by this replica"),
            "{denied}"
        );
        assert!(database
            .compaction_checkpoint_for_block(&missing2)
            .await
            .unwrap()
            .is_none());

        let (deleted_head, _) = block(3, vec![cut]);
        let collection_id = schema.collection_id();
        let watermark = CollectionTombstoneWatermark {
            collection_id: collection_id.to_owned(),
            epoch: 1,
            predecessor: None,
            tombstones: vec![FinalizedTombstone {
                document_id: doc_id.clone(),
                deleted_head,
                covered_heads: vec![cut],
            }],
        };
        let state_summary = watermark.encode().unwrap();
        checkpoints
            .install_collection_watermark(
                collection_id,
                &Checkpoint {
                    cut: deleted_head,
                    previous: vec![],
                    history_root: [0; 32],
                    evidence: CheckpointEvidence::AuthoritySigned(state_summary.clone()),
                    state_summary,
                },
            )
            .await
            .unwrap();
        let latest = checkpoints.evict_finalized_tombstones("Entry").await;
        let at_epoch = checkpoints.evict_tombstones_at_epoch("Entry", 1).await;
        for result in [latest, at_epoch] {
            assert!(matches!(result, Err(db::Error::Other(message))
                if message == "automatic retirement requires a public collection"));
        }
        let txn = database.new_txn(true).await.unwrap();
        assert!(
            db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id)
                .await
                .unwrap()
                .is_some()
        );
    })
    .unwrap();
}
