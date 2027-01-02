//! Incremental block backups (`defra.backup.car.incremental`): what one holds
//! against its parent, block by block.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use car::{ArchiveReader, Event, ReaderOptions, Record};
use cid::Cid;
use db::backup::ExportOptions;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{
    Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, DocumentStatus,
    Encryption, Signature, SignatureHeader, SignatureType,
};
use defra_core::merge::{BlockMetadata, MergeHandler};
use query::QueryExecutor;
use rapidhash::RapidHashSet;
use storage::RegolithStore;

use super::backup_export::{export, node_in, run};

/// Every body block of `file`, in order: the blocks after the first document or
/// collection entry, a file's prelude left out, since every file carries its
/// own (`defra.backup.car.incremental.contents`).
fn body_blocks(file: &[u8]) -> Vec<Cid> {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut blocks = Vec::new();
    let mut body = false;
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
                Event::Block { cid, .. } if body => blocks.push(cid),
                Event::Record(Record::Doc(_) | Record::Coll(_)) => body = true,
                _ => {}
            }
        }
        if now.is_empty() {
            return blocks;
        }
        rest = later;
    }
}

/// Writes `file` under a name of its own and answers the chain an incremental
/// is taken against: a full backup's header, and its entries.
async fn parent(file: &[u8], name: &str) -> (tempfile::TempDir, db::backup::ChainInput) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(name);
    std::fs::write(&path, file).unwrap();
    let inputs = vec![path.clone()];
    let chain = db::backup::read_chain(&inputs, None, None).await.unwrap();
    (directory, chain)
}

/// The export of `database` against `parent`.
async fn incremental(database: &Arc<db::DB>, parent: db::backup::ChainInput) -> Vec<u8> {
    let options = ExportOptions {
        parent: Some(parent),
        ..Default::default()
    };
    export_with(database, options).await
}

/// `database` exported with `options`, its bytes.
async fn export_with(database: &Arc<db::DB>, options: ExportOptions) -> Vec<u8> {
    let mut stream = db::backup::export_backup(database, options).await.unwrap();
    let mut file = Vec::new();
    while let Some(chunk) = stream.next().await.unwrap() {
        file.extend_from_slice(&chunk);
    }
    file
}

/// Updates a user's name.
async fn rename(runner: &Arc<dyn QueryExecutor>, doc_id: &str, name: &str) {
    let data = run(
        runner,
        format!(r#"mutation {{ update_User(docID: "{doc_id}", input: {{name: "{name}"}}) {{ _docID }} }}"#),
    )
    .await;
    assert!(data["update_User"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty()));
}

#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_holds_exactly_the_blocks_its_parent_lacks() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String age: Int }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let ada = super::backup_export::add_user(&runner, "Ada").await;
        super::backup_export::add_user(&runner, "Grace").await;

        let before = export(&database, false).await.unwrap();
        rename(&runner, &ada, "Ada Lovelace").await;
        let (_directory, parent) = parent(&before, "full.car").await;
        let file = incremental(&database, parent).await;
        let now = export(&database, false).await.unwrap();

        let parent_blocks: RapidHashSet<Cid> = body_blocks(&before).into_iter().collect();
        let incremental_blocks: RapidHashSet<Cid> = body_blocks(&file).into_iter().collect();
        let now_blocks: RapidHashSet<Cid> = body_blocks(&now).into_iter().collect();

        // Every block the parent lacks, and none it holds.
        let new: RapidHashSet<Cid> = now_blocks.difference(&parent_blocks).copied().collect();
        assert_eq!(
            incremental_blocks, new,
            "exactly the blocks since the parent"
        );
        assert!(
            incremental_blocks.is_disjoint(&parent_blocks),
            "no block the parent holds is written again"
        );
        assert!(!new.is_empty(), "the update wrote blocks");
    })
    .unwrap();
}

/// An incremental's size follows the change, not the store: updating 1% of
/// 10k documents leaves a file under 5% of a full backup's bytes, since an
/// unchanged document carries no entry and none of its blocks
/// (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_after_a_small_change_is_a_small_fraction_of_a_full_backup() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String age: Int }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let mut ids = Vec::with_capacity(10_000);
        for index in 0..10_000 {
            let data = run(
                &runner,
                format!(
                    r#"mutation {{ add_User(input: {{name: "user{index}", age: {index}}}) {{ _docID }} }}"#
                ),
            )
            .await;
            ids.push(data["add_User"][0]["_docID"].as_str().unwrap().to_owned());
        }
        let full = export(&database, false).await.unwrap();
        let (_directory, parent) = parent(&full, "full.car").await;

        // One document in a hundred changes.
        for id in ids.iter().step_by(100) {
            rename(&runner, id, "changed").await;
        }
        let file = incremental(&database, parent).await;

        let ratio = file.len() as f64 / full.len() as f64;
        assert!(
            ratio < 0.05,
            "an incremental of a 1% change is {:.1}% of the full backup ({} of {} bytes)",
            ratio * 100.0,
            file.len(),
            full.len()
        );
    })
    .unwrap();
}

/// A collection and its `@chunk` collection: a file writes the chunk
/// documents' entries before the others' (`defra.backup.car.format.order`), so
/// a chain's merge reads the two apart (`chain.rs ChainView`).
const ARTICLES: &str = r#"type Article { title: String body: String @chunk(maxChars: 64) }"#;

/// A chunked document the chain holds is inherited: its chunk documents carry
/// no entry in the incremental and none of their blocks (`defra.backup.car
/// .incremental.contents`). A file writes the chunk documents before the
/// others, so the chain's merge reads the two parts apart; a view that read
/// them as one stream would miss the chunk entries past the first non-chunk
/// document and write the chain's chunk documents again.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_chunked_document_the_chain_holds_is_inherited() {
    workers::block_on(async {
        let (_, database, runner) =
            node_in(ARTICLES, db::DbOptions::new().with_development(true)).await;
        let long = r"Paragraph one is long enough to be a chunk of its own.\n\nParagraph two is long enough too.";
        let body = |title: &str| {
            format!(
                r#"mutation {{ add_Article(input: {{title: "{title}", body: "{long}"}}) {{ _docID }} }}"#
            )
        };
        let held = run(&runner, body("held")).await;
        let held = held["add_Article"][0]["_docID"].as_str().unwrap().to_owned();

        let full = export(&database, false).await.unwrap();
        let (_directory, parent) = parent(&full, "full.car").await;
        // A second article, chunked as well: every chunk document the chain
        // holds is the first's.
        run(&runner, body("later")).await;

        let file = incremental(&database, parent).await;
        let chain = named_chunk_documents(&full);
        let added = named_chunk_documents(&file);
        assert!(
            chain.len() > 1,
            "the first article's body is cut into chunks ({})",
            chain.len()
        );
        assert!(
            !added.is_empty(),
            "the second article's chunk documents are written"
        );
        assert!(
            added.is_disjoint(&chain),
            "the chain's chunk documents are inherited, not named again: {} of {}",
            added.intersection(&chain).count(),
            added.len()
        );
        assert!(!held.is_empty(), "the first article was added");
    })
    .unwrap();
}

