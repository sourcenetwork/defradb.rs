//! What a block backup's import leaves in the node's block store.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use blockstore::{Blockstore, DefraBlockstore};
use car::record::StateRecord;
use car::{ArchiveReader, ArchiveWriter, CollRecord, Event, ReaderOptions, Record, WriterOptions};
use cid::Cid;
use db::index::build_gate::{GateWait, IndexBuildGate};
use db::merge::governance::{
    MergeCandidate, MergeGovernance, MergeValidator, MergeVerdict, MergeView, RedrivenMerge,
    RedrivenMergeSink,
};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{generate_cid_from_bytes, Block, CrdtDelta};
use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};

use super::backup_export::{add_user, export, node_in, run, users};

/// A collection and its `@chunk` collection: the article's body is cut into
/// chunk documents, which a backup carries and a restore recreates.
const ARTICLES: &str = r#"type Article { title: String body: String @chunk(maxChars: 64) }"#;

/// `file` written again with a collection record for each CID in `records`,
/// before its trailer: a file naming a collection's entry again and again.
fn with_collection_records(file: &[u8], records: &[Cid]) -> Vec<(Event, Vec<u8>)> {
    let mut writer = ArchiveWriter::new(WriterOptions::default()).unwrap();
    let mut out = Vec::new();
    for event in events(file) {
        let chunks = match &event {
            Event::Header(header) => writer.header(header).unwrap(),
            Event::Block { cid, bytes } => writer.block(cid, bytes).unwrap(),
            Event::Record(record) => writer.record(record).unwrap(),
            Event::Trailer { .. } => {
                let mut chunks = Vec::new();
                for collection in records {
                    let record = Record::Coll(CollRecord::new(*collection, Vec::new()));
                    chunks.extend(writer.record(&record).unwrap());
                }
                chunks.extend(writer.finish().unwrap().chunks);
                chunks
            }
            Event::Unknown { .. } | Event::End => continue,
        };
        out.push((event, chunks.concat()));
    }
    out
}

/// `events` imported into `database`, halted at the first refusal with its
/// error.
async fn import_events(database: &Arc<db::database::DB>, events: &[(Event, Vec<u8>)]) -> db::Error {
    let mut upload = db::backup::import_backup(database).await.unwrap();
    for (_, bytes) in events {
        if let Err(error) = upload.push(bytes.clone()).await {
            return error;
        }
    }
    match upload.finish().await {
        Ok(()) => panic!("the import is refused"),
        Err(error) => error,
    }
}

/// Every event of the backup `file`.
fn events(file: &[u8]) -> Vec<Event> {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut events = Vec::new();
    let mut rest = file;
    while !rest.is_empty() {
        let (now, later) = rest.split_at(reader.input_room().clamp(1, rest.len()));
        reader.feed(now).unwrap();
        while let Some(event) = reader.next_event().unwrap() {
            events.push(event);
        }
        rest = later;
    }
    events.extend(reader.finish().unwrap());
    events
}

/// `file` written again with the composite head of its updated document
/// replaced by a commit merging that head with a parent no file holds; that
/// head, and that commit.
fn with_a_missing_parent(file: &[u8]) -> (Vec<u8>, Cid, Cid) {
    let all = events(file);
    let block_of = |head: &Cid| {
        all.iter().find_map(|event| match event {
            Event::Block { cid, bytes } if cid == head => {
                Some(Block::from_dag_cbor(bytes).unwrap())
            }
            _ => None,
        })
    };
    let (head, mut block) = all
        .iter()
        .find_map(|event| match event {
            Event::Record(Record::Doc(doc)) => doc.heads.iter().find_map(|head| {
                let block = block_of(head)?;
                (*head != doc.genesis && matches!(block.delta, CrdtDelta::Composite(_)))
                    .then_some((*head, block))
            }),
            _ => None,
        })
        .unwrap();
    let ghost = generate_cid_from_bytes(b"a parent the backup leaves out").unwrap();
    let mut heads = vec![head, ghost];
    heads.sort_by_key(Cid::to_string);
    block.heads = Some(heads);
    block.delta.set_priority(block.delta.priority() + 1);
    let forged_bytes = block.to_dag_cbor().unwrap();
    let forged = generate_cid_from_bytes(&forged_bytes).unwrap();

    let mut writer = ArchiveWriter::new(WriterOptions::default()).unwrap();
    let mut out = Vec::new();
    for event in all {
        let chunks = match event {
            Event::Header(header) => writer.header(&header).unwrap(),
            Event::Block { cid, bytes } => {
                let mut chunks = writer.block(&cid, &bytes).unwrap();
                if cid == head {
                    chunks.extend(writer.block(&forged, &forged_bytes).unwrap());
                }
                chunks
            }
            Event::Record(mut record) => {
                if let Record::Doc(doc) = &mut record {
                    for named in doc.heads.iter_mut().filter(|named| **named == head) {
                        *named = forged;
                    }
                }
                writer.record(&record).unwrap()
            }
            Event::Trailer { .. } => writer.finish().unwrap().chunks,
            Event::Unknown { .. } | Event::End => continue,
        };
        out.extend(chunks.concat());
    }
    (out, head, forged)
}

