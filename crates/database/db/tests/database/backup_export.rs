//! A block backup read back with the CAR reader: its layout, record by
//! record, every block after the blocks it names, its frames, and the
//! documents of the moment the export began; and the refusals that come
//! before any byte of it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use car::record::{IndexKind, LensState, PolicyState, RelationshipState, VersionState};
use car::{
    ArchiveReader, BackupKind, DocRecord, Event, FrameReader, HeaderRecord, ReaderOptions, Record,
    SeekTableEntry, StateRecord,
};
use cid::Cid;
use db::backup::{ExportGate, ExportOptions, ExportStep, Inspection, Inspector};
use db::index::build_gate::GateWait;
use db::merge::merge_handler::DbMergeHandler;
use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::block::{Block, CollectionDeltaPayload, CrdtDelta, DAGLink, Encryption};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use defra_core::RequestContext;
use futures::future::{select, Either};
use ipld_core::ipld::Ipld;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::Event as Signal;
use serde_json::Value;
use storage::RegolithStore;

/// A database in development mode, the only one that exports without node
/// access control, with the collections `sdl` adds and a runner writing to
/// any of them.
async fn node(sdl: &str) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (_, database, runner) = node_in(sdl, db::DbOptions::new().with_development(true)).await;
    (database, runner)
}

/// [`node`] opened with `options`, with the store it runs on.
pub(super) async fn node_in(
    sdl: &str,
    options: db::DbOptions,
) -> (Arc<RegolithStore>, Arc<DB>, Arc<dyn QueryExecutor>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        DB::open_from_arc_with_options(store.clone(), options)
            .await
            .unwrap(),
    );
    database
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let runner: Arc<dyn QueryExecutor> = Arc::new(
        QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(database.clone()),
            DbCollectionProvider::new_arc(database.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            database.clone(),
        ))),
    );
    (store, database, runner)
}

pub(super) async fn users() -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    node("type User { name: String }").await
}

/// Runs `request`, which must not fail, and answers its data.
pub(super) async fn run(runner: &Arc<dyn QueryExecutor>, request: String) -> Value {
    let response = runner.execute(QueryRequest::new(request)).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap_or_default()
}

