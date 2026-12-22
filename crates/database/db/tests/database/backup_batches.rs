//! An import commits a backup's documents a batch at a time: its log syncs
//! a few times a batch, not several times a document.

use std::sync::Arc;

use async_trait::async_trait;
use car::{ArchiveReader, ArchiveWriter, Event, ReaderOptions, Record, WriterOptions};
use cid::Cid;
use db::merge::governance::{
    MergeCandidate, MergeGovernance, MergeValidator, MergeVerdict, MergeView,
};
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator as _;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::backends::DurabilityMode;
use storage::{RegolithStore, RegolithStoreOptions};

/// Documents in the backup: fewer than one batch holds.
const DOCUMENTS: usize = 400;

/// Documents in the revoke test's backup: more than one batch's documents,
/// so the backup holds more than one batch.
const REVOKED_DOCUMENTS: usize = 1300;

/// A development database over `store`, the only kind that exports and
/// imports with no access control.
async fn database(store: RegolithStore) -> Arc<DB> {
    Arc::new(
        DB::open_from_arc_with_options(
            Arc::new(store),
            db::DbOptions::new().with_development(true),
        )
        .await
        .unwrap(),
    )
}

/// A backup of `DOCUMENTS` users of the collection `sdl` defines, in two
/// teams.
async fn backup(sdl: &str) -> Vec<u8> {
    backup_of(sdl, DOCUMENTS).await
}

/// A backup of `documents` users of the collection `sdl` defines.
async fn backup_of(sdl: &str, documents: usize) -> Vec<u8> {
    let source = database(RegolithStore::in_memory().unwrap()).await;
    source
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let version = source.get_collection("User").unwrap().unwrap().schema_arc();
    let mutator = db::write::autocommit::AutoCommitMutator::new(Arc::clone(&source));
    for user in 0..documents {
        let mut doc = Document::new(Arc::clone(&version));
        doc.set("name", NormalValue::String(format!("user {user}")))
            .unwrap();
        // Alike values: documents share these field blocks.
        doc.set("team", NormalValue::String(format!("team {}", user % 2)))
            .unwrap();
        mutator.create("User", doc).await.unwrap();
    }
    let mut stream = db::backup::export_backup(&source, db::backup::ExportOptions::default())
        .await
        .unwrap();
    let mut file = Vec::new();
    while let Some(chunk) = stream.next().await.unwrap() {
        file.extend_from_slice(&chunk);
    }
    file
}

/// How many users `database` answers.
async fn users(database: &Arc<DB>) -> usize {
    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(Arc::clone(database)),
        DbCollectionProvider::new_arc(Arc::clone(database)),
    );
    let response = runner
        .execute(QueryRequest::new("query { User { _docID } }"))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()["User"].as_array().unwrap().len()
}