/// Accepts every change to a governed collection.
struct Accept;

#[async_trait]
impl MergeValidator for Accept {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        Ok(MergeVerdict::Accept)
    }
}

/// Counts what the governance sweep forwards to the node's peers.
#[derive(Default)]
struct Forwarded(AtomicUsize);

#[async_trait]
impl RedrivenMergeSink for Forwarded {
    async fn forward(&self, _merged: RedrivenMerge) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// A head an import stored and refused to merge stays unmerged, so a peer's
/// history can still merge it, but the governance sweep, which re-drives
/// the node's unmerged governed commits as a peer's merge and forwards what
/// it merges, passes over it: it is the import's.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn the_sweep_forwards_no_block_a_refused_import_left_unmerged() {
    workers::block_on(async {
        let (source, runner) = users().await;
        let ada = add_user(&runner, "Ada").await;
        run(
            &runner,
            format!(r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Ada L"}}) {{ _docID }} }}"#),
        )
        .await;
        let (file, head, forged) = with_a_missing_parent(&export(&source, false).await.unwrap());

        let (database, _) = users().await;
        database.set_merge_governance(MergeGovernance::new(["User"]).with_validator(Arc::new(Accept)));
        let mut upload = db::backup::import_backup(&database).await.unwrap();
        let refused = match upload.push(file).await {
            Ok(()) => upload.finish().await.unwrap_err(),
            Err(error) => error,
        };
        assert!(
            refused
                .to_string()
                .contains(&format!("backup block {forged} names ")),
            "{refused}"
        );
        let blockstore = Arc::new(DefraBlockstore::new(Arc::clone(database.store()), true));
        assert!(!blockstore.is_merged(&head).await.unwrap());

        let handler = DbMergeHandler::new(Arc::clone(&database), blockstore);
        let forwarded = Arc::new(Forwarded::default());
        handler.set_redriven_merge_sink(forwarded.clone());
        handler.sweep_unmerged_governed().await;
        assert_eq!(forwarded.0.load(Ordering::Relaxed), 0);
    })
    .unwrap();
}

/// A sweep of every orphan block, as if each to-merge mark were past its
/// TTL: what it reclaimed.
async fn sweep_every_orphan(database: &Arc<db::database::DB>) -> usize {
    database
        .reclaim_orphan_blocks(u64::MAX, None, usize::MAX, &AtomicBool::new(false))
        .await
        .unwrap()
        .reclaimed
}

/// `file` written again with each section a frame of its own, as the
/// sections of its events: a reader of a prefix of them has every event
/// it holds.
fn by_event(file: &[u8]) -> Vec<(Event, Vec<u8>)> {
    let mut writer = ArchiveWriter::new(WriterOptions {
        frame_target: 1,
        ..WriterOptions::default()
    })
    .unwrap();
    let mut out = Vec::new();
    for event in events(file) {
        let chunks = match &event {
            Event::Header(header) => writer.header(header).unwrap(),
            Event::Block { cid, bytes } => writer.block(cid, bytes).unwrap(),
            Event::Record(record) => writer.record(record).unwrap(),
            Event::Trailer { .. } => writer.finish().unwrap().chunks,
            Event::Unknown { .. } | Event::End => continue,
        };
        out.push((event, chunks.concat()));
    }
    out
}

/// Ada's name after her `n`th update: 32 KiB, so that 150 of her updates
/// outweigh what an import holds before it stores them.
fn ada(n: usize) -> String {
    format!("Ada {n} {}", "x".repeat(32 << 10))
}

/// A backup of a document updated 200 times, one section a frame, and where
/// to halt its import: after the document's record and 300 of its blocks,
/// more bytes than the import holds before it stores them, and not its
/// whole history.
async fn a_long_history() -> (Vec<(Event, Vec<u8>)>, usize) {
    let (source, runner) = users().await;
    let id = add_user(&runner, "Ada").await;
    for n in 0..200 {
        run(
            &runner,
            format!(
                r#"mutation {{ update_User(docID: "{id}", input: {{name: "{}"}}) {{ _docID }} }}"#,
                ada(n)
            ),
        )
        .await;
    }
    let file = by_event(&export(&source, false).await.unwrap());
    let held = file
        .iter()
        .position(|(event, _)| matches!(event, Event::Record(Record::Doc(_))))
        .unwrap()
        + 301;
    assert!(file[..held]
        .iter()
        .rev()
        .take(300)
        .all(|(event, _)| matches!(event, Event::Block { .. })));
    assert!(matches!(file[held].0, Event::Block { .. }));
    (file, held)
}

/// An import of `file` on `database`, halted at `held`: it has stored some
/// of the document's blocks and merged none, its head coming at the end of
/// its history.
async fn halted_import(
    database: &Arc<db::database::DB>,
    file: &[(Event, Vec<u8>)],
    held: usize,
) -> db::backup::BackupUpload {
    let blockstore = DefraBlockstore::new(Arc::clone(database.store()), true);
    let mut upload = db::backup::import_backup(database).await.unwrap();
    let before = blockstore.get_unmerged().await.unwrap().len();
    for (_, bytes) in &file[..held] {
        upload.push(bytes.clone()).await.unwrap();
    }
    workers::timeout(std::time::Duration::from_secs(10), async {
        while blockstore.get_unmerged().await.unwrap().len() <= before {
            workers::delay(std::time::Duration::from_millis(10))
                .unwrap()
                .await
                .unwrap();
        }
    })
    .await
    .expect("the import stored no batch");
    upload
}

/// Ends the halted import and checks the document is whole.
async fn finishes_whole(
    mut upload: db::backup::BackupUpload,
    file: &[(Event, Vec<u8>)],
    held: usize,
    runner: &Arc<dyn query::QueryExecutor>,
) {
    for (_, bytes) in &file[held..] {
        upload.push(bytes.clone()).await.unwrap();
    }
    upload.finish().await.unwrap();
    assert_eq!(
        run(runner, "query { User { name } }".into()).await,
        serde_json::json!({ "User": [{ "name": ada(199) }] })
    );
}

/// A collection record for a collection the backup's version records do not
/// hold as `@branchable`: only those have one, and a file of them must not
/// grow what an import holds (`defra.backup.car.format`).
#[test]
#[mantra_macros::req_test("defra.backup.car.format")]
fn a_collection_record_for_a_plain_collection_is_refused() {
    workers::block_on(async {
        let (source, _) = users().await;
        let file = export(&source, false).await.unwrap();
        let plain = events(&file)
            .into_iter()
            .find_map(|event| match event {
                Event::Record(Record::State(StateRecord::Version(version))) => {
                    Some(version.collection_id)
                }
                _ => None,
            })
            .unwrap();
        let repeated = with_collection_records(&file, &[plain; 4]);
        let (database, _) = users().await;
        let refused = import_events(&database, &repeated).await;
        assert!(
            refused
                .to_string()
                .contains(&format!("backup collection record for {plain}")),
            "{refused}"
        );
    })
    .unwrap();
}

/// An import runs longer than an unmerged block's TTL, and the orphan sweep
/// that reclaims every aged block runs while blocks it stored wait for their
/// head: the sweep leaves them, and the import finishes whole.
#[test]
#[mantra_macros::req_test("defra.orphan_gc.import")]
fn the_orphan_sweep_leaves_what_a_running_import_stored() {
    workers::block_on(async {
        let (file, held) = a_long_history().await;
        let (database, runner) = users().await;
        let upload = halted_import(&database, &file, held).await;
        assert_eq!(sweep_every_orphan(&database).await, 0);
        finishes_whole(upload, &file, held, &runner).await;
    })
    .unwrap();
}

/// A block of the history the node held unmerged before the import, a
/// peer's fetch, is one the import needs as much: it is the import's while
/// the import runs, and the sweep leaves it.
#[test]
#[mantra_macros::req_test("defra.orphan_gc.import")]
fn the_orphan_sweep_leaves_a_block_a_peer_fetched_that_a_running_import_needs() {
    workers::block_on(async {
        let (file, held) = a_long_history().await;
        let (cid, bytes) = file[held - 150..held]
            .iter()
            .find_map(|(event, _)| match event {
                Event::Block { cid, bytes } => Some((*cid, bytes.clone())),
                _ => None,
            })
            .unwrap();
        let (database, runner) = users().await;
        DefraBlockstore::new(Arc::clone(database.store()), true)
            .put(&cid, &bytes)
            .await
            .unwrap();
        let upload = halted_import(&database, &file, held).await;
        assert_eq!(sweep_every_orphan(&database).await, 0);
        finishes_whole(upload, &file, held, &runner).await;
    })
    .unwrap();
}

/// A peer's merge of a block a running import stored, deferred, leaves it
/// the import's: the sweep leaves it, and the import finishes whole.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_peer_merge_left_unmerged_while_an_import_runs_leaves_the_block_the_imports() {
    use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
    workers::block_on(async {
        let (file, held) = a_long_history().await;
        let (database, runner) = users().await;
        let upload = halted_import(&database, &file, held).await;
        let blockstore = Arc::new(DefraBlockstore::new(Arc::clone(database.store()), true));
        let mut stored = None;
        for (event, _) in file[..held].iter().rev() {
            if let Event::Block { cid, bytes } = event {
                if blockstore.has(cid).await.unwrap()
                    && matches!(
                        Block::from_dag_cbor(bytes).unwrap().delta,
                        CrdtDelta::Composite(_)
                    )
                {
                    stored = Some((*cid, bytes.clone()));
                    break;
                }
            }
        }
        let (cid, bytes) = stored.unwrap();
        database.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(DeferOnce::default())),
        );
        let handler = DbMergeHandler::new(Arc::clone(&database), Arc::clone(&blockstore));
        let deferred = handler
            .handle_block(&cid, &bytes, BlockMetadata::recovery())
            .await;
        assert!(
            !matches!(deferred, Ok(MergeOutcome::Merged)),
            "{deferred:?}"
        );

