//! A `Blob` field's `@pieces` settings ride in its field block, so a replica
//! that applies the block cuts the value the same way the writer did. A peer's
//! block may not change them on a field already held, since pieces already cut
//! were cut with them.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::{database::DB, merge::merge_handler::DbMergeHandler};
use defra_core::block::{
    Block, CollectionDefinitionDeltaPayload, CrdtDelta, DAGLink, FieldDefinitionDeltaPayload,
    PieceSettingsDelta,
};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use schema::{CollectionVersion, PieceSettings};
use storage::RegolithStore;

const SDL: &str = r#"type Document { data: Blob @pieces(min: 32, avg: 64, max: 128) }"#;

pub(crate) struct Node {
    pub(crate) db: Arc<DB>,
    pub(crate) blockstore: Arc<DefraBlockstore>,
}

pub(crate) fn node() -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    Node { db, blockstore }
}

impl Node {
    async fn add_document_schema(&self) -> Vec<CollectionVersion> {
        self.db
            .add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap()
    }
}

/// Copies a definition block and the field blocks it links from `author` to
/// `peer`, then merges it there.
pub(crate) async fn sync_definition(author: &Node, peer: &Node, version_id: &str) {
    let cid = Cid::try_from(version_id).unwrap();
    let bytes = author
        .blockstore
        .get(&cid)
        .await
        .unwrap()
        .expect("definition block");
    let block = Block::from_dag_cbor(&bytes).unwrap();
    for link in block.links.iter().flatten() {
        let field = author
            .blockstore
            .get(&link.link)
            .await
            .unwrap()
            .expect("field block");
        peer.blockstore.put(&link.link, &field).await.unwrap();
    }
    peer.blockstore.put(&cid, &bytes).await.unwrap();
    DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone())
        .handle_block(
            &cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
}

/// Stores `block` on `peer` and merges it there.
async fn merge(peer: &Node, block: &Block) -> (Cid, MergeOutcome) {
    let bytes = block.to_dag_cbor().unwrap();
    let cid = block.generate_cid().unwrap();
    peer.blockstore.put(&cid, &bytes).await.unwrap();
    let outcome = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone())
        .handle_block(
            &cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    (cid, outcome)
}

fn peer_pieces() -> PieceSettingsDelta {
    PieceSettingsDelta {
        cutter: "fastcdc".into(),
        version: 1,
        min_kib: 64,
        avg_kib: 128,
        max_kib: 1024,
    }
}

/// A patch of the version `previous` that restates `data`'s pieces with `pieces`.
async fn patch_with_pieces(peer: &Node, previous: &str, pieces: PieceSettingsDelta) -> Block {
    patch_named_with_pieces(peer, previous, "data", pieces).await
}