/// The DocIDs a backup's document entries name for themselves: a chunk
/// document's `_docID` comes from its chunk, not its genesis, so its entry
/// names it (`defra.backup.car.format`), and no other document's does.
fn named_chunk_documents(file: &[u8]) -> RapidHashSet<String> {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut named = RapidHashSet::default();
    let mut rest = file;
    loop {
        let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
        if now.is_empty() {
            reader.end();
        } else {
            reader.feed(now).unwrap();
        }
        while let Some(event) = reader.next_event().unwrap() {
            if let Event::Record(Record::Doc(doc)) = event {
                if let Some(doc_id) = doc.doc_id {
                    named.insert(doc_id);
                }
            }
        }
        if now.is_empty() {
            return named;
        }
        rest = later;
    }
}

const LEDGER: &str = "type Ledger @branchable { body: String }";

/// A peer's ledger block of `priority` over `head`, recording the document
/// commit `entry`: a block no higher than its head, which a walk that cut at the
/// parent's highest priority would miss.
fn peer_ledger_block(priority: u64, head: Cid, entry: Cid) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Collection(CollectionDeltaPayload {
            collection_version_id: crate::common::schema::parsed(LEDGER).version_id,
            priority,
        }),
        vec![head],
        vec![DAGLink::new(String::new(), entry)],
    );
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

/// Stores `blocks` and merges the last, a ledger block, as a peer's: it becomes
/// the ledger's head.
async fn merge_from_peer(
    store: &Arc<RegolithStore>,
    database: &Arc<db::DB>,
    blocks: &[(Cid, Vec<u8>)],
) {
    let blockstore = Arc::new(DefraBlockstore::new(store.clone(), false));
    for (cid, bytes) in blocks {
        blockstore.put(cid, bytes).await.unwrap();
    }
    let handler = DbMergeHandler::new(database.clone(), blockstore);
    let (cid, bytes) = blocks.last().unwrap();
    let collection_id = crate::common::schema::parsed(LEDGER).collection_id;
    handler
        .handle_block(
            cid,
            bytes,
            BlockMetadata::normal("", &collection_id, "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
}

async fn add_entry(runner: &Arc<dyn QueryExecutor>, body: &str) -> Cid {
    let data = run(
        runner,
        format!(r#"mutation {{ add_Ledger(input: {{body: "{body}"}}) {{ _docID }} }}"#),
    )
    .await;
    let doc_id = data["add_Ledger"][0]["_docID"].as_str().unwrap();
    let data = run(
        runner,
        format!(r#"{{ Ledger(docID: "{doc_id}") {{ _version {{ cid }} }} }}"#),
    )
    .await;
    Cid::try_from(data["Ledger"][0]["_version"][0]["cid"].as_str().unwrap()).unwrap()
}

/// The ledger's head.
async fn ledger_head(database: &db::DB) -> Cid {
    let txn = database.new_txn(true).await.unwrap();
    let short_id = database
        .get_collection("Ledger")
        .unwrap()
        .unwrap()
        .resolved_root_id();
    let heads = db::block::heads::live_collection_heads(&txn.headstore().unwrap(), short_id)
        .await
        .unwrap()
        .live;
    let _ = txn.discard();
    assert_eq!(heads.len(), 1, "{heads:?}");
    heads[0]
}

/// A peer's block whose priority is no higher than the parent's head is still
/// new: a walk that cut the old side at a priority would miss it, and this one
/// carries it (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_carries_a_late_peer_block_at_its_priority() {
    workers::block_on(async {
        let (store, database, runner) =
            node_in(LEDGER, db::DbOptions::new().with_development(true)).await;
        add_entry(&runner, "first").await;
        add_entry(&runner, "second").await;
        let before = export(&database, false).await.unwrap();
        let (_directory, parent) = parent(&before, "full.car").await;

        let head = ledger_head(&database).await;
        let entry = add_entry(&runner, "third").await;
        let priority = {
            let txn = database.new_txn(true).await.unwrap();
            let bytes = txn
                .blockstore()
                .unwrap()
                .get(&head.to_bytes())
                .await
                .unwrap()
                .unwrap();
            let _ = txn.discard();
            Block::from_dag_cbor(&bytes).unwrap().delta.priority()
        };
        // As high as its head, not higher: the parent's highest priority is
        // enough to walk the parent, not to tell this peer's block from it.
        let peer = peer_ledger_block(priority, head, entry);
        merge_from_peer(&store, &database, std::slice::from_ref(&peer)).await;

        let file = incremental(&database, parent).await;
        let blocks: RapidHashSet<Cid> = body_blocks(&file).into_iter().collect();
        assert!(blocks.contains(&peer.0), "the peer's late block is carried");
    })
    .unwrap();
}

/// The collection ID `sdl`'s collection has, parsed from its definition.
fn collection_id(sdl: &str) -> Cid {
    Cid::try_from(crate::common::schema::parsed(sdl).collection_id.as_str()).unwrap()
}

/// A commit over `heads` with no field changes: a genesis when `heads` is
/// empty, a delete when `deleted`.
fn commit(version: &str, priority: u64, heads: Vec<Cid>, deleted: bool) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version.to_owned(),
            priority,
            status: if deleted {
                DocumentStatus::Deleted as u8
            } else {
                DocumentStatus::Active as u8
            },
        }),
        heads,
        Vec::new(),
    );
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

/// A document composite naming an encryption block: what a write of an
/// encrypted field leaves, the field block carrying the key's CID.
fn commit_naming_key(version: &str, priority: u64, heads: Vec<Cid>, key: Cid) -> (Cid, Vec<u8>) {
    let mut block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version.to_owned(),
            priority,
            status: DocumentStatus::Active as u8,
        }),
        heads,
        Vec::new(),
    );
    block.encryption = Some(key);
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