        assert_eq!(sweep_every_orphan(&database).await, 0);
        finishes_whole(upload, &file, held, &runner).await;
    })
    .unwrap();
}

/// Whether `cid`'s to-merge mark still names an import, `None` once the
/// block has none.
async fn tagged(database: &Arc<db::database::DB>, cid: &Cid) -> Option<bool> {
    use storage::corekv::Key;
    let txn = database.new_txn(true).await.unwrap();
    let mark = txn
        .blockstore()
        .unwrap()
        .get(&storage::keys::blockstore::ToMergeIndexKey::new(*cid).bytes())
        .await
        .unwrap();
    let _ = txn.discard();
    mark.map(|mark| storage::stores::blockstore::marker_imported(&mark))
}

/// A peer's merge that leaves a block the running import stored unmerged
/// keeps the import's tag while the import runs; once the import ends,
/// here cut short, the block is the peer's, and the governance sweep takes
/// it up, the only one of the unmerged blocks the import left it re-drives.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_block_a_peer_deferred_while_an_import_ran_is_the_peers_once_it_ends() {
    use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
    workers::block_on(async {
        let (file, held) = a_long_history().await;
        let (database, _runner) = users().await;
        let upload = halted_import(&database, &file, held).await;
        let blockstore = Arc::new(DefraBlockstore::new(Arc::clone(database.store()), true));
        let mut stored = None;
        for (event, _) in file[..held].iter().rev() {
            if let Event::Block { cid, bytes } = event {
                if blockstore.has(cid).await.unwrap()
                    && matches!(
                        Block::from_dag_cbor(bytes).unwrap().delta,
                        CrdtDelta::Composite(_)
                    )
                {
                    stored = Some((*cid, bytes.clone()));
                    break;
                }
            }
        }
        let (cid, bytes) = stored.unwrap();
        database.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(DeferOnce::default())),
        );
        let handler = DbMergeHandler::new(Arc::clone(&database), Arc::clone(&blockstore));
        let deferred = handler
            .handle_block(&cid, &bytes, BlockMetadata::recovery())
            .await;
        assert!(
            !matches!(deferred, Ok(MergeOutcome::Merged)),
            "{deferred:?}"
        );
        assert_eq!(tagged(&database, &cid).await, Some(true));

        drop(upload);
        workers::timeout(std::time::Duration::from_secs(10), async {
            while tagged(&database, &cid).await != Some(false) {
                workers::delay(std::time::Duration::from_millis(10))
                    .unwrap()
                    .await
                    .unwrap();
            }
        })
        .await
        .expect("the block a peer deferred is still the import's once it ended");

        assert_eq!(handler.sweep_unmerged_governed().await, 1);
    })
    .unwrap();
}