/// A patch of the version `previous` that gives `data` the name `name` and
/// restates its pieces with `pieces`, as a rename and a resize together would.
async fn patch_named_with_pieces(
    peer: &Node,
    previous: &str,
    name: &str,
    pieces: PieceSettingsDelta,
) -> Block {
    let held = peer.db.get_collection("Document").unwrap().unwrap();
    let previous_cid = Cid::try_from(previous).unwrap();
    let field_id = held
        .schema()
        .field_by_name("data")
        .expect("the held field")
        .id
        .clone();
    let field_block = Block::new(
        CrdtDelta::FieldDefinition(
            FieldDefinitionDeltaPayload::new(2)
                .with_name(name)
                .with_pieces(pieces),
        ),
        vec![Cid::try_from(field_id.as_str()).expect("a field definition CID")],
        vec![],
    );
    let field_cid = field_block.generate_cid().unwrap();
    peer.blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    Block::new(
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(2))),
        vec![previous_cid],
        vec![DAGLink::new(name, field_cid)],
    )
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.declare")]
fn a_blob_field_records_the_pieces_its_sdl_states() {
    workers::block_on(async {
        let node = node();
        node.add_document_schema().await;

        let document = node.db.get_collection("Document").unwrap().unwrap();
        let data = document.schema().field_by_name("data").expect("the field");
        assert_eq!(
            data.pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "KiB in the SDL and KiB in the definition"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.default")]
fn a_bare_blob_field_is_given_the_defaults() {
    workers::block_on(async {
        let node = node();
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Document { data: Blob }",
            )
            .await
            .unwrap();

        let document = node.db.get_collection("Document").unwrap().unwrap();
        assert_eq!(
            document.schema().field_by_name("data").unwrap().pieces,
            Some(PieceSettings::fastcdc()),
            "written in, so a later change of the defaults leaves it alone"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.declare")]
fn a_first_definition_carries_its_pieces_to_the_replica() {
    workers::block_on(async {
        let author = node();
        let created = author.add_document_schema().await;
        let peer = node();
        sync_definition(&author, &peer, &created[0].version_id).await;

        let data = peer
            .db
            .get_collection_by_version_id_full(&created[0].version_id)
            .await
            .unwrap()
            .expect("the synced version")
            .schema()
            .field_by_name("data")
            .cloned()
            .expect("the synced field");
        assert_eq!(
            data.pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "a replica reads the settings the writer recorded"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_synced_patch_that_changes_the_pieces_is_refused() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let block = patch_with_pieces(&peer, &created[0].version_id, peer_pieces()).await;
        let (cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                &format!(
                    "piece settings cannot change between versions. Collection: Document, \
                     Version: {cid}, Changed: the @pieces sizes"
                )
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(
            peer.db
                .get_collection_by_version_id_full(&cid.to_string())
                .await
                .unwrap()
                .is_none(),
            "the refused version is not stored"
        );
        let held = peer.db.get_collection("Document").unwrap().unwrap();
        assert_eq!(
            held.schema().field_by_name("data").unwrap().pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "the field keeps the settings its pieces were cut with"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_synced_patch_that_renames_and_resizes_is_refused() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let block =
            patch_named_with_pieces(&peer, &created[0].version_id, "voice", peer_pieces()).await;
        let (cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                &format!(
                    "piece settings cannot change between versions. Collection: Document, \
                     Version: {cid}, Changed: the @pieces sizes"
                )
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        let held = peer.db.get_collection("Document").unwrap().unwrap();
        assert_eq!(
            held.schema().field_by_name("data").unwrap().pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "a rename does not carry another field's settings"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_synced_rename_that_keeps_the_pieces_is_merged() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let same = PieceSettingsDelta {
            cutter: "fastcdc".into(),
            version: 1,
            min_kib: 32,
            avg_kib: 64,
            max_kib: 128,
        };
        let block = patch_named_with_pieces(&peer, &created[0].version_id, "voice", same).await;
        let (_, outcome) = merge(&peer, &block).await;

        assert!(
            matches!(outcome, MergeOutcome::Merged),
            "a rename keeping its sizes is no change of settings, got {outcome:?}"
        );
        let held = peer.db.get_collection("Document").unwrap().unwrap();
        assert_eq!(
            held.schema()
                .field_by_name("voice")
                .map(|field| field.pieces.clone()),
            Some(Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128))),
            "the renamed field keeps the settings it had"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_synced_patch_that_keeps_the_pieces_is_merged() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let same = PieceSettingsDelta {
            cutter: "fastcdc".into(),
            version: 1,
            min_kib: 32,
            avg_kib: 64,
            max_kib: 128,
        };
        let block = patch_with_pieces(&peer, &created[0].version_id, same).await;
        let (cid, outcome) = merge(&peer, &block).await;

        assert_eq!(outcome, MergeOutcome::Merged);
        let synced = peer
            .db
            .get_collection_by_version_id_full(&cid.to_string())
            .await
            .unwrap()
            .expect("the synced version");
        assert_eq!(
            synced.schema().field_by_name("data").unwrap().pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128))
        );
    })
    .unwrap();
}

/// Go's `IntToFieldKind` numeric kind for a `Blob`.
const BLOB_KIND: u8 = 28;

/// A first definition, as a peer sends it, naming `pieces` on its `Blob` field.
async fn first_definition(peer: &Node, pieces: PieceSettingsDelta) -> (Cid, MergeOutcome) {
    let field_block = Block::new(
        CrdtDelta::FieldDefinition(
            FieldDefinitionDeltaPayload::new(1)
                .with_name("data")
                .with_scalar_kind(BLOB_KIND)
                .with_crdt(schema::CType::LwwRegister.to_u8())
                .with_pieces(pieces),
        ),
        vec![],
        vec![],
    );
    let field_cid = field_block.generate_cid().unwrap();
    peer.blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let block = Block::new(
        CrdtDelta::CollectionDefinition(Box::new(
            CollectionDefinitionDeltaPayload::new(1).with_name("Document"),
        )),
        vec![],
        vec![DAGLink::new("data", field_cid)],
    );
    merge(peer, &block).await
}

/// The settings a peer's block states are held to the rules the SDL enforces,
/// since nothing in this node ever parsed them.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.cutter")]
fn a_first_definition_on_a_cutter_this_build_cannot_run_is_refused() {
    workers::block_on(async {
        let peer = node();
        let cutter = PieceSettingsDelta {
            cutter: "no-such-cutter".into(),
            ..peer_pieces()
        };
        let (cid, outcome) = first_definition(&peer, cutter).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces cutter must be fastcdc version 1, got no-such-cutter version 1. Field: \
                 Document.data"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(
            peer.db
                .get_collection_by_version_id_full(&cid.to_string())
                .await
                .unwrap()
                .is_none(),
            "the refused version is not stored"
        );
        assert!(
            peer.db.get_collection("Document").unwrap().is_none(),
            "no collection is made of a definition this node cannot read"
        );
    })
    .unwrap();
}

/// A version of a cutter this node lacks is refused too: the pieces a peer cut
/// with it are not ones this node can cut or read back.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.cutter")]
fn a_first_definition_on_a_version_this_build_cannot_run_is_refused() {
    workers::block_on(async {
        let peer = node();
        let version = PieceSettingsDelta {
            version: 99,
            ..peer_pieces()
        };
        let (_cid, outcome) = first_definition(&peer, version).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces cutter must be fastcdc version 1, got fastcdc version 99. Field: \
                 Document.data"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
    })
    .unwrap();
}

/// A definition that keeps to the rules is still taken.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.cutter")]
fn a_first_definition_that_keeps_to_the_rules_is_taken() {
    workers::block_on(async {
        let peer = node();
        let (_cid, outcome) = first_definition(&peer, peer_pieces()).await;
        assert_eq!(outcome, MergeOutcome::Merged);
        let held = peer
            .db
            .get_collection("Document")
            .unwrap()
            .expect("the synced collection");
        assert_eq!(
            held.schema()
                .field_by_name("data")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 1024))
        );
    })
    .unwrap();
}

/// A patch of the version `previous` that adds a new `video` field, as a peer
/// sends it.
async fn patch_adding_video(
    peer: &Node,
    previous: &str,
    field: FieldDefinitionDeltaPayload,
) -> Block {
    let field_block = Block::new(CrdtDelta::FieldDefinition(field), vec![], vec![]);
    let field_cid = field_block.generate_cid().unwrap();
    peer.blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    Block::new(
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(2))),
        vec![Cid::try_from(previous).unwrap()],
        vec![DAGLink::new("video", field_cid)],
    )
}

/// A patch a peer sends is held to the first-version rules on the fields it
/// adds, since nothing here parsed them.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_synced_patch_adding_a_blob_without_pieces_is_refused() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let added = FieldDefinitionDeltaPayload::new(2)
            .with_name("video")
            .with_scalar_kind(BLOB_KIND)
            .with_crdt(schema::CType::LwwRegister.to_u8());
        let block = patch_adding_video(&peer, &created[0].version_id, added).await;
        let (cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces is required on a Blob field. Field: Document.video"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(
            peer.db
                .get_collection_by_version_id_full(&cid.to_string())
                .await
                .unwrap()
                .is_none(),
            "the refused version is not stored"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_synced_patch_adding_a_blob_with_bad_sizes_is_refused() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let added = FieldDefinitionDeltaPayload::new(2)
            .with_name("video")
            .with_scalar_kind(BLOB_KIND)
            .with_crdt(schema::CType::LwwRegister.to_u8())
            .with_pieces(PieceSettingsDelta {
                cutter: "fastcdc".into(),
                version: 1,
                min_kib: 512,
                avg_kib: 128,
                max_kib: 64,
            });
        let block = patch_adding_video(&peer, &created[0].version_id, added).await;
        let (_cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces sizes must be min <= avg <= max, got 512, 128, 64. Field: Document.video"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
    })
    .unwrap();
}

/// Go's `IntToFieldKind` numeric kind for a `String` (`ScalarKind::String`).
const STRING_KIND: u8 = 26;

/// A patch of the version `previous` that changes the kind of the field `name`
/// to `kind`, keeping whatever settings it already holds.
async fn patch_kind(peer: &Node, previous: &str, name: &str, kind: u8) -> Block {
    let held = peer.db.get_collection("Document").unwrap().unwrap();
    let previous_cid = Cid::try_from(previous).unwrap();
    let field_id = held
        .schema()
        .field_by_name(name)
        .expect("the held field")
        .id
        .clone();
    let field_block = Block::new(
        CrdtDelta::FieldDefinition(FieldDefinitionDeltaPayload::new(2).with_scalar_kind(kind)),
        vec![Cid::try_from(field_id.as_str()).expect("a field definition CID")],
        vec![],
    );
    let field_cid = field_block.generate_cid().unwrap();
    peer.blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    Block::new(
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(2))),
        vec![previous_cid],
        vec![DAGLink::new(name, field_cid)],
    )
}

/// A `String` turned `Blob` gains the `@pieces` rules, so a patch that states no
/// settings for it is refused even though the settings themselves did not change.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_synced_patch_changing_a_string_to_blob_without_pieces_is_refused() {
    workers::block_on(async {
        let peer = node();
        let created = peer
            .db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Document { data: String }",
            )
            .await
            .unwrap();
        let block = patch_kind(&peer, &created[0].version_id, "data", BLOB_KIND).await;
        let (cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces is required on a Blob field. Field: Document.data"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(
            peer.db
                .get_collection_by_version_id_full(&cid.to_string())
                .await
                .unwrap()
                .is_none(),
            "the refused version is not stored"
        );
    })
    .unwrap();
}