/// A backup written by hand: its header and each document's entry and blocks,
/// in the order given, a document's entry naming `heads`.
fn handwritten(
    kind: car::BackupKind,
    parents: Vec<Cid>,
    docs: &[(Cid, Cid, Vec<Cid>, Vec<Cid>)],
    blocks: &[(Cid, Vec<u8>)],
) -> (Vec<u8>, Cid) {
    handwritten_with(kind, parents, docs, blocks, None)
}

/// [`handwritten`], with the `@branchable` collection record `coll` when one is
/// given: a collection's documents are read by its record's heads, so a backup
/// of one without it restores nothing (`defra.backup.car.format.order`).
fn handwritten_with(
    kind: car::BackupKind,
    parents: Vec<Cid>,
    docs: &[(Cid, Cid, Vec<Cid>, Vec<Cid>)],
    blocks: &[(Cid, Vec<u8>)],
    coll: Option<(Cid, Vec<Cid>)>,
) -> (Vec<u8>, Cid) {
    let unnamed: Vec<HandDoc> = docs
        .iter()
        .map(|(genesis, collection, heads, held)| {
            (*genesis, *collection, heads.clone(), held.clone(), None)
        })
        .collect();
    handwritten_named(kind, parents, &unnamed, blocks, coll)
}

/// A document of a file written by hand: its genesis, its collection, the
/// heads its entry names, the blocks written after it, and, for a chunk
/// document, the name its entry gives since its genesis names another.
type HandDoc = (Cid, Cid, Vec<Cid>, Vec<Cid>, Option<String>);

/// [`handwritten_with`], each entry naming its document when its genesis does
/// not: a named entry is a chunk document, which the format writes apart
/// (`defra.backup.car.format`).
fn handwritten_named(
    kind: car::BackupKind,
    parents: Vec<Cid>,
    docs: &[HandDoc],
    blocks: &[(Cid, Vec<u8>)],
    coll: Option<(Cid, Vec<Cid>)>,
) -> (Vec<u8>, Cid) {
    let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).unwrap();
    let header = car::HeaderRecord::new(kind, 0, Vec::new(), "peer".into(), parents);
    let mut file = writer.header(&header).unwrap().concat();
    for (doc, collection, heads, held, named) in docs {
        let record = Record::Doc(car::DocRecord::new(
            *doc,
            *collection,
            heads.clone(),
            named.clone(),
        ));
        file.extend(writer.record(&record).unwrap().concat());
        for cid in held {
            let bytes = blocks
                .iter()
                .find(|(held, _)| held == cid)
                .unwrap()
                .1
                .clone();
            file.extend(writer.block(cid, &bytes).unwrap().concat());
        }
    }
    if let Some((collection, heads)) = coll {
        let record = Record::Coll(car::CollRecord::new(collection, heads));
        file.extend(writer.record(&record).unwrap().concat());
    }
    let finish = writer.finish().unwrap();
    file.extend(finish.chunks.concat());
    (file, finish.trailer)
}

/// The CIDs `file` writes as blocks, and the heads its document entries name.
fn written(file: &[u8]) -> (Vec<Cid>, Vec<Cid>) {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut cids = Vec::new();
    let mut heads = Vec::new();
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
                Event::Block { cid, .. } => cids.push(cid),
                Event::Record(Record::Doc(doc)) => heads.extend(doc.heads),
                _ => {}
            }
        }
        if now.is_empty() {
            return (cids, heads);
        }
        rest = later;
    }
}

/// Compacts `files` into memory and answers the bytes.
async fn compact(files: &[Vec<u8>]) -> Vec<u8> {
    let directory = tempfile::tempdir().unwrap();
    let mut paths = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let path = directory.path().join(format!("{index}.car"));
        std::fs::write(&path, file).unwrap();
        paths.push(path);
    }
    struct Memory(Vec<u8>);
    #[async_trait::async_trait]
    impl db::backup::Emit for Memory {
        async fn write(&mut self, chunk: &[u8]) -> db::Result<()> {
            self.0.extend_from_slice(chunk);
            Ok(())
        }
    }
    let mut memory = Memory(Vec::new());
    db::backup::compact(&paths, None, true, &mut memory, None)
        .await
        .unwrap();
    memory.0
}

/// A compacted chain holds what its entries name: every head an entry names is
/// a block the file holds, and every block a block links is too or is a block
/// the chain left out as superseded. A document deleted and then brought back
/// has the delete as an ancestor of its head, not as a head, and a compaction
/// that kept only a delete a head names would leave a block naming one the file
/// lacks, which an import refuses (`defra.backup.car.compact`).
#[test]
fn a_compacted_chain_keeps_a_delete_a_resurrection_sits_on() {
    use std::collections::BTreeSet;
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let (deleted, deleted_bytes) = commit(&version, 2, vec![genesis], true);
        // A commit over the delete: the document is back, the delete an
        // ancestor of the head.
        let (back, back_bytes) = commit(&version, 3, vec![deleted], false);
        let blocks = vec![
            (genesis, genesis_bytes),
            (deleted, deleted_bytes),
            (back, back_bytes),
        ];
        let (first, trailer) = handwritten(
            car::BackupKind::Full,
            Vec::new(),
            &[(genesis, collection, vec![genesis], vec![genesis])],
            &blocks,
        );
        let (second, _) = handwritten_with(
            car::BackupKind::Incremental,
            vec![trailer],
            &[(genesis, collection, vec![back], vec![deleted, back])],
            &blocks,
            Some((collection, vec![back])),
        );
        let compacted = compact(&[first, second]).await;
        let (cids, heads) = written(&compacted);
        let held: BTreeSet<Cid> = cids.iter().copied().collect();
        for head in &heads {
            assert!(
                held.contains(head),
                "the entry names head {head}, which the file does not hold"
            );
        }
        assert!(
            held.contains(&deleted),
            "the delete the head sits on is written ({cids:?})"
        );
        // The compact is a backup a reader streams: every block names one it
        // already met (`defra.backup.car.format.order`).
        let mut verifier = db::backup::Verifier::new(false);
        let mut file = verifier.file().unwrap();
        file.feed(&compacted).unwrap();
        file.finish().unwrap();
        // The delete comes before the block that names it: a file that met the
        // link first would refuse the compact as unknown, and so does a
        // verifier (`defra.backup.car.compact`, `defra.backup.car.format.order`).
        let at = |cid: &Cid| {
            cids.iter()
                .position(|held| held == cid)
                .unwrap_or_else(|| panic!("{cid} is written"))
        };
        assert!(
            at(&deleted) < at(&back),
            "the delete is written before the block that links it ({cids:?})"
        );
    })
    .unwrap();
}