/// Once no import runs, what a refused one stored and never merged is
/// reclaimed as any orphan block is.
#[test]
#[mantra_macros::req_test("defra.orphan_gc.import")]
fn the_orphan_sweep_reclaims_what_a_refused_import_left() {
    workers::block_on(async {
        let (source, runner) = users().await;
        let ada = add_user(&runner, "Ada").await;
        run(
            &runner,
            format!(r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Ada L"}}) {{ _docID }} }}"#),
        )
        .await;
        let (file, head, _) = with_a_missing_parent(&export(&source, false).await.unwrap());

        let (database, _) = users().await;
        let mut upload = db::backup::import_backup(&database).await.unwrap();
        let refused = match upload.push(file).await {
            Ok(()) => upload.finish().await.is_err(),
            Err(_) => true,
        };
        assert!(refused);
        let blockstore = DefraBlockstore::new(Arc::clone(database.store()), true);
        assert!(blockstore.has(&head).await.unwrap());

        assert!(sweep_every_orphan(&database).await > 0);
        assert!(!blockstore.has(&head).await.unwrap());
    })
    .unwrap();
}

/// Defers the first change it judges, naming nothing to wait for, and
/// accepts every one after.
#[derive(Default)]
struct DeferOnce(AtomicBool);

#[async_trait]
impl MergeValidator for DeferOnce {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        Ok(match self.0.swap(true, Ordering::SeqCst) {
            true => MergeVerdict::Accept,
            false => MergeVerdict::defer("not yet", Vec::<Cid>::new()),
        })
    }
}