/// Adds a user and answers its DocID.
pub(super) async fn add_user(runner: &Arc<dyn QueryExecutor>, name: &str) -> String {
    let data = run(
        runner,
        format!(r#"mutation {{ add_User(input: {{name: "{name}"}}) {{ _docID }} }}"#),
    )
    .await;
    doc_id(&data["add_User"])
}

fn doc_id(added: &Value) -> String {
    let added = added
        .as_array()
        .and_then(|rows| rows.first())
        .unwrap_or(added);
    added["_docID"].as_str().unwrap().to_owned()
}

/// The head CIDs of the document `doc_id` of `collection`.
async fn heads(runner: &Arc<dyn QueryExecutor>, collection: &str, doc_id: &str) -> Vec<Cid> {
    let data = run(
        runner,
        format!(r#"{{ {collection}(docID: "{doc_id}") {{ _version {{ cid }} }} }}"#),
    )
    .await;
    data[collection][0]["_version"]
        .as_array()
        .unwrap()
        .iter()
        .map(|version| Cid::try_from(version["cid"].as_str().unwrap()).unwrap())
        .collect()
}

/// Removes the block `cid` from the node, as pruning or a lost key would.
async fn remove_block(database: &DB, cid: &Cid) {
    let txn = database.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .delete(&cid.to_bytes())
        .await
        .unwrap();
    txn.encstore()
        .unwrap()
        .delete(&cid.to_bytes())
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// A block's bytes from the node.
async fn block(database: &DB, cid: &Cid) -> Block {
    let txn = database.new_txn(true).await.unwrap();
    let bytes = txn
        .blockstore()
        .unwrap()
        .get(&cid.to_bytes())
        .await
        .unwrap()
        .unwrap();
    let _ = txn.discard();
    Block::from_dag_cbor(&bytes).unwrap()
}

pub(super) async fn export(database: &Arc<DB>, include_keys: bool) -> db::Result<Vec<u8>> {
    let options = ExportOptions {
        collections: Vec::new(),
        include_keys,
        ..Default::default()
    };
    let mut stream = db::backup::export_backup(database, options).await?;
    let mut file = Vec::new();
    while let Some(chunk) = stream.next().await? {
        file.extend_from_slice(&chunk);
    }
    Ok(file)
}

/// The refusal of an export, which comes before the caller holds a stream:
/// before the file's first byte.
async fn refused(database: &Arc<DB>, include_keys: bool) -> db::Error {
    let options = ExportOptions {
        collections: Vec::new(),
        include_keys,
        ..Default::default()
    };
    match db::backup::export_backup(database, options).await {
        Ok(_) => panic!("the export is refused before its first byte"),
        Err(error) => error,
    }
}

/// Every CID a DAG-CBOR block names.
fn links(bytes: &[u8]) -> Vec<Cid> {
    let node: Ipld = serde_ipld_dagcbor::from_slice(bytes).unwrap();
    let mut links = Vec::new();
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match node {
            Ipld::Link(link) => links.push(link),
            Ipld::List(items) => pending.extend(items),
            Ipld::Map(entries) => pending.extend(entries.into_values()),
            _ => {}
        }
    }
    links
}

/// What a backup holds, read back with the CAR reader.
struct Read {
    header: HeaderRecord,
    /// Whether the CAR header named a root: the reader refuses a header
    /// record whose CID is not that root.
    root_is_header: bool,
    /// The file section by section: `header`, `blocks`, each state record's
    /// kind, `doc <collection>` and `coll <collection>` with the blocks after
    /// them, `trailer`; a run of the same section once.
    layout: Vec<String>,
    versions: Vec<VersionState>,
    policies: Vec<PolicyState>,
    relationships: Vec<RelationshipState>,
    lenses: Vec<LensState>,
    docs: Vec<DocRecord>,
    /// The `@branchable` collection blocks, in file order.
    collection_blocks: Vec<Cid>,
    /// The blocks the file holds more than once.
    twice: Vec<Cid>,
    frames: Vec<SeekTableEntry>,
}

/// Reads a backup a frame's room at a time, checking that each block comes
/// after every block it names and that the file ends with its trailer and
/// seek table.
fn read(file: &[u8]) -> Read {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut seen = RapidHashSet::default();
    let mut names: RapidHashMap<Cid, String> = RapidHashMap::default();
    let mut header = None;
    let mut root_is_header = false;
    let mut layout: Vec<String> = Vec::new();
    let mut in_document = false;
    let (mut versions, mut policies, mut relationships, mut lenses, mut docs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut collection_blocks = Vec::new();
    let mut twice = Vec::new();
    let mut ended = false;
    let mut rest = file;
    loop {
        let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
        if now.is_empty() {
            reader.end();
        } else {
            reader.feed(now).unwrap();
        }
        while let Some(event) = reader.next_event().unwrap() {
            match event {
                Event::Header(record) => {
                    root_is_header = reader.root().is_some();
                    header = Some(std::sync::Arc::unwrap_or_clone(record));
                    section(&mut layout, "header".into());
                }
                Event::Block { cid, bytes } => {
                    if cid.codec() == 0x71 {
                        for link in links(&bytes) {
                            assert!(seen.contains(&link), "{cid} comes before {link}");
                        }
                        if let Ok(block) = Block::from_dag_cbor(&bytes) {
                            match &block.delta {
                                CrdtDelta::CollectionDefinition(definition) => {
                                    if let Some(name) = &definition.name {
                                        names.insert(cid, name.clone());
                                    }
                                }
                                CrdtDelta::Collection(_) => collection_blocks.push(cid),
                                _ => {}
                            }
                        }
                    }
                    if !seen.insert(cid) {
                        twice.push(cid);
                    }
                    if !in_document {
                        section(&mut layout, "blocks".into());
                    }
                }
                Event::Record(Record::Doc(doc)) => {
                    section(
                        &mut layout,
                        format!("doc {}", named(&names, &doc.collection_id)),
                    );
                    in_document = true;
                    docs.push(doc);
                }
                Event::Record(Record::Coll(coll)) => {
                    section(
                        &mut layout,
                        format!("coll {}", named(&names, &coll.collection_id)),
                    );
                    in_document = true;
                }
                Event::Record(Record::State(state)) => {
                    in_document = false;
                    let kind = match state {
                        StateRecord::Version(version) => {
                            versions.push(version);
                            "version"
                        }
                        StateRecord::Policy(policy) => {
                            policies.push(policy);
                            "policy"
                        }
                        StateRecord::Relationship(relationship) => {
                            relationships.push(relationship);
                            "relationship"
                        }
                        StateRecord::Lens(lens) => {
                            lenses.push(lens);
                            "lens"
                        }
                        StateRecord::Awaited(_) => "awaited",
                    };
                    section(&mut layout, kind.into());
                }
                Event::Trailer { .. } => section(&mut layout, "trailer".into()),
                Event::End => ended = true,
                _ => {}
            }
        }
        if now.is_empty() {
            break;
        }
        rest = later;
    }
    assert!(ended, "the file ends after its trailer");
    let frames = reader
        .seek_table()
        .expect("the file ends with a seek table")
        .entries()
        .to_vec();
    Read {
        header: header.expect("the file opens with its header"),
        root_is_header,
        layout,
        versions,
        policies,
        relationships,
        lenses,
        docs,
        collection_blocks,
        twice,
        frames,
    }
}

fn section(layout: &mut Vec<String>, label: String) {
    if layout.last() != Some(&label) {
        layout.push(label);
    }
}

/// A collection's name, from its definition block, else its ID.
fn named(names: &RapidHashMap<Cid, String>, id: &Cid) -> String {
    names.get(id).cloned().unwrap_or_else(|| id.to_string())
}

/// Decompresses each frame of `file` on its own, from where the seek table
/// puts it, answering the uncompressed bytes in order.
fn frames_alone(file: &[u8], frames: &[SeekTableEntry]) -> Vec<u8> {
    let mut car = Vec::new();
    let mut at = 0usize;
    for entry in frames {
        let end = at + entry.compressed as usize;
        let mut alone = FrameReader::new(car::MAX_FRAME).unwrap();
        alone.feed(&file[at..end]).unwrap();
        alone.end();
        let (bytes, read) = alone.next_frame().unwrap().expect("a whole frame");
        assert_eq!(read, *entry);
        assert_eq!(bytes.len(), entry.uncompressed as usize);
        car.extend_from_slice(&bytes);
        at = end;
    }
    car
}

fn inspect(file: &[u8]) -> Inspection {
    let mut inspector = Inspector::new().unwrap();
    inspector.feed(file).unwrap();
    inspector.finish().unwrap()
}

#[test]
#[mantra_macros::req_test("defra.backup.car.format.car")]
#[mantra_macros::req_test("defra.backup.car.format.records")]
#[mantra_macros::req_test("defra.backup.car.format.state")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
#[mantra_macros::req_test("defra.backup.car.export.snapshot")]
fn an_export_writes_blocks_links_first_and_reads_one_moment() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        add_user(&runner, "Grace").await;

        let options = ExportOptions {
            collections: Vec::new(),
            include_keys: false,
            ..Default::default()
        };
        let mut stream = db::backup::export_backup(&database, options).await.unwrap();
        // Written once the export has begun: not in its snapshot.
        add_user(&runner, "Hedy").await;
        let mut file = Vec::new();
        while let Some(chunk) = stream.next().await.unwrap() {
            file.extend_from_slice(&chunk);
        }

        let read = read(&file);
        assert!(read.root_is_header, "the CAR root is the header record");
        assert_eq!(read.header.kind, BackupKind::Full);
        assert!(
            read.header.collections.is_empty(),
            "every collection is chosen"
        );
        assert_eq!(
            read.layout,
            ["header", "blocks", "version", "doc User", "trailer"],
            "definitions, then state, then documents"
        );
        assert_eq!(read.docs.len(), 2, "only the documents of the snapshot");
        assert_eq!(read.versions.len(), 1);
        assert!(read.versions[0].active, "User's one version is active");
        assert!(read.policies.is_empty() && read.relationships.is_empty());
        assert!(read.lenses.is_empty());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.format.frames")]
fn an_export_cuts_its_file_into_frames_each_read_alone() {
    workers::block_on(async {
        let (database, runner) = users().await;
        // About 5 MiB of documents: more than one frame of about 4 MiB. Each
        // name is its own, so each document is too.
        let name = "n".repeat(100 << 10);
        for index in 0..50 {
            add_user(&runner, &format!("{index}{name}")).await;
        }
        let file = export(&database, false).await.unwrap();

        let read = read(&file);
        assert!(read.frames.len() > 1, "{} frames", read.frames.len());
        let car = frames_alone(&file, &read.frames);
        assert_eq!(
            car.len() as u64,
            read.frames
                .iter()
                .map(|entry| u64::from(entry.uncompressed))
                .sum::<u64>()
        );
        assert_eq!(read.docs.len(), 50);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.collections")]
fn an_export_of_an_unknown_collection_is_refused_before_any_byte() {
    workers::block_on(async {
        let (database, _runner) = users().await;
        let options = ExportOptions {
            collections: vec!["Invalid".into()],
            include_keys: false,
            ..Default::default()
        };
        let Err(error) = db::backup::export_backup(&database, options).await else {
            panic!("an unknown collection is refused");
        };
        assert_eq!(
            error.to_string(),
            "failed to get collection: collection not found. Name: Invalid"
        );
    })
    .unwrap();
}

/// A pruner removes a document's older blocks and keeps its heads, so the
/// export meets a block a kept block names and the node does not hold.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.pruned")]
fn an_export_names_every_pruned_document_in_docid_order() {
    workers::block_on(async {
        let (database, runner) = users().await;
        let mut pruned = Vec::new();
        for name in ["Ada", "Grace", "Hedy"] {
            pruned.push(add_user(&runner, name).await);
        }
        let whole = pruned.pop().unwrap();
        for doc_id in &pruned {
            run(
                &runner,
                format!(
                    r#"mutation {{ update_User(docID: "{doc_id}", input: {{name: "x"}}) {{ _docID }} }}"#
                ),
            )
            .await;
            let head = heads(&runner, "User", doc_id).await[0];
            for parent in block(&database, &head).await.heads.unwrap_or_default() {
                remove_block(&database, &parent).await;
            }
        }
        pruned.sort();

        let error = refused(&database, false).await;
        assert_eq!(
            error.to_string(),
            format!(
                "cannot back up documents whose history was pruned: {}",
                pruned.join(", ")
            )
        );
        assert!(!error.to_string().contains(&whole));
    })
    .unwrap();
}

/// The downsample GC, run for real: a source document's samples older than
/// the retention before its rollup's last window are pruned, and the export
/// names the document. The samples are years old, so every window is closed
/// when the view is added and nothing waits on the clock.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.pruned")]
fn an_export_refuses_a_document_the_downsample_gc_pruned() {
    const ROLLUP: &str = r#"
        type MetricRollup @downsample(interval: "1000ms", timeField: "ts", retention: "1400ms") {
          label: String
          source_doc_id: String
          source_height: Int
          window_start: DateTime
          window_end: DateTime
          count: Int
          sum: Int
          avg: Float
          min: Int
          max: Int
        }
    "#;
    workers::block_on(async {
        let (database, runner) =
            node("type Metric { label: String ts: DateTime value: Int }").await;
        let added = run(
            &runner,
            r#"mutation { add_Metric(input: {label: "cpu", ts: "2020-01-01T00:00:00Z", value: 10}) { _docID } }"#
                .into(),
        )
        .await;
        let source = doc_id(&added["add_Metric"]);
        for (ts, value) in [
            ("2020-01-01T00:00:00.500Z", 20),
            ("2020-01-01T00:00:01Z", 30),
            ("2020-01-01T00:00:01.500Z", 40),
        ] {
            run(
                &runner,
                format!(
                    r#"mutation {{ update_Metric(docID: "{source}", input: {{ts: "{ts}", value: {value}}}) {{ _docID }} }}"#
                ),
            )
            .await;
        }
        export(&database, false).await.unwrap();

        DbTransactionRegistry::new(database.clone())
            .add_view(
                &RequestContext::ambient(),
                "Metric { label ts value }",
                ROLLUP,
                None,
                query::QueryLimits::default(),
            )
            .await
            .unwrap();
        database.gc_downsample_histories(None).await.unwrap();

        let error = refused(&database, false).await;
        assert_eq!(
            error.to_string(),
            format!("cannot back up documents whose history was pruned: {source}")
        );
    })
    .unwrap();
}

/// A `@branchable` collection's version records say so, as a file written
/// before its definition block carried the flag needs. A plain collection's
/// records leave the key out.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn an_export_marks_a_branchable_collections_versions_branchable() {
    workers::block_on(async {
        let log_sdl = "type Log @branchable { n: Int }";
        let (database, _) = node(&format!("{log_sdl} type Note {{ body: String }}")).await;
        let log = crate::common::schema::parsed(log_sdl).collection_id;
        let read = read(&export(&database, false).await.unwrap());
        assert_eq!(read.versions.len(), 2, "{:?}", read.versions);
        for version in &read.versions {
            assert_eq!(
                version.branchable,
                version.collection_id.to_string() == log,
                "{version:?}"
            );
        }
    })
    .unwrap();
}

/// A `@branchable` collection's history longer than one segment of its
/// first walk: every collection block once, each after the blocks it names.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn an_export_writes_a_long_branchable_history_links_first() {
    workers::block_on(async {
        let (database, runner) = node("type Log @branchable { n: Int }").await;
        for n in 0..700 {
            run(
                &runner,
                format!(r#"mutation {{ add_Log(input: {{n: {n}}}) {{ _docID }} }}"#),
            )
            .await;
        }
        let read = read(&export(&database, false).await.unwrap());
        assert_eq!(read.docs.len(), 700);
        assert_eq!(read.twice, Vec::<Cid>::new(), "each block once");
        assert!(read.collection_blocks.len() >= 700, "a block per commit");
    })
    .unwrap();
}

/// A journal updated `updates` times, signed when `context` signs.
async fn journal(database: &Arc<DB>, context: &RequestContext, updates: usize) {
    use query::mutator::DocMutator;

    let version = database
        .get_collection("Journal")
        .unwrap()
        .unwrap()
        .schema_arc();
    let mutator = db::write::autocommit::AutoCommitMutator::new(database.clone());
    let entry = |doc: &mut document::Document, day: usize| {
        doc.set("entry", document::NormalValue::String(format!("day {day}")))
            .unwrap();
    };
    let mut doc = document::Document::new(version.clone());
    entry(&mut doc, 0);
    let id = mutator
        .create_as(context, "Journal", doc)
        .await
        .unwrap()
        .doc_id;
    let modified: RapidHashSet<String> = ["entry".to_owned()].into_iter().collect();
    for day in 1..=updates {
        let mut doc = document::Document::with_id(id.clone(), version.clone());
        entry(&mut doc, day);
        mutator
            .update_as(context, "Journal", doc, modified.clone())
            .await
            .unwrap();
    }
}

/// A document updated more often than an export writes from memory: its
/// history is written in segments, every block once, each after the blocks
/// it names, signed or not.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.long_history")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn an_export_writes_a_long_document_history_in_segments_links_first() {
    workers::block_on(async {
        use crypto::{Key as _, PrivateKey as _};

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
        for (context, signed) in [(RequestContext::ambient(), false), (signing, true)] {
            let (database, _) = node("type Journal { entry: String }").await;
            journal(&database, &context, 600).await;
            let file = export(&database, false).await.unwrap();
            let read = read(&file);
            assert_eq!(read.twice, Vec::<Cid>::new(), "each block once");
            assert_eq!(read.docs.len(), 1);
            let blocks = inspect(&file).collections[0].blocks;
            // A composite and a field block per commit, and when signed a
            // signature for every composite at least.
            let least = if signed { 1202 + 601 } else { 1202 };
            assert!(
                blocks >= least && (signed || blocks == least),
                "{blocks} blocks"
            );
        }
    })
    .unwrap();
}

/// A document purged from a `@branchable` collection keeps its history
/// there: a block of it the node no longer holds is refused before the
/// file's first byte, as a document's is.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.order")]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_export_refuses_a_purged_history_missing_a_block_before_any_byte() {
    workers::block_on(async {
        let (database, runner) = node("type User @branchable { name: String }").await;
        add_user(&runner, "Ada").await;
        let purged = add_user(&runner, "Grace").await;
        let head = heads(&runner, "User", &purged).await[0];
        let field = block(&database, &head).await.links.unwrap_or_default()[0].link;
        let purged = document::DocID::from_string(&purged).unwrap();
        database
            .purge_by_doc_ids("User", &[purged], None)
            .await
            .unwrap();
        let read = read(&export(&database, false).await.unwrap());
        assert!(read.collection_blocks.len() >= 2);
        assert_eq!(read.twice, Vec::<Cid>::new(), "each block once");

        remove_block(&database, &field).await;
        assert_eq!(
            refused(&database, false).await.to_string(),
            format!("the node does not hold block {field}, which the backup needs")
        );
    })
    .unwrap();
}

/// A full-text index declared on a collection's field is exported under the
/// name the node's own index listing gives it.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn an_export_names_a_fulltext_index_canonically() {
    workers::block_on(async {
        let (database, _) = node("type Notes { body: String @fulltext }").await;
        let read = read(&export(&database, false).await.unwrap());
        let fulltext: Vec<_> = read
            .versions
            .iter()
            .flat_map(|version| &version.indexes)
            .filter(|index| index.kind == IndexKind::Fulltext)
            .collect();
        assert_eq!(fulltext.len(), 1, "{:?}", read.versions);
        assert_eq!(fulltext[0].name, "__fulltext__:body");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.missing_keys")]
fn an_export_of_a_document_missing_its_keys_is_refused() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        let data = run(
            &runner,
            r#"mutation { add_User(input: {name: "Grace"}, encrypt: true) { _docID } }"#.into(),
        )
        .await;
        let encrypted = doc_id(&data["add_User"]);
        let mut keys = Vec::new();
        for head in heads(&runner, "User", &encrypted).await {
            let composite = block(&database, &head).await;
            keys.extend(composite.encryption);
            for link in composite.links.unwrap_or_default() {
                keys.extend(block(&database, &link.link).await.encryption);
            }
        }
        assert!(!keys.is_empty(), "an encrypted document names its keys");
        for key in &keys {
            remove_block(&database, key).await;
        }

        for include_keys in [false, true] {
            let error = refused(&database, include_keys).await;
            assert_eq!(
                error.to_string(),
                format!("cannot back up documents whose encryption keys are missing: {encrypted}")
            );
        }
    })
    .unwrap();
}

const LEDGER: &str = "type Ledger @branchable { body: String }";

/// Adds a ledger entry and answers its head.
async fn add_entry(runner: &Arc<dyn QueryExecutor>, body: &str) -> Cid {
    let data = run(
        runner,
        format!(r#"mutation {{ add_Ledger(input: {{body: "{body}"}}) {{ _docID }} }}"#),
    )
    .await;
    heads(runner, "Ledger", &doc_id(&data["add_Ledger"])).await[0]
}

/// The ledger's one live collection head.
async fn ledger_head(database: &DB) -> Cid {
    let collection = database.get_collection("Ledger").unwrap().unwrap();
    let txn = database.new_txn(true).await.unwrap();
    let heads = db::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        collection.resolved_root_id(),
    )
    .await
    .unwrap()
    .live;
    let _ = txn.discard();
    assert_eq!(heads.len(), 1, "{heads:?}");
    heads[0]
}

/// A peer's ledger block of `priority` over `head`, recording the document
/// commit `entry` and naming the encryption block `key`.
fn peer_ledger_block(priority: u64, head: Cid, entry: Cid, key: Option<Cid>) -> (Cid, Vec<u8>) {
    let mut block = Block::new(
        CrdtDelta::Collection(CollectionDeltaPayload {
            collection_version_id: crate::common::schema::parsed(LEDGER).version_id,
            priority,
        }),
        vec![head],
        vec![DAGLink::new(String::new(), entry)],
    );
    block.encryption = key;
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

/// Stores `blocks` and merges the last, a ledger block, as a peer's: it
/// becomes the ledger's head. Its document commit is held already, so the
/// merge records the head and skips that commit as applied.
async fn merge_from_peer(
    store: &Arc<RegolithStore>,
    database: &Arc<DB>,
    blocks: &[(Cid, Vec<u8>)],
) {
    let blockstore = Arc::new(DefraBlockstore::new(store.clone(), false));
    for (cid, bytes) in blocks {
        blockstore.put(cid, bytes).await.unwrap();
    }
    let handler = DbMergeHandler::new(database.clone(), blockstore);
    let (cid, bytes) = blocks.last().unwrap();
    let collection_id = crate::common::schema::parsed(LEDGER).collection_id;
    let outcome = handler
        .handle_block(
            cid,
            bytes,
            BlockMetadata::normal("", &collection_id, "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    assert!(
        matches!(&outcome, MergeOutcome::Skipped { reason, terminal: true }
            if MergeOutcome::skip_reason_is_applied(reason)),
        "{outcome:?}"
    );
    assert_eq!(ledger_head(database).await, *cid);
}

/// A peer's collection block may name an encryption block no other block
/// names: the backup holds it before the collection block, and, being a
/// plaintext key, only when asked to include keys.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.order")]
#[mantra_macros::req_test("defra.backup.car.export.keys")]
fn an_export_writes_a_collection_blocks_encryption_block_before_it() {
    workers::block_on(async {
        let (store, database, runner) =
            node_in(LEDGER, db::DbOptions::new().with_development(true)).await;
        let entry = add_entry(&runner, "first").await;
        let key_bytes = Encryption::new(vec![7; 32]).to_dag_cbor().unwrap();
        let key = defra_core::block::generate_cid_from_bytes(&key_bytes).unwrap();
        let peer = peer_ledger_block(2, ledger_head(&database).await, entry, Some(key));
        merge_from_peer(&store, &database, &[(key, key_bytes), peer.clone()]).await;

        assert_eq!(
            refused(&database, false).await.to_string(),
            "the backup would hold plaintext encryption keys: export with --include-keys to allow it"
        );
        let read = read(&export(&database, true).await.unwrap());
        assert!(read.collection_blocks.contains(&peer.0));
        assert_eq!(read.twice, Vec::<Cid>::new(), "each block once");
    })
    .unwrap();
}

/// Holds an export at its `hold`th pass of the gate (the first is 0) until
/// its caller is gone, counts the passes by step, and hears when its task
/// ends.
#[derive(Default)]
struct Watch {
    hold: usize,
    documents: AtomicUsize,
    pages: AtomicUsize,
    held: Signal,
    ended: Signal,
}

impl ExportGate for Watch {
    fn enter<'gate>(&'gate self, step: ExportStep, gone: GateWait<'gate>) -> GateWait<'gate> {
        let at = self.documents.load(Ordering::SeqCst) + self.pages.load(Ordering::SeqCst);
        match step {
            ExportStep::Document => self.documents.fetch_add(1, Ordering::SeqCst),
            ExportStep::HistoryPage => self.pages.fetch_add(1, Ordering::SeqCst),
        };
        let held = at == self.hold;
        if held {
            self.held.set();
        }
        Box::pin(async move {
            if held {
                gone.await;
            }
        })
    }

    fn ended(&self) {
        self.ended.set();
    }
}

/// A history whose links break the priority order is walked whole before it
/// is written, and that walk passes the gate and stops once the caller is
/// gone, as the first walk does: dropped while held at the walk's first
/// page, the export stops there, before it reaches an old block the node no
/// longer holds, and checks no document.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_export_dropped_mid_unordered_collection_walk_stops() {
    workers::block_on(async {
        let watch = Arc::new(Watch {
            hold: 1,
            ..Default::default()
        });
        let options = db::DbOptions::new()
            .with_development(true)
            .with_backup_export_gate(watch.clone());
        let (store, database, runner) = node_in(LEDGER, options).await;
        add_entry(&runner, "first").await;
        let oldest = ledger_head(&database).await;
        add_entry(&runner, "second").await;
        let entry = add_entry(&runner, "third").await;
        let head = ledger_head(&database).await;
        // As high as its head: the first walk finds the order broken there.
        let priority = block(&database, &head).await.delta.priority();
        let peer = peer_ledger_block(priority, head, entry, None);
        merge_from_peer(&store, &database, &[peer]).await;
        remove_block(&database, &oldest).await;

        let export = db::backup::export_backup(&database, ExportOptions::default());
        match select(Box::pin(export), Box::pin(watch.held.wait())).await {
            Either::Left((answer, _)) => {
                panic!("the export answered while its walk was held: {answer:?}")
            }
            Either::Right(((), export)) => drop(export),
        }
        watch.ended.wait().await;
        assert_eq!(
            (
                watch.documents.load(Ordering::SeqCst),
                watch.pages.load(Ordering::SeqCst)
            ),
            (0, 2),
            "the first walk's page, then the links-first walk's"
        );
    })
    .unwrap();
}

/// The purged history a branchable collection links is walked before the
/// file starts; that walk passes the gate and stops once the caller is gone,
/// as the first walk does: dropped while held at the purged walk's first
/// page, the export stops there, before it reaches a block the node no
/// longer holds, and checks no document.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_export_dropped_mid_purged_history_walk_stops() {
    workers::block_on(async {
        let watch = Arc::new(Watch {
            hold: 1,
            ..Default::default()
        });
        let options = db::DbOptions::new()
            .with_development(true)
            .with_backup_export_gate(watch.clone());
        let (_, database, runner) =
            node_in("type User @branchable { name: String }", options).await;
        add_user(&runner, "Ada").await;
        let purged = add_user(&runner, "Grace").await;
        let head = heads(&runner, "User", &purged).await[0];
        let field = block(&database, &head).await.links.unwrap_or_default()[0].link;
        let purged = document::DocID::from_string(&purged).unwrap();
        database
            .purge_by_doc_ids("User", &[purged], None)
            .await
            .unwrap();
        remove_block(&database, &field).await;

        let export = db::backup::export_backup(&database, ExportOptions::default());
        match select(Box::pin(export), Box::pin(watch.held.wait())).await {
            Either::Left((answer, _)) => {
                panic!("the export answered while its purged walk was held: {answer:?}")
            }
            Either::Right(((), export)) => drop(export),
        }
        watch.ended.wait().await;
        assert_eq!(
            (
                watch.documents.load(Ordering::SeqCst),
                watch.pages.load(Ordering::SeqCst)
            ),
            (0, 2),
            "the first walk's page, then the purged history walk's"
        );
    })
    .unwrap();
}

const CHUNKED: &str = r#"type Article { body: String @chunk(maxChars: 64) }"#;

/// A chunk document's delete comes after every document, with no record of
/// its own before it: inspect counts it toward its chunk collection, not the
/// document written last.
#[test]
#[mantra_macros::req_test("defra.backup.car.inspect")]
fn inspect_counts_a_chunk_delete_toward_its_chunk_collection() {
    workers::block_on(async {
        let (database, runner) = node(CHUNKED).await;
        let body = (0..4)
            .map(|i| format!("Paragraph {i} is long enough to be a chunk of its own."))
            .collect::<Vec<_>>()
            .join("\\n\\n");
        let data = run(
            &runner,
            format!(r#"mutation {{ add_Article(input: {{body: "{body}"}}) {{ _docID }} }}"#),
        )
        .await;
        let article = doc_id(&data["add_Article"]);
        let before = inspect(&export(&database, false).await.unwrap());

        run(
            &runner,
            format!(r#"mutation {{ delete_Article(docID: "{article}") {{ _docID }} }}"#),
        )
        .await;
        let after = inspect(&export(&database, false).await.unwrap());

        let blocks = |inspection: &Inspection, chunks: bool| -> (u64, u64) {
            inspection
                .collections
                .iter()
                .filter(|c| c.name.as_deref().is_some_and(|n| n != "Article") == chunks)
                .map(|c| (c.documents, c.blocks))
                .fold((0, 0), |(d, b), (cd, cb)| (d + cd, b + cb))
        };
        let (chunk_docs, chunk_before) = blocks(&before, true);
        let (_, chunk_after) = blocks(&after, true);
        let (_, article_before) = blocks(&before, false);
        let (_, article_after) = blocks(&after, false);
        assert!(chunk_docs > 1, "the body is cut into chunks");
        assert_eq!(
            article_after - article_before,
            1,
            "the article's delete counts toward Article"
        );
        assert_eq!(
            chunk_after - chunk_before,
            chunk_docs,
            "each chunk's delete counts toward its chunk collection"
        );
    })
    .unwrap();
}