/// A chunk document deleted and then brought back keeps its delete where the
/// chain wrote it, before the block that links it, not in the chunk-delete
/// section after every document: history `G -> D -> R` is written `G, D, R`
/// and the file verifies, where a compaction that deferred every chunk delete
/// would write `G, R, D` and `backup verify` would reject `R` as naming a
/// block it has not met (`defra.backup.car.format.order`,
/// `defra.backup.car.compact`).
#[test]
fn a_compacted_chain_keeps_a_chunk_delete_a_resurrection_sits_on() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        // A chunk document whose DocID its genesis does not name: `A` is not
        // the name its genesis hashes to, so the entry names it and the
        // format writes it apart (`defra.backup.car.format`).
        let chunk = "the chunk's own doc id";
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let (deleted, deleted_bytes) = commit(&version, 2, vec![genesis], true);
        let (back, back_bytes) = commit(&version, 3, vec![deleted], false);
        let blocks = vec![
            (genesis, genesis_bytes),
            (deleted, deleted_bytes),
            (back, back_bytes),
        ];
        // The head is the resurrection, which links the delete: the delete is
        // no head the chain left the document at, only an ancestor of one.
        let (file, _) = handwritten_named(
            car::BackupKind::Full,
            Vec::new(),
            &[(
                genesis,
                collection,
                vec![back],
                vec![genesis, deleted, back],
                Some(chunk.to_owned()),
            )],
            &blocks,
            None,
        );
        let compacted = compact(&[file]).await;
        let (cids, heads) = written(&compacted);
        assert!(
            heads.contains(&back),
            "the entry names the head the file wrote ({heads:?})"
        );
        // The compact is a backup a reader streams: every block names one it
        // already met (`defra.backup.car.format.order`).
        let mut verifier = db::backup::Verifier::new(false);
        let mut verifier_file = verifier.file().unwrap();
        verifier_file.feed(&compacted).unwrap();
        verifier_file.finish().unwrap();
        let at = |cid: &Cid| {
            cids.iter()
                .position(|held| held == cid)
                .unwrap_or_else(|| panic!("{cid} is written"))
        };
        assert!(
            at(&deleted) < at(&back),
            "the delete is written before the block that links it ({cids:?})"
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
        let long = "Paragraph one is long enough to be a chunk of its own.\n\nParagraph two is long enough too.";
        let escaped = long.replace('\n', "\\n");
        run(
            &runner,
            format!(
                r#"mutation {{ add_Article(input: {{title: "t", body: "{escaped}"}}) {{ _docID }} }}"#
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
        // The body is the one written, not a truncated one: a chunk the
        // import dropped or reordered reads back short
        // (`defra.backup.car.import.faithful`).
        assert_eq!(
            data["Article"][0]["body"].as_str(),
            Some(long),
            "the whole body came back ({data})"
        );
    })
    .unwrap();
}

/// A pruned history is refused, not written as a file naming a missing block:
/// a rename, then the genesis composite of the parent's chain deleted, leaves
/// a block the walk must carry missing, and the export names the document
/// (`defra.backup.car.export.pruned`). A walk that returned early on a pruned
/// block would write an incremental naming a block it does not hold.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.pruned")]
fn a_pruned_block_of_the_parents_chain_refuses_the_export() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String age: Int }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let ada = super::backup_export::add_user(&runner, "Ada").await;
        super::backup_export::add_user(&runner, "Grace").await;

        let before = export(&database, false).await.unwrap();
        // Two renames: the second's chain is the first rename's, and the
        // genesis composite under it is the block whose removal is a prune.
        rename(&runner, &ada, "Ada Lovelace").await;
        rename(&runner, &ada, "Ada Byron").await;
        let (_directory, parent) = parent(&before, "full.car").await;

        // The document's genesis composite: the head of its first commit.
        let genesis = genesis_composite(&database, &ada).await;
        let txn = database.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .delete(&genesis.to_bytes())
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let options = ExportOptions {
            parent: Some(parent),
            ..Default::default()
        };
        let refusal = match db::backup::export_backup(&database, options).await {
            Ok(_) => panic!("the export ran over a pruned history"),
            Err(error) => error,
        };
        assert!(
            refusal
                .to_string()
                .contains("cannot back up documents whose history was pruned"),
            "{refusal}"
        );
        assert!(refusal.to_string().contains(&ada), "{refusal}");
    })
    .unwrap();
}

/// The genesis composite of the document `doc_id`: the first block of its
/// history, the one with no heads, whose removal leaves the chain without the
/// block a later walk needs.
async fn genesis_composite(database: &Arc<db::DB>, doc_id: &str) -> Cid {
    let txn = database.new_txn(false).await.unwrap();
    let doc_ref = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc_id)
        .await
        .unwrap()
        .expect("the document is the node's");
    let heads = db::block::heads::document::load(&txn.headstore().unwrap(), doc_ref.doc_short_id)
        .await
        .unwrap();
    let blockstore = txn.blockstore().unwrap();
    let mut frontier = db::block::heads::document::live_cids(&heads);
    let mut genesis = *frontier.first().expect("the document has a head");
    while let Some(cid) = frontier.pop() {
        let Some(bytes) = blockstore.get(&cid.to_bytes()).await.unwrap() else {
            continue;
        };
        let block = Block::from_dag_cbor(&bytes).unwrap();
        let heads = block.heads.unwrap_or_default();
        if heads.is_empty() {
            genesis = cid;
            break;
        }
        frontier.extend(heads);
    }
    let _ = txn.discard();
    genesis
}

/// A document purged after the parent is named by an entry with no heads.
/// Restore is add-only: the headless entry deletes nothing, so the chain
/// restores the document the base holds (`defra.backup.car.incremental.contents`,
/// `defra.backup.car.incremental`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_headless_entry_leaves_the_restored_document_in_place() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let ada = super::backup_export::add_user(&runner, "Ada").await;
        super::backup_export::add_user(&runner, "Grace").await;

        let before = export(&database, false).await.unwrap();
        database
            .purge_by_doc_ids("User", &[db::DocID::from_string(&ada).unwrap()], None)
            .await
            .unwrap();
        let (_directory, parent) = parent(&before, "full.car").await;
        let file = incremental(&database, parent).await;

        // The incremental names the purged document with no heads.
        let named = doc_entries(&file);
        let purged = named
            .iter()
            .find(|(id, _)| *id == ada)
            .unwrap_or_else(|| panic!("the purged document is named ({named:?})"));
        assert!(purged.1.is_empty(), "its entry names no heads ({named:?})");

        // Add-only restore: the headless entry deletes nothing, so the chain
        // keeps both Ada (from the base) and Grace.
        let (_, target, target_runner) = node_in(
            "type User { name: String }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        for bytes in [before.as_slice(), file.as_slice()] {
            let mut upload = db::backup::import_backup(&target).await.unwrap();
            upload.push(bytes.to_vec()).await.unwrap();
            upload.finish().await.unwrap();
        }
        let data = run(&target_runner, "query { User { name } }".into()).await;
        let names: Vec<&str> = data["User"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 2, "the chain holds Ada and Grace ({data})");
        for name in ["Ada", "Grace"] {
            assert!(names.contains(&name), "the chain holds {name} ({data})");
        }
    })
    .unwrap();
}