/// A head a refused import left is the peer's once a peer's merge takes it:
/// a merge that leaves it unmerged, deferred with nothing to wait for, hands
/// it to the governance sweep, which re-drives, applies and forwards it.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn a_head_a_refused_import_left_is_the_peers_once_a_peer_sends_it() {
    use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
    workers::block_on(async {
        let (source, runner) = users().await;
        let ada = add_user(&runner, "Ada").await;
        run(
            &runner,
            format!(r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Ada L"}}) {{ _docID }} }}"#),
        )
        .await;
        let (file, head, _) = with_a_missing_parent(&export(&source, false).await.unwrap());

        let (database, runner) = users().await;
        let mut upload = db::backup::import_backup(&database).await.unwrap();
        let refused = match upload.push(file).await {
            Ok(()) => upload.finish().await.is_err(),
            Err(_) => true,
        };
        assert!(refused);
        database.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(DeferOnce::default())),
        );
        let blockstore = Arc::new(DefraBlockstore::new(Arc::clone(database.store()), true));
        let bytes = blockstore.get(&head).await.unwrap().unwrap();
        let handler = DbMergeHandler::new(Arc::clone(&database), Arc::clone(&blockstore));
        let forwarded = Arc::new(Forwarded::default());
        handler.set_redriven_merge_sink(forwarded.clone());

        let deferred = handler
            .handle_block(&head, &bytes, BlockMetadata::recovery())
            .await;
        assert!(!matches!(deferred, Ok(MergeOutcome::Merged)), "{deferred:?}");
        assert!(!blockstore.is_merged(&head).await.unwrap());
        handler.sweep_unmerged_governed().await;

        assert_eq!(forwarded.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            run(&runner, "query { User { name } }".into()).await,
            serde_json::json!({ "User": [{ "name": "Ada L" }] })
        );
    })
    .unwrap();
}