/// The log syncs an import of `file` into an on-disk store with the node's
/// default durability costs, and the users it then answers.
async fn import_syncs(file: Vec<u8>) -> (u64, usize) {
    let dir = tempfile::tempdir().unwrap();
    let stats = Arc::new(regolith::Statistics::with_level(
        regolith::StatsLevel::ExceptHistogramOrTimers,
    ));
    let mut options = RegolithStoreOptions::new().with_durability(DurabilityMode::Immediate);
    options.engine = options.engine.statistics(Some(Arc::clone(&stats)));
    let target = database(RegolithStore::open_with_options(dir.path(), options).unwrap()).await;
    let before = stats.get_ticker(regolith::Ticker::WalSyncCount);
    let mut upload = db::backup::import_backup(&target).await.unwrap();
    upload.push(file).await.unwrap();
    upload.finish().await.unwrap();
    let syncs = stats.get_ticker(regolith::Ticker::WalSyncCount) - before;
    (syncs, users(&target).await)
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
fn an_import_syncs_its_log_a_few_times_a_batch_not_per_document() {
    workers::block_on(async {
        let (syncs, users) =
            import_syncs(backup("type User { name: String, team: String }").await).await;
        assert_eq!(users, DOCUMENTS);
        // One by one, each document cost its blocks, its merge and its merged
        // marks a sync each.
        assert!(
            syncs < DOCUMENTS as u64 / 4,
            "{syncs} log syncs for {DOCUMENTS} documents"
        );
    })
    .unwrap();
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

/// `file` written again with the second document record's genesis replaced
/// by a block the file does not hold, so that document's head lookup fails
/// after the first document's head is queued to merge.
fn with_a_missing_second_genesis(file: &[u8]) -> (Vec<u8>, Cid) {
    let ghost =
        defra_core::block::generate_cid_from_bytes(b"a genesis the backup leaves out").unwrap();
    let mut writer = ArchiveWriter::new(WriterOptions::default()).unwrap();
    let mut out = Vec::new();
    let mut documents = 0;
    for event in events(file) {
        let chunks = match event {
            Event::Header(header) => writer.header(&header).unwrap(),
            Event::Block { cid, bytes } => writer.block(&cid, &bytes).unwrap(),
            Event::Record(mut record) => {
                if let Record::Doc(doc) = &mut record {
                    documents += 1;
                    if documents == 2 {
                        doc.genesis = ghost;
                    }
                }
                writer.record(&record).unwrap()
            }
            Event::Trailer { .. } => writer.finish().unwrap().chunks,
            Event::Unknown { .. } | Event::End => continue,
        };
        out.extend(chunks.concat());
    }
    (out, ghost)
}

/// `file` written again with the first document record naming only a head the
/// file does not hold, so that head is awaited while later documents merge.
fn with_a_missing_first_head(file: &[u8]) -> (Vec<u8>, Cid) {
    let ghost =
        defra_core::block::generate_cid_from_bytes(b"a head the backup leaves out").unwrap();
    let mut writer = ArchiveWriter::new(WriterOptions::default()).unwrap();
    let mut out = Vec::new();
    let mut documents = 0;
    for event in events(file) {
        let chunks = match event {
            Event::Header(header) => writer.header(&header).unwrap(),
            Event::Block { cid, bytes } => writer.block(&cid, &bytes).unwrap(),
            Event::Record(mut record) => {
                if let Record::Doc(doc) = &mut record {
                    documents += 1;
                    if documents == 1 {
                        doc.heads = vec![ghost];
                    }
                }
                writer.record(&record).unwrap()
            }
            Event::Trailer { .. } => writer.finish().unwrap().chunks,
            Event::Unknown { .. } | Event::End => continue,
        };
        out.extend(chunks.concat());
    }
    (out, ghost)
}

/// Defers each composite it judges the first time and accepts it after: a
/// validator that settles once what it waited for committed, whichever path
/// it is judged on. Each deferred head is recorded, so a test can assert
/// that one deferred and that it was judged again.
struct DeferOnce {
    /// The composites this validator has seen: it defers the first sighting
    /// and accepts the rest. A lock-free map's insert-if-absent is the
    /// atomic first-sighting test, so no lock makes it `Sync` (house rule:
    /// `regolith::sync`, never `std::sync::{Mutex, RwLock}`).
    seen: regolith::sync::HopscotchMap<Cid, (), rapidhash::fast::RandomState>,
    deferred: std::sync::atomic::AtomicUsize,
    retried: std::sync::atomic::AtomicUsize,
}

impl DeferOnce {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: regolith::sync::HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            deferred: std::sync::atomic::AtomicUsize::new(0),
            retried: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// How many times a composite was judged again after deferring.
    fn retried(&self) -> usize {
        self.retried.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many composites deferred in all.
    fn deferred(&self) -> usize {
        self.deferred.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[async_trait]
impl MergeValidator for DeferOnce {
    async fn validate(
        &self,
        candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        // `insert_if_absent` answers the head first seen with `None`: that
        // judgement defers, and every later one accepts.
        if self.seen.insert_if_absent(*candidate.cid, ()).is_none() {
            self.deferred
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(MergeVerdict::defer("not visible yet", Vec::<Cid>::new()));
        }
        self.retried
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(MergeVerdict::Accept)
    }
}

/// A head a shared transaction's validator defers merges alone once the
/// batch commits: the document it waited for is visible there, so the import
/// finishes whole rather than failing on a retryable verdict.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
fn a_batch_retries_a_head_a_governance_verdict_deferred() {
    workers::block_on(async {
        let file = backup("type User { name: String, team: String }").await;
        let target = database(RegolithStore::in_memory().unwrap()).await;
        let validator = DeferOnce::new();
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::clone(&validator) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        assert_eq!(users(&target).await, DOCUMENTS);
        assert!(validator.deferred() > 0, "no head deferred");
        // The deferred heads were merged again, not dropped: routing them is
        // what `merge_run`'s deferred set does.
        assert_eq!(
            validator.retried(),
            validator.deferred(),
            "a deferred head was never judged again"
        );
    })
    .unwrap();
}

/// A head merged alone whose verdict defers settles on its retry rather than
/// failing the import: `merge_one` routes a retryable verdict to the
/// deferred set as the shared transaction does.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
fn a_lone_head_that_defers_settles_rather_than_failing_the_import() {
    workers::block_on(async {
        // One document's heads merge one at a time, never in a shared
        // transaction: this defers on `merge_one`'s path alone.
        let file = backup_of("type User { name: String, team: String }", 1).await;
        let target = database(RegolithStore::in_memory().unwrap()).await;
        let validator = DeferOnce::new();
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::clone(&validator) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        assert_eq!(users(&target).await, 1);
        assert!(validator.deferred() > 0, "no head deferred");
        assert_eq!(
            validator.retried(),
            validator.deferred(),
            "a lone deferred head was never judged again"
        );
    })
    .unwrap();
}

/// Refuses every document: a validator that fails each head, so an import
/// answers what its first refusal names and merges nothing it refused
/// (`defra.backup.car.import`, `INV_RefusedNeverMerged`).
struct RefuseAll;

#[async_trait]
impl MergeValidator for RefuseAll {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        Ok(MergeVerdict::reject("every document is refused"))
    }
}

/// An import that fails every document answers one of them and merges
/// nothing it refused (`defra.backup.car.import`, `INV_RefusedNeverMerged`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_that_refuses_every_document_merges_none_of_them() {
    workers::block_on(async {
        let file = backup("type User { name: String, team: String }").await;
        let target = database(RegolithStore::in_memory().unwrap()).await;
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(RefuseAll) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let refused = upload.finish().await.unwrap_err().to_string();
        assert!(
            refused.contains("every document is refused"),
            "the import did not answer the refusal: {refused}"
        );
        assert_eq!(users(&target).await, 0, "a refused document merged anyway");
    })
    .unwrap();
}

/// An import whose earlier document's merge fails and whose later document's
/// head lookup fails answers the earlier document's own error
/// (`defra.backup.car.import`, the first failure in file order):
/// `INV_OwnError` and the model's `Red_MissingHead`.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_answers_an_earlier_merge_failure_over_a_later_missing_head() {
    workers::block_on(async {
        let file = backup_of("type User { name: String, team: String }", 2).await;
        let (file, ghost) = with_a_missing_second_genesis(&file);
        let target = database(RegolithStore::in_memory().unwrap()).await;
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(RefuseAll) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let refused = upload.finish().await.unwrap_err().to_string();
        assert!(
            refused.contains("every document is refused"),
            "the import answered the later missing head instead of the earlier refusal: {refused}"
        );
        assert!(
            !refused.contains(&ghost.to_string()),
            "the import answered the later missing head: {refused}"
        );
    })
    .unwrap();
}

/// An import whose first document's head the file never holds and whose
/// second document's merge is refused answers the earlier document's missing
/// head (`defra.backup.car.import`, the first failure in file order):
/// `INV_OwnError` over an awaited head.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_answers_an_earlier_awaited_missing_head_over_a_later_refusal() {
    workers::block_on(async {
        let file = backup_of("type User { name: String, team: String }", 2).await;
        let (file, ghost) = with_a_missing_first_head(&file);
        let target = database(RegolithStore::in_memory().unwrap()).await;
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(RefuseAll) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let refused = upload.finish().await.unwrap_err().to_string();
        assert!(
            refused.contains(&ghost.to_string()),
            "the import answered the later refusal instead of the earlier awaited missing head: {refused}"
        );
        assert!(
            !refused.contains("every document is refused"),
            "the import answered the later refusal: {refused}"
        );
    })
    .unwrap();
}

/// An import that fails every document marks none of them created: the
/// created mark is what relationship restore reads as its evidence that this
/// import made the document, so a mark from a document whose head never
/// merged would let a relationship land on a document the import did not
/// create (`defra.backup.car.import`, `INV_RefusedNeverMerged`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_that_refuses_a_document_does_not_mark_it_created() {
    workers::block_on(async {
        let file = backup("type User { name: String, team: String }").await;
        let target = database(RegolithStore::in_memory().unwrap()).await;
        target.set_merge_governance(
            MergeGovernance::new(["User"]).with_validator(Arc::new(RefuseAll) as Arc<_>),
        );
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap_err();

        // A document's created mark is `/backup/created/<header>/doc/<docID>`;
        // the genesis marks under the same header say the import took the
        // document's genesis block, which it does before judging it, so only
        // `/doc/` keys count. It refused every document, so any is a mark
        // left by a head that never merged.
        let txn = target.new_txn(true).await.unwrap();
        let mut iter = txn
            .systemstore()
            .unwrap()
            .iterator(storage::corekv::IterOptions::new().with_prefix(b"/backup/created/".to_vec()))
            .await
            .unwrap();
        let mut marked = Vec::new();
        while let Some(kv) = iter.next().await.unwrap() {
            if kv.key.windows(5).any(|window| window == b"/doc/") {
                marked.push(String::from_utf8_lossy(&kv.key).into_owned());
            }
        }
        assert!(
            marked.is_empty(),
            "the refused import marked {} documents created: {:?}",
            marked.len(),
            &marked[..marked.len().min(2)]
        );
    })
    .unwrap();
}