/// A document purged before a larger DocID is written before that document:
/// the first incremental names the purge before the update, so a later file
/// that recreates the smaller document is not skipped by an unchanged-head
/// shortcut against the chain's stale entry.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_purge_before_a_larger_document_is_written_in_doc_id_order() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String age: Int }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let ada = super::backup_export::add_user(&runner, "Ada").await;
        let grace = super::backup_export::add_user(&runner, "Grace").await;
        let (small, large) = if ada < grace {
            (ada, grace)
        } else {
            (grace, ada)
        };
        let full = export(&database, false).await.unwrap();
        database
            .purge_by_doc_ids("User", &[db::DocID::from_string(&small).unwrap()], None)
            .await
            .unwrap();
        rename(&runner, &large, "Renamed").await;
        let (_directory, parent) = parent(&full, "full.car").await;
        let file = incremental(&database, parent).await;
        let named = doc_entries(&file);
        let small_idx = named
            .iter()
            .position(|(id, heads)| id == &small && heads.is_empty())
            .unwrap_or_else(|| panic!("the purge entry is written ({named:?})"));
        let large_idx = named
            .iter()
            .position(|(id, _)| id == &large)
            .unwrap_or_else(|| panic!("the updated document is written ({named:?})"));
        assert!(
            small_idx < large_idx,
            "the purge of a smaller DocID precedes the larger document ({named:?})"
        );
    })
    .unwrap();
}

/// Every document entry of `file`, with its DocID and heads.
fn doc_entries(file: &[u8]) -> Vec<(String, Vec<Cid>)> {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut entries = Vec::new();
    let mut rest = file;
    loop {
        let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
        if now.is_empty() {
            reader.end();
        } else {
            reader.feed(now).unwrap();
        }
        while let Some(event) = reader.next_event().unwrap() {
            if let Event::Record(Record::Doc(doc)) = event {
                let id = doc
                    .doc_id
                    .clone()
                    .unwrap_or_else(|| db::block::builder::derive_doc_id(&doc.genesis));
                entries.push((id, doc.heads.clone()));
            }
        }
        if now.is_empty() {
            return entries;
        }
        rest = later;
    }
}

/// A key the chain already holds needs no `--include-keys`, though a document
/// written since the parent names it: the file writes no key block, and the
/// refusal is only for a key it would write
/// (`defra.backup.car.incremental.contents`). The check walks documents, so
/// the block that names the key is a document's.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_document_naming_a_key_its_parent_holds_needs_no_include_keys() {
    workers::block_on(async {
        let (store, database, runner) =
            node_in(LEDGER, db::DbOptions::new().with_development(true)).await;
        let entry = add_entry(&runner, "first").await;
        let key_bytes = defra_core::block::Encryption::new(vec![7; 32])
            .to_dag_cbor()
            .unwrap();
        let key = defra_core::block::generate_cid_from_bytes(&key_bytes).unwrap();
        // The parent holds the key: a first document block names it.
        let (first, first_bytes) = commit_naming_key(
            &crate::common::schema::parsed(LEDGER).version_id,
            2,
            vec![entry],
            key,
        );
        merge_from_peer(
            &store,
            &database,
            &[(key, key_bytes.clone()), (first, first_bytes)],
        )
        .await;
        let full = export_with(
            &database,
            ExportOptions {
                include_keys: true,
                ..Default::default()
            },
        )
        .await;
        let (_directory, parent) = parent(&full, "full.car").await;
        // A later document block, new to the incremental, names the same key.
        let (later, later_bytes) = commit_naming_key(
            &crate::common::schema::parsed(LEDGER).version_id,
            2,
            vec![first],
            key,
        );
        merge_from_peer(&store, &database, &[(later, later_bytes)]).await;
        // No refusal: the key is the chain's, so this file writes none.
        let file = incremental(&database, parent).await;
        assert!(!file.is_empty(), "the incremental is written");
    })
    .unwrap();
}

/// A field block naming an encryption key: a chain's encrypted field whose
/// key the chain already holds must not require `--include-keys` when a new
/// field block names the same key.
fn field_naming_key(version: &str, priority: u64, key: Cid) -> (Cid, Vec<u8>) {
    let mut block = Block::new(
        CrdtDelta::Lww(defra_core::block::LwwDeltaPayload {
            field_name: "secret".to_owned(),
            priority,
            collection_version_id: version.to_owned(),
            data: b"ciphertext".to_vec(),
        }),
        Vec::new(),
        Vec::new(),
    );
    block.encryption = Some(key);
    let cid = block.generate_cid().unwrap();
    (cid, block.to_dag_cbor().unwrap())
}