/// A backup holding a `@chunk` collection imports into an empty node: the
/// chunk collection is restored with its parent, as the node that made it
/// served it, and the article reads back with its chunks. An import that
/// activated versions as a user does would refuse the generated collection
/// (`backup ... holds the chunks of ...`), and no chunked backup could come
/// back (`defra.backup.car.import.faithful`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn a_chunked_backup_imports_with_its_chunk_collection() {
    workers::block_on(async {
        let (_, source, runner) =
            node_in(ARTICLES, db::DbOptions::new().with_development(true)).await;
        let long = r"Paragraph one is long enough to be a chunk of its own.\n\nParagraph two is long enough too.";
        run(
            &runner,
            format!(
                r#"mutation {{ add_Article(input: {{title: "t", body: "{long}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        let file = export(&source, false).await.unwrap();

        let (_, target, target_runner) =
            node_in("type Other { x: Int }", db::DbOptions::new().with_development(true)).await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        let data = run(&target_runner, "query { Article { title body } }".into()).await;
        assert_eq!(
            data["Article"][0]["title"].as_str(),
            Some("t"),
            "the article came back ({data})"
        );
    })
    .unwrap();
}

/// An index a backup restores on a collection the node already serves is
/// checked as the import's own write, `new-index` alone, not as a user's index
/// creation, which Go orders as `get-collection` first
/// (`defra.acp.nac.collection_scope`): a store that holds no node identity but
/// whose caller holds exactly what `defradb backup import --local` requires
/// before it reads a file — `backup-import`, `patch-collection`, `new-index`,
/// `new-encrypted-index` and `set-migration`
/// (`defra.backup.car.import.local_file`) — restores the index the version
/// record lists. A path that asked for `get-collection` too would refuse it
/// with `not authorized to perform operation. Permission: get-collection`,
/// after its definitions were merged.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_index_restores_for_a_caller_that_may_only_import() {
    use acp::nac::NodePermission;
    use acp::PersistentZanzibarStore;
    use db::nac::{NacConfig, NacManager};
    use defra_core::RequestContext;
    use identity::Did;
    use schema::{IndexedFieldDescription, OrderedIndexDescription};

    workers::block_on(async {
        let sdl = "type User { name: String age: Int }";
        // The backup: a node holding an ordered index on `name`.
        let (_, source, runner) = node_in(sdl, db::DbOptions::new().with_development(true)).await;
        add_user(&runner, "Ada").await;
        let fields = vec![IndexedFieldDescription {
            name: "name".into(),
            descending: false,
        }];
        source
            .create_index(
                "User",
                Some("by_name"),
                fields.clone(),
                schema::IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap();
        let file = export(&source, false).await.unwrap();

        // The target: a store whose node access control is enabled and which
        // holds no node identity, so the import's own writes run as its
        // caller, as `defradb backup import --local --identity` runs them.
        let (store, target, _) = node_in("type Other { x: Int }", db::DbOptions::new()).await;
        let nac = Arc::new(NacManager::new_bound(
            Arc::new(PersistentZanzibarStore::from_store(Arc::clone(&store))),
            NacConfig::new().with_enabled(),
        ));
        let owner = Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        let importer =
            Did::new("did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH").unwrap();
        nac.initialize(Some(&owner)).await.unwrap();
        // The caller may import and make the writes an import's records need,
        // as the command checks before it reads a file, and holds neither
        // `get-collection` nor `new-index` on any collection or on the node
        // as the wildcard.
        for permission in [
            NodePermission::BackupImport,
            NodePermission::CollectionPatch,
            NodePermission::IndexCreate,
            NodePermission::EncryptedIndexAdd,
            NodePermission::MigrationSet,
        ] {
            nac.add_permission_grant(&owner, &importer, permission)
                .await
                .unwrap();
        }
        target.set_nac_manager(nac);
        assert!(
            target.node_did().is_none(),
            "the store holds no node identity, so the import's writes run as its caller"
        );

        let caller = RequestContext::default().with_identity(Some(importer.to_string()));
        let mut upload = db::backup::import_backup_as(&caller, &target)
            .await
            .unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();

        let restored = target
            .get_collection("User")
            .unwrap()
            .expect("the collection came back");
        assert!(
            restored
                .get_indexes()
                .iter()
                .any(|index| index.name == "by_name"),
            "the index the version record lists is restored ({:?})",
            restored.get_indexes()
        );
    })
    .unwrap();
}

/// Stopping an upload before its trailer settles the documents whose records
/// ended, without recording the archive (`defra.backup.car.import`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn stopping_an_upload_settles_completed_documents() {
    workers::block_on(async {
        let (source, runner) = users().await;
        add_user(&runner, "Ada").await;
        add_user(&runner, "Grace").await;
        let file = by_event(&export(&source, false).await.unwrap());
        let (database, runner) = users().await;
        let mut upload = db::backup::import_backup(&database).await.unwrap();
        for (_, bytes) in &file[..file.len() - 1] {
            upload.push(bytes.clone()).await.unwrap();
        }
        upload.stop().await;
        assert_eq!(
            run(&runner, "query { User { name } }".into()).await,
            serde_json::json!({ "User": [{ "name": "Ada" }] })
        );
    })
    .unwrap();
}