/// A `Blob` turned `String` loses the right to carry `@pieces`, so a patch that
/// keeps its settings on the new kind is refused.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_synced_patch_changing_a_blob_to_string_keeps_no_pieces() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let block = patch_kind(&peer, &created[0].version_id, "data", STRING_KIND).await;
        let (cid, outcome) = merge(&peer, &block).await;

        match &outcome {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                "@pieces is only allowed on a Blob field. Field: Document.data"
            ),
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(
            peer.db
                .get_collection_by_version_id_full(&cid.to_string())
                .await
                .unwrap()
                .is_none(),
            "the refused version is not stored"
        );
    })
    .unwrap();
}

/// An added field that follows the rules is taken.
#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_synced_patch_adding_a_blob_with_settings_is_merged() {
    workers::block_on(async {
        let peer = node();
        let created = peer.add_document_schema().await;
        let added = FieldDefinitionDeltaPayload::new(2)
            .with_name("video")
            .with_scalar_kind(BLOB_KIND)
            .with_crdt(schema::CType::LwwRegister.to_u8())
            .with_pieces(peer_pieces());
        let block = patch_adding_video(&peer, &created[0].version_id, added).await;
        let (cid, outcome) = merge(&peer, &block).await;

        assert_eq!(outcome, MergeOutcome::Merged);
        let synced = peer
            .db
            .get_collection_by_version_id_full(&cid.to_string())
            .await
            .unwrap()
            .expect("the synced version");
        assert_eq!(
            synced.schema().field_by_name("video").unwrap().pieces,
            Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 1024))
        );
    })
    .unwrap();
}