/// The old frontier records the encryption key of an encrypted field block it
/// reads at discovery, not only when that field is later expanded: a new
/// field block reusing the base's key needs no `--include-keys` even when the
/// new frontier reaches the key candidate before the old frontier expands the
/// base field.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_inherited_field_key_is_reached_at_discovery() {
    workers::block_on(async {
        let (store, database, runner) =
            node_in(LEDGER, db::DbOptions::new().with_development(true)).await;
        let entry = add_entry(&runner, "first").await;
        let entry_doc = run(&runner, r#"query { Ledger { _docID } }"#.into()).await["Ledger"][0]
            ["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let key_bytes = Encryption::new(vec![9; 32]).to_dag_cbor().unwrap();
        let key = defra_core::block::generate_cid_from_bytes(&key_bytes).unwrap();
        let (field, field_bytes) = field_naming_key(&version, 0, key);
        // A composite links the encrypted field at priority 0, below the
        // document's other head at priority 1: the old frontier discovers the
        // field but does not expand it before the new frontier empties.
        let composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: version.clone(),
                priority: 10,
                status: DocumentStatus::Active as u8,
            }),
            vec![entry],
            vec![DAGLink::new("secret", field)],
        );
        let composite_cid = composite.generate_cid().unwrap();
        let composite_bytes = composite.to_dag_cbor().unwrap();
        merge_from_peer(
            &store,
            &database,
            &[
                (key, key_bytes.clone()),
                (field, field_bytes.clone()),
                (composite_cid, composite_bytes),
            ],
        )
        .await;
        let full = export_with(
            &database,
            ExportOptions {
                include_keys: true,
                ..Default::default()
            },
        )
        .await;
        let full_named = doc_entries(&full);
        assert!(
            full_named
                .iter()
                .any(|(id, heads)| id == &entry_doc && heads.contains(&composite_cid)),
            "full entry names old composite: {full_named:?}"
        );
        let (_directory, parent) = parent(&full, "full.car").await;

        let (new_field, new_field_bytes) = field_naming_key(&version, 3, key);
        let new_composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: version,
                priority: 11,
                status: DocumentStatus::Active as u8,
            }),
            vec![composite_cid],
            vec![DAGLink::new("secret", new_field)],
        );
        let new_cid = new_composite.generate_cid().unwrap();
        let new_bytes = new_composite.to_dag_cbor().unwrap();
        merge_from_peer(
            &store,
            &database,
            &[(new_field, new_field_bytes), (new_cid, new_bytes)],
        )
        .await;
        let file = export_with(
            &database,
            ExportOptions {
                parent: Some(parent),
                ..Default::default()
            },
        )
        .await;
        let named = doc_entries(&file);
        assert!(
            named
                .iter()
                .any(|(id, heads)| id == &entry_doc && heads.contains(&new_cid)),
            "the updated document entry names the new head: {named:?}"
        );
        assert!(
            !body_blocks(&file).contains(&key),
            "the chain already holds the key, so the incremental writes no key block"
        );
    })
    .unwrap();
}

/// A `@branchable` collection's purged history preflight uses the collection's
/// carry filter: an inherited encrypted field in a document that was updated
/// plainly and then purged is not a key the file would write, so the
/// incremental needs no `--include-keys`.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_plaintext_update_and_purge_does_not_rewrite_an_inherited_key() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User @branchable { name: String secret: String }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let data = run(
            &runner,
            r#"mutation { add_User(input: {name: "Ada", secret: "first"}, encryptFields: [secret]) { _docID } }"#.into(),
        )
        .await;
        let ada = data["add_User"][0]["_docID"].as_str().unwrap().to_owned();
        let full = export_with(
            &database,
            ExportOptions {
                include_keys: true,
                ..Default::default()
            },
        )
        .await;
        let (_directory, parent) = parent(&full, "full.car").await;
        run(
            &runner,
            format!(
                r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Ada Lovelace"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        database
            .purge_by_doc_ids("User", &[db::DocID::from_string(&ada).unwrap()], None)
            .await
            .unwrap();
        let file = incremental(&database, parent).await;
        let named = doc_entries(&file);
        assert!(
            named.iter().any(|(id, heads)| id == &ada && heads.is_empty()),
            "the purged document is superseded in the incremental ({named:?})"
        );
    })
    .unwrap();
}

/// A parent path replaced after `read_chain` checked its header cannot change
/// the entries the export compares against: the source reads the open handle
/// whose header was checked, not a newly opened path.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_replaced_parent_path_cannot_change_the_checked_chain() {
    workers::block_on(async {
        let (_, database, runner) = node_in(
            "type User { name: String }",
            db::DbOptions::new().with_development(true),
        )
        .await;
        let ada = super::backup_export::add_user(&runner, "Ada").await;
        let original = export(&database, false).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("parent.car");
        std::fs::write(&path, &original).unwrap();
        let chain = db::backup::read_chain(std::slice::from_ref(&path), None, None)
            .await
            .unwrap();

        // The node changes and the path is atomically replaced by a full
        // backup of the new state: replacing it after the check must not swap
        // the parent.
        rename(&runner, &ada, "Ada Lovelace").await;
        let replacement = export(&database, false).await.unwrap();
        let replacement_path = directory.path().join("replacement.car");
        std::fs::write(&replacement_path, &replacement).unwrap();
        std::fs::rename(&replacement_path, &path).unwrap();

        let file = incremental(&database, chain).await;
        let named = doc_entries(&file);
        assert!(
            named
                .iter()
                .any(|(id, heads)| id == &ada && !heads.is_empty()),
            "the update is written against the checked parent ({named:?})"
        );
    })
    .unwrap();
}

/// A compact writes signature and encryption metadata leaves as they are: they
/// are not CRDT blocks and decoding them as one would refuse the chain
/// (`defra.backup.car.compact`).
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compact_writes_metadata_leaves_without_decoding_them_as_blocks() {
    use std::collections::BTreeSet;
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let key = Encryption::new(vec![7; 32]);
        let key_cid = key.generate_cid().unwrap();
        let key_bytes = key.to_dag_cbor().unwrap();
        let signature = Signature::new(
            SignatureHeader::new(SignatureType::EdDSA, b"signer".to_vec()),
            vec![1, 2, 3],
        );
        let signature_cid = signature.generate_cid().unwrap();
        let signature_bytes = signature.to_dag_cbor().unwrap();
        let blocks = vec![
            (genesis, genesis_bytes),
            (key_cid, key_bytes),
            (signature_cid, signature_bytes),
        ];
        let (file, _) = handwritten_with(
            car::BackupKind::Full,
            Vec::new(),
            &[(
                genesis,
                collection,
                vec![genesis],
                vec![genesis, key_cid, signature_cid],
            )],
            &blocks,
            Some((collection, vec![genesis])),
        );
        let compacted = compact(&[file]).await;
        let (cids, _) = written(&compacted);
        let held: BTreeSet<Cid> = cids.iter().copied().collect();
        assert!(held.contains(&key_cid), "the encryption leaf is written");
        assert!(
            held.contains(&signature_cid),
            "the signature leaf is written"
        );
        assert!(held.contains(&genesis), "the document block is written");
    })
    .unwrap();
}