/// Holds an index backfill at its first batch until the test opens it.
#[derive(Default)]
struct HeldGate {
    entered: regolith::sync::Event,
    open: regolith::sync::Event,
}

impl IndexBuildGate for HeldGate {
    fn enter<'gate>(&'gate self, _collection_id: &'gate str, _index_id: u32) -> GateWait<'gate> {
        Box::pin(async move {
            self.entered.set();
            self.open.wait().await;
        })
    }
}

/// An import into a node whose active version carries an index whose backfill
/// is still in progress does not record completion while that backfill runs:
/// it awaits the build and records only once it is built.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn an_import_awaits_an_unfinished_index_backfill_before_recording_completion() {
    workers::block_on(async {
        let (source, source_runner) = users().await;
        add_user(&source_runner, "Ada").await;
        let file = export(&source, false).await.unwrap();

        let gate = Arc::new(HeldGate::default());
        let (_, target, target_runner) = node_in(
            "type User { name: String }",
            db::DbOptions::new()
                .with_development(true)
                .with_index_build_gate(gate.clone()),
        )
        .await;

        let creator = Arc::clone(&target);
        let fields = vec![IndexedFieldDescription {
            name: "name".to_string(),
            descending: false,
        }];
        let kind = IndexKind::Ordered(OrderedIndexDescription { unique: false });
        let index_task = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                creator
                    .create_index("User", Some("by_name"), fields, kind)
                    .await
            },
        )
        .unwrap();
        gate.entered.wait().await;

        let mut upload = db::backup::import_backup(&target).await.unwrap();
        let importer = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                upload.push(file).await?;
                upload.finish().await
            },
        )
        .unwrap();
        workers::delay(std::time::Duration::from_millis(300))
            .unwrap()
            .await
            .unwrap();
        assert!(
            !importer.is_finished(),
            "the import recorded completion while an index backfill was still in progress"
        );

        gate.open.set();
        index_task.await.unwrap().unwrap();
        importer.await.unwrap().unwrap();

        let collection_id = target
            .require_collection("User")
            .unwrap()
            .collection_id()
            .to_owned();
        assert!(
            target
                .list_index_actions(&collection_id)
                .await
                .unwrap()
                .is_empty(),
            "the backfill did not finish before the import completed"
        );
        let data = run(&target_runner, "query { User { name } }".into()).await;
        assert_eq!(data, serde_json::json!({ "User": [{ "name": "Ada" }] }));
    })
    .unwrap();
}