/// A `backup-import` grant taken while an import runs: the import stops
/// with the error a refused import gives (`defra.backup.car.import`).
///
/// What it proves: `finish` answers the error a refused import gives, rather
/// than completing. It does not query what committed, and the pushes return
/// without waiting for the import to read what they carry, so it says
/// nothing about which documents merged. It cannot say *which* check stopped
/// it either:
/// the import's own write transactions (its block flush, its merged marks)
/// and its merge transactions each refuse with this same error, and with all
/// of those checks deleted the trailer's record still refuses at the end, so
/// no one of them can be singled out from here.
///
/// The merge paths' own checks are proven at the seam:
/// `merge_handler::batch`'s `import_permission_tests` refuses both
/// `try_restore_batch` (a batch's shared transaction) and `handle_block` (the
/// lone merge a failed batch falls back to), and each fails when its own
/// check is deleted in `merge_handler/{batch,dispatch}.rs`.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_revoked_mid_file_stops_with_its_refusal() {
    use db::nac::{NacConfig, NacManager};
    use identity::Did;

    workers::block_on(async {
        let sdl = "type User { name: String, team: String }";
        let file = backup_of(sdl, REVOKED_DOCUMENTS).await;
        let store = RegolithStore::in_memory().unwrap();
        let nac = Arc::new(NacManager::new_bound(
            Arc::new(acp::PersistentZanzibarStore::from_store(Arc::new(
                store.clone(),
            ))),
            NacConfig::new().with_enabled(),
        ));
        let owner = Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        let writer = Did::new("did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH").unwrap();
        nac.initialize(Some(&owner)).await.unwrap();
        nac.add_permission_grant(&owner, &writer, acp::nac::NodePermission::BackupImport)
            .await
            .unwrap();
        let database = Arc::new(DB::from_arc(Arc::new(store)).unwrap());
        database
            .add_collection(&RequestContext::ambient(), sdl)
            .await
            .unwrap();
        database.set_nac_manager(nac.clone());

        let caller = RequestContext::default().with_identity(Some(writer.to_string()));
        let mut upload = db::backup::import_backup_as(&caller, &database)
            .await
            .unwrap();
        // Three quarters of the file, so it goes up in two pieces.
        let cut = inside_file(&file, 75);
        assert!(cut > 0 && cut < file.len(), "the cut is inside the file");
        upload.push(file[..cut].to_vec()).await.unwrap();
        // Both pushes return without waiting for the import to read them, so
        // the grant below may go at any point in it.
        upload.push(file[cut..].to_vec()).await.unwrap();
        nac.remove_permission_grant(&owner, &writer, acp::nac::NodePermission::BackupImport)
            .await
            .unwrap();
        let refused = upload.finish().await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("not authorized to perform operation. Permission: backup-import"),
            "the import did not stop with the refusal it gives: {refused}"
        );
    })
    .unwrap();
}

/// A byte offset inside `file` at `percent` of its length, so the file goes
/// up in two pieces.
fn inside_file(file: &[u8], percent: usize) -> usize {
    file.len() * percent / 100
}