/// Compaction keeps the required DocID order while scheduling a block's
/// dependencies first: a later entry's block links a block of an earlier
/// entry that sorts after it, so the dependency is pulled forward and the
/// compacted file verifies instead of naming a block it has not written yet.
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_compact_pulls_a_dependency_forward_across_sorted_entries() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (dependency, dependency_bytes) = commit(&version, 1, Vec::new(), false);
        let (dependent, dependent_bytes) = commit(&version, 2, vec![dependency], false);
        let genesis_a = commit(&version, 40, Vec::new(), false).0;
        let genesis_b = commit(&version, 41, Vec::new(), false).0;
        let blocks = vec![(dependency, dependency_bytes), (dependent, dependent_bytes)];
        // Both entries are named chunk documents, so they sort by name: "a"
        // first, then "z". The first entry's block links the second's block,
        // which the chain wrote in its earlier file.
        let (first, trailer) = handwritten_named(
            car::BackupKind::Full,
            Vec::new(),
            &[(
                genesis_a,
                collection,
                vec![dependency],
                vec![dependency],
                Some("z".into()),
            )],
            &blocks,
            None,
        );
        let (second, _) = handwritten_named(
            car::BackupKind::Incremental,
            vec![trailer],
            &[(
                genesis_b,
                collection,
                vec![dependent],
                vec![dependent],
                Some("a".into()),
            )],
            &blocks,
            None,
        );
        let compacted = compact(&[first, second]).await;
        let (cids, _) = written(&compacted);
        let at = |cid: &Cid| {
            cids.iter()
                .position(|held| held == cid)
                .unwrap_or_else(|| panic!("{cid} is written"))
        };
        assert!(
            at(&dependency) < at(&dependent),
            "the dependency is written before the block that links it ({cids:?})"
        );
        let mut verifier = db::backup::Verifier::new(false);
        let mut file = verifier.file().unwrap();
        file.feed(&compacted).unwrap();
        file.finish().unwrap();
    })
    .unwrap();
}

/// Compaction writes the newest file's relationship records, in order, and
/// none from an earlier file, even though it spools them rather than holding
/// them.
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_compact_writes_the_newest_files_relationships_in_order() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let record = |relation: &str| {
            Record::State(car::StateRecord::Relationship(
                car::record::RelationshipState::new(
                    "policy".into(),
                    "users".into(),
                    "object".into(),
                    relation.into(),
                    "subject".into(),
                ),
            ))
        };
        let write = |kind: car::BackupKind, parents: Vec<Cid>, relations: &[&str]| {
            let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).unwrap();
            let header = car::HeaderRecord::new(kind, 0, Vec::new(), "peer".into(), parents);
            let mut file = writer.header(&header).unwrap().concat();
            file.extend(
                writer
                    .record(&Record::Doc(car::DocRecord::new(
                        genesis,
                        collection,
                        vec![genesis],
                        None,
                    )))
                    .unwrap()
                    .concat(),
            );
            file.extend(writer.block(&genesis, &genesis_bytes).unwrap().concat());
            // Relationship records come after the body in the newest file.
            for relation in relations {
                file.extend(writer.record(&record(relation)).unwrap().concat());
            }
            let finish = writer.finish().unwrap();
            file.extend(finish.chunks.concat());
            (file, finish.trailer)
        };
        let (first, trailer) = write(car::BackupKind::Full, Vec::new(), &["old"]);
        // Even an earlier file that closes with relationships of its own is
        // superseded by the newest file's complete set.
        let (second, _) = write(
            car::BackupKind::Incremental,
            vec![trailer],
            &["first", "second"],
        );
        let compacted = compact(&[first, second]).await;
        let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
        let mut found = Vec::new();
        let mut rest = compacted.as_slice();
        loop {
            let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
            if now.is_empty() {
                reader.end();
            } else {
                reader.feed(now).unwrap();
            }
            while let Some(event) = reader.next_event().unwrap() {
                if let Event::Record(Record::State(car::StateRecord::Relationship(relationship))) =
                    event
                {
                    found.push(relationship.relation);
                }
            }
            if now.is_empty() {
                break;
            }
            rest = later;
        }
        assert_eq!(found, vec!["first", "second"]);
    })
    .unwrap();
}

/// A compact refuses a chain block naming one the chain does not hold
/// (`defra.backup.car.compact`, `defra.backup.car.format.order`): the
/// compacted file would name an absent CID, which an import refuses. The fill
/// block and the entry's head are written, so the head check passes and the
/// absent link the fill names is what the gather must catch.
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compact_refuses_a_block_naming_one_the_chain_lacks() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (absent, _) = commit(&version, 1, Vec::new(), false);
        let (fill, fill_bytes) = commit(&version, 2, vec![absent], false);
        let blocks = vec![(fill, fill_bytes)];
        // The entry's head is the fill, which the file holds; the head and the
        // collection's are the only heads, so only the fill's link is absent.
        let (file, _) = handwritten_with(
            car::BackupKind::Full,
            Vec::new(),
            &[(fill, collection, vec![fill], vec![fill])],
            &blocks,
            Some((collection, vec![fill])),
        );
        let refusal = compact_refusal(file).await;
        assert!(
            refusal.contains("which is not in the backup"),
            "the absent link is named: {refusal}"
        );
    })
    .unwrap();
}

/// A compact refuses a document entry naming a head the chain does not hold:
/// the head appears in a record, not a block's links, so a link check alone
/// would miss it and write a file whose import waits for a head it lacks
/// (`defra.backup.car.compact`). The block holds a head the entry does not
/// name, so the link check passes and the head check is what refuses.
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compact_refuses_an_entry_naming_a_head_the_chain_lacks() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let (absent, _) = commit(&version, 2, vec![genesis], false);
        let blocks = vec![(genesis, genesis_bytes)];
        // The entry names a head no block supplies; the block written is the
        // genesis, which names none, so the head check alone refuses.
        let (file, _) = handwritten_with(
            car::BackupKind::Full,
            Vec::new(),
            &[(genesis, collection, vec![absent], Vec::new())],
            &blocks,
            Some((collection, vec![absent])),
        );
        let refusal = compact_refusal(file).await;
        assert!(
            refusal.contains("is not in the backup"),
            "the absent head is named: {refusal}"
        );
    })
    .unwrap();
}