/// An upload aborted after one document's record ended and the next document's
/// record began settles the completed document, restores nothing of the
/// incomplete one, and leaves the archive unrecorded so a later import of the
/// whole file finishes it.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn an_aborted_import_settles_completed_spans_and_leaves_the_archive_unrecorded() {
    workers::block_on(async {
        let (source, source_runner) = users().await;
        add_user(&source_runner, "Ada").await;
        add_user(&source_runner, "Grace").await;
        let file = export(&source, false).await.unwrap();
        let events = by_event(&file);
        let documents: Vec<usize> = events
            .iter()
            .enumerate()
            .filter_map(|(index, (event, _))| {
                matches!(event, Event::Record(Record::Doc(_))).then_some(index)
            })
            .collect();
        assert!(documents.len() >= 2, "the backup holds two documents");
        // Through the second document's record: the first record ended (its
        // span is pending), the second has only begun.
        let prefix: Vec<u8> = events[..=documents[1]]
            .iter()
            .flat_map(|(_, bytes)| bytes.clone())
            .collect();

        let (target, target_runner) = users().await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(prefix).await.unwrap();
        upload.abort().await;

        let settled = run(&target_runner, "query { User { name } }".into()).await;
        assert_eq!(
            settled["User"].as_array().unwrap().len(),
            1,
            "an aborted import did not settle the document whose record ended: {settled}"
        );

        let mut finish = db::backup::import_backup(&target).await.unwrap();
        finish.push(file).await.unwrap();
        finish.finish().await.unwrap();
        let finished = run(&target_runner, "query { User { name } }".into()).await;
        assert_eq!(
            finished["User"].as_array().unwrap().len(),
            2,
            "the aborted import recorded its archive, so the whole file did not finish it: {finished}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn another_importer_finishes_without_granting_the_genesis_signer_ownership() {
    provisional_owner_at_completion(false);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_purge_clears_the_provisional_release_before_a_recreate() {
    provisional_owner_at_completion(true);
}

fn provisional_owner_at_completion(purge: bool) {
    use acp::ZanzibarStore;
    use crypto::{Key as _, PrivateKey as _};
    use defra_core::RequestContext;
    use query::mutator::DocMutator;
    workers::block_on(async {
        let options = || db::DbOptions::new().with_development(true);
        let (_, source, _) = node_in(
            r#"type Users @policy(id: "replica-policy", resource: "users") { name: String }"#,
            options(),
        )
        .await;
        let key = crypto::generate_ed25519().unwrap();
        let public_key = key.public_key();
        let signing =
            RequestContext::ambient().with_signing(Some(defra_core::signing::SigningConfig {
                key_type: defra_core::signing::SigningKeyType::Ed25519,
                private_key_bytes: key.raw_owned(),
                public_key_bytes: public_key.raw_owned(),
                public_key_hex: hex::encode(public_key.raw()),
                remote_signer: None,
                signing_authorization: None,
            }));
        let mut doc = document::Document::new(
            source
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .schema_arc(),
        );
        doc.set("name", document::NormalValue::String("Ada".into()))
            .unwrap();
        let id = db::write::autocommit::AutoCommitMutator::new(source.clone())
            .create_as(&signing, "Users", doc)
            .await
            .unwrap()
            .doc_id;
        let file = export(&source, false).await.unwrap();
        let (store, target, _) = node_in("type Other { x: Int }", options()).await;
        let acl = Arc::new(acp::PersistentZanzibarStore::from_store(store));
        target.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(acl.clone())));
        let frames = by_event(&file);
        let mut first = db::backup::import_backup(&target).await.unwrap();
        for (_, bytes) in &frames[..frames.len() - 1] {
            first.push(bytes.clone()).await.unwrap();
        }
        first.stop().await;
        let caller = RequestContext::default().with_identity(Some("did:key:z6Mkother".into()));
        let mut second = db::backup::import_backup_as(&caller, &target)
            .await
            .unwrap();
        let marks = || async {
            let txn = target.new_txn(true).await.unwrap();
            let mut iter = txn
                .systemstore()
                .unwrap()
                .iterator(datastore::IterOptions::new().with_prefix(b"/backup/created/".to_vec()))
                .await
                .unwrap();
            let mut keys = Vec::new();
            while let Some(pair) = iter.next().await.unwrap() {
                keys.push(String::from_utf8(pair.key.to_vec()).unwrap());
            }
            iter.close().await.unwrap();
            let _ = txn.discard();
            keys
        };
        if purge {
            second.push(file.clone()).await.unwrap();
            second.stop().await;
            let before = marks().await;
            assert!(
                before.iter().any(|key| key.contains("/release/")),
                "{before:?}"
            );
            let purged = target
                .purge_by_doc_ids("Users", &[id.clone()], None)
                .await
                .unwrap();
            assert_eq!(purged, 1);
            let keys = marks().await;
            assert!(
                keys.iter().all(|key| key.contains("/collection/")),
                "{keys:?}"
            );
            let mut recreated = document::Document::new(
                target
                    .get_collection("Users")
                    .unwrap()
                    .unwrap()
                    .schema_arc(),
            );
            recreated
                .set("name", document::NormalValue::String("Ada".into()))
                .unwrap();
            let actual = db::write::autocommit::AutoCommitMutator::new(target.clone())
                .create_as(
                    &signing
                        .clone()
                        .with_identity(Some(public_key.did().unwrap())),
                    "Users",
                    recreated,
                )
                .await
                .unwrap();
            assert_eq!(actual.doc_id, id);
            let owners = acl
                .get_relation_subjects(
                    "replica-policy",
                    "users",
                    &id.to_string(),
                    acp::OWNER_RELATION,
                )
                .await
                .unwrap();
            assert_eq!(owners.len(), 1);
            second = db::backup::import_backup_as(&caller, &target)
                .await
                .unwrap();
        }
        second.push(file).await.unwrap();
        second.finish().await.unwrap();
        let owners = acl
            .get_relation_subjects(
                "replica-policy",
                "users",
                &id.to_string(),
                acp::OWNER_RELATION,
            )
            .await
            .unwrap();
        assert_eq!(owners.len(), usize::from(purge));
    })
    .unwrap();
}