/// A compaction reads the seals a chain's files carry as `defradb backup
/// verify` does: a file whose seal does not verify refuses it, and one with no
/// seal is compacted as before (`defra.backup.car.compact`).
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compaction_refuses_a_file_whose_seal_does_not_verify() {
    workers::block_on(async {
        let version = crate::common::schema::parsed(LEDGER).version_id;
        let collection = collection_id(LEDGER);
        let (genesis, genesis_bytes) = commit(&version, 1, Vec::new(), false);
        let blocks = vec![(genesis, genesis_bytes)];
        let (file, _) = handwritten(
            car::BackupKind::Full,
            Vec::new(),
            &[(genesis, collection, vec![genesis], vec![genesis])],
            &blocks,
        );

        // The file sealed by a node identity: its seal verifies, so the chain
        // reads.
        let sealed = sealed_copy(&file, false);
        let directory = tempfile::tempdir().unwrap();
        let good = directory.path().join("sealed.car");
        std::fs::write(&good, &sealed).unwrap();
        let headers = db::backup::read_headers(std::slice::from_ref(&good), None, None)
            .await
            .expect("a sealed file reads");
        assert_eq!(headers.len(), 1);

        // Its seal one bit off, every block and record as they were: the
        // digest still checks and only the seal does not.
        let refusal = compact_refusal(sealed_copy(&file, true)).await;
        assert!(
            refusal.starts_with("backup trailer seal does not verify: signed by "),
            "a compaction refuses what verify refuses: {refusal}"
        );
        // And a file with no seal is compacted as before.
        let unsealed = compact(&[file]).await;
        assert!(!unsealed.is_empty(), "a file with no seal is compacted");
    })
    .unwrap();
}

/// `file` written again with its trailer sealed by a fresh node identity, its
/// seal's signature one bit off when `tamper`.
fn sealed_copy(file: &[u8], tamper: bool) -> Vec<u8> {
    let identity =
        identity::RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
    let signer = db::backup::NodeSigner::local(Arc::new(identity)).unwrap();
    let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).unwrap();
    let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
    let mut out = Vec::new();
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
                Event::Header(header) => out.extend(writer.header(&header).unwrap()),
                Event::Block { cid, bytes } => out.extend(writer.block(&cid, &bytes).unwrap()),
                Event::Record(record) => out.extend(writer.record(&record).unwrap()),
                Event::Trailer { .. } => {
                    let claims = writer.claims().unwrap();
                    let mut seal = workers::block_on(signer.seal(&claims))
                        .unwrap()
                        .unwrap()
                        .expect("sealed");
                    if tamper {
                        *seal.value.last_mut().expect("a signature") ^= 0x01;
                    }
                    out.extend(writer.finish_with(Some(&seal)).unwrap().chunks);
                }
                Event::Unknown { .. } | Event::End => {}
            }
        }
        if now.is_empty() {
            return out.concat();
        }
        rest = later;
    }
}

/// Compacts `file` into nothing, answering the refusal's text.
async fn compact_refusal(file: Vec<u8>) -> String {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("broken.car");
    std::fs::write(&path, &file).unwrap();
    struct Sink;
    #[async_trait::async_trait]
    impl db::backup::Emit for Sink {
        async fn write(&mut self, _chunk: &[u8]) -> db::Result<()> {
            Ok(())
        }
    }
    match db::backup::compact(&[path], None, true, &mut Sink, None).await {
        Ok(_) => panic!("a compact wrote a file the chain cannot hold"),
        Err(error) => error.to_string(),
    }
}

/// Replaying a parent whose trailer CID changed after the headers were read
/// refuses with the mismatch, and a replacement whose seal does not verify is
/// refused too; an unsealed file is accepted
/// (`defra.backup.car.incremental`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
fn a_replaced_parent_is_refused_before_its_entries_replay() {
    workers::block_on(async {
        let (source, runner) = super::backup_export::users().await;
        super::backup_export::add_user(&runner, "Ada").await;
        let first = export(&source, false).await.unwrap();
        super::backup_export::add_user(&runner, "Grace").await;
        let replacement = export(&source, false).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("parent.car");
        std::fs::write(&path, &first).unwrap();
        let headers = db::backup::read_headers(std::slice::from_ref(&path), None, None)
            .await
            .unwrap();
        let expected = headers[0].trailer;
        std::fs::write(&path, &replacement).unwrap();
        let actual = db::backup::read_headers(std::slice::from_ref(&path), None, None)
            .await
            .unwrap()[0]
            .trailer;
        let source = db::backup::file_sources(std::slice::from_ref(&path), &headers, None, None);
        let mut docs = source[0].docs();
        let error = docs.next().await.unwrap_err().to_string();
        assert_eq!(
            error,
            format!("backup trailer is {actual}, not the validated parent's trailer {expected}")
        );

        // The same check backs the spooled chain body.
        struct Sink;
        #[async_trait::async_trait]
        impl db::backup::Emit for Sink {
            async fn write(&mut self, _chunk: &[u8]) -> db::Result<()> {
                Ok(())
            }
        }
        let mut sink = Sink;
        let error = db::backup::write_file(&path, Some(expected), None, &mut sink, None)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            format!("backup trailer is {actual}, not the validated parent's trailer {expected}")
        );

        // A replacement sealed with a bad signature is refused on replay.
        let sealed = sealed_copy(&first, false);
        std::fs::write(&path, &sealed).unwrap();
        let sealed_headers = db::backup::read_headers(std::slice::from_ref(&path), None, None)
            .await
            .unwrap();
        std::fs::write(&path, sealed_copy(&first, true)).unwrap();
        let source =
            db::backup::file_sources(std::slice::from_ref(&path), &sealed_headers, None, None);
        let mut docs = source[0].docs();
        let error = docs.next().await.unwrap_err().to_string();
        assert!(
            error.starts_with("backup trailer seal does not verify: signed by "),
            "{error}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_second_importer_releases_the_provisional_signer_of_a_chain_document() {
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
        let (_directory, chain) = parent(&file, "full.car").await;
        let mut first = db::backup::import_backup(&target).await.unwrap();
        first.push(file).await.unwrap();
        first.finish().await.unwrap();
        let mut update = document::Document::new(
            source
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .schema_arc(),
        );
        update.set_id(id.clone());
        update
            .set("name", document::NormalValue::String("Grace".into()))
            .unwrap();
        db::write::autocommit::AutoCommitMutator::new(source.clone())
            .update_as(
                &signing,
                "Users",
                update,
                ["name".to_owned()].into_iter().collect(),
            )
            .await
            .unwrap();
        let caller = RequestContext::default().with_identity(Some("did:key:z6Mkother".into()));
        let mut second = db::backup::import_backup_as(&caller, &target)
            .await
            .unwrap();
        second
            .push(incremental(&source, chain).await)
            .await
            .unwrap();
        second.finish().await.unwrap();
        assert!(acl
            .get_relation_subjects(
                "replica-policy",
                "users",
                &id.to_string(),
                acp::OWNER_RELATION
            )
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap();
}
