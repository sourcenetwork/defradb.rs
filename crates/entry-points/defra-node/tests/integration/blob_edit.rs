//! A program that embeds the node changes a part of a Blob value.

use crate::blob_reader::POLICY;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use db::write::blob_writer::WrittenBlob;
use defra_core::{RequestContext, ValueId};
use defra_node::Node;
use identity::{Identity as _, RawIdentity};
use storage::corekv::{IterOptions, Iterator as _, Store as _};
use storage::stores::piece_keys::list_key;

fn caller() -> identity::Did {
    RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap())
        .unwrap()
        .did()
        .unwrap()
}

fn xorshift(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

async fn stored_pieces(node: &Node) -> usize {
    let txn = node.database().store().new_txn(true).await.unwrap();
    let options = IterOptions::new().with_prefix(storage::stores::piece_keys::piece_key(&[]));
    let mut pieces = txn.iterator(options).await.unwrap();
    let mut count = 0;
    while pieces.next().await.unwrap().is_some() {
        count += 1;
    }
    pieces.close().await.unwrap();
    count
}

/// Whether a stored piece holds `plain` as it is.
async fn a_piece_holds(node: &Node, plain: &[u8]) -> bool {
    let txn = node.database().store().new_txn(true).await.unwrap();
    let options = IterOptions::new().with_prefix(storage::stores::piece_keys::piece_key(&[]));
    let mut pieces = txn.iterator(options).await.unwrap();
    let mut held = false;
    while let Some(piece) = pieces.next().await.unwrap() {
        held |= piece.value.windows(plain.len()).any(|bytes| bytes == plain);
    }
    pieces.close().await.unwrap();
    held
}

async fn create_encrypted(node: &Node, who: &identity::Did, value: &[u8]) -> String {
    let gql = format!(
        r#"mutation {{ add_Recording(input: {{audio: "{}"}}, encrypt: true) {{ _docID }} }}"#,
        STANDARD.encode(value)
    );
    let response = node.with_identity(who.clone()).execute(&gql).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()["add_Recording"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn edited(
    node: &Node,
    who: &identity::Did,
    doc_id: &str,
    at: u64,
    resume: u64,
    new: &[u8],
) -> WrittenBlob {
    let mut edit = node
        .with_identity(who.clone())
        .edit_blob("Recording", doc_id, "audio", None, at, resume)
        .await
        .unwrap();
    for chunk in new.chunks(30000) {
        edit.write(chunk.to_vec()).await.unwrap();
    }
    edit.finish().await.unwrap()
}

async fn updated_value(node: &Node, who: &identity::Did, doc_id: &str, id: &ValueId) -> Vec<u8> {
    let hash = id.to_cid().to_string();
    let gql = format!(
        r#"mutation {{ update_Recording(docID: "{doc_id}", input: {{audio: {{hash: "{hash}", size: {}}}}}) {{ audio {{ hash size }} }} }}"#,
        id.size()
    );
    let response = node.with_identity(who.clone()).execute(&gql).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);

    read_whole(node, who, doc_id, None).await
}

async fn read_whole(
    node: &Node,
    who: &identity::Did,
    doc_id: &str,
    version: Option<&str>,
) -> Vec<u8> {
    let mut reader = node
        .with_identity(who.clone())
        .read_blob("Recording", doc_id, "audio", version)
        .await
        .unwrap();
    let mut value = Vec::new();
    loop {
        let chunk = reader.read(1024 * 1024).await.unwrap();
        if chunk.is_empty() {
            return value;
        }
        value.extend_from_slice(&chunk);
    }
}

async fn create(node: &Node, who: &identity::Did, title: &str, value: &[u8]) -> String {
    let gql = format!(
        r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{}"}}) {{ _docID }} }}"#,
        STANDARD.encode(value)
    );
    let response = node.with_identity(who.clone()).execute(&gql).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()["add_Recording"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn a_write_in_the_middle_an_append_and_a_cut_give_the_new_value() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let size: usize = 400 * 1024;
        let value = xorshift(1, size);
        let cases: Vec<(u64, u64, Vec<u8>)> = vec![
            (150000, 155000, xorshift(2, 5000)),
            (size as u64, size as u64, xorshift(3, 70000)),
            (250000, size as u64, Vec::new()),
            (100, 100, xorshift(4, 20)),
            (0, size as u64, Vec::new()),
        ];

        for (i, (at, resume, new)) in cases.iter().enumerate() {
            let doc_id = create(&node, &who, &format!("edit-{i}"), &value).await;
            let mut expected = Vec::new();
            expected.extend_from_slice(&value[..*at as usize]);
            expected.extend_from_slice(new);
            expected.extend_from_slice(&value[*resume as usize..]);

            let written = edited(&node, &who, &doc_id, *at, *resume, new).await;
            assert_eq!(written.id, ValueId::of(&expected));

            let got = updated_value(&node, &who, &doc_id, &written.id).await;
            assert_eq!(got, expected);
        }

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_stores_only_the_pieces_around_the_change() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(5, 3 * 1024 * 1024);
        let doc_id = create(&node, &who, "large", &value).await;

        let before = stored_pieces(&node).await;
        let at = (value.len() / 2) as u64;
        edited(&node, &who, &doc_id, at, at + 100, &xorshift(6, 100)).await;
        let after = stored_pieces(&node).await;
        assert!((1..8).contains(&(after - before)), "{before} -> {after}");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_leaves_the_old_value_to_the_version_that_names_it() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(7, 100000);
        let doc_id = create(&node, &who, "versions", &value).await;

        let response = node
            .with_identity(who.clone())
            .execute("query { Recording { _version { cid } } }")
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let cid = response.data.unwrap()["Recording"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .to_string();

        let at = 50000;
        let written = edited(&node, &who, &doc_id, at, at, &xorshift(8, 100)).await;
        let got = updated_value(&node, &who, &doc_id, &written.id).await;
        assert_eq!(got.len(), value.len() + 100);

        assert_eq!(read_whole(&node, &who, &doc_id, Some(&cid)).await, value);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_of_a_named_version_starts_from_its_value() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(17, 100000);
        let doc_id = create(&node, &who, "versions", &value).await;
        let response = node
            .with_identity(who.clone())
            .execute("query { Recording { _version { cid } } }")
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let cid = response.data.unwrap()["Recording"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .to_string();
        let cut = edited(&node, &who, &doc_id, 10, 100000, &[]).await;
        assert_eq!(
            updated_value(&node, &who, &doc_id, &cut.id).await,
            value[..10]
        );

        let mut edit = node
            .with_identity(who.clone())
            .edit_blob("Recording", &doc_id, "audio", Some(&cid), 50000, 60000)
            .await
            .unwrap();
        edit.write(b"new".to_vec()).await.unwrap();
        let written = edit.finish().await.unwrap();

        let expected = [&value[..50000], b"new", &value[60000..]].concat();
        assert_eq!(written.id, ValueId::of(&expected));

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_of_an_encrypted_value_stores_no_plain_bytes() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        // The second value is small enough to sit in its document.
        for (size, at, resume) in [(200000, 100000, 101000), (1000, 600, 700)] {
            let value = xorshift(20 + size as u64, size);
            let doc_id = create_encrypted(&node, &who, &value).await;
            let new = xorshift(21 + size as u64, 100000);

            let written = edited(&node, &who, &doc_id, at, resume, &new).await;

            let expected = [&value[..at as usize], &new, &value[resume as usize..]].concat();
            assert_eq!(written.id, ValueId::of(&expected));
            let plain = [
                &value[..64],
                &new[..64],
                &new[70000..70064],
                &value[size - 64..],
            ];
            for bytes in plain {
                assert!(!a_piece_holds(&node, bytes).await, "size {size}");
            }
            let got = updated_value(&node, &who, &doc_id, &written.id).await;
            assert!(got == expected, "size {size}");
            for bytes in plain {
                assert!(!a_piece_holds(&node, bytes).await, "size {size}, named");
            }
        }

        // The same search finds the bytes of a value nobody encrypted.
        let value = xorshift(22, 200000);
        let doc_id = create(&node, &who, "clear", &value).await;
        edited(&node, &who, &doc_id, 0, 1000, &[]).await;
        assert!(a_piece_holds(&node, &value[2000..2064]).await);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn the_value_of_an_encrypted_edit_may_be_named_anywhere() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(23, 200000);
        let doc_id = create_encrypted(&node, &who, &value).await;
        let clear = create(&node, &who, "clear", b"old").await;

        // Whole, short enough for its document, and of no bytes.
        for resume in [0, 199000, 200000] {
            let written = edited(&node, &who, &doc_id, 0, resume, &[]).await;
            let got = updated_value(&node, &who, &clear, &written.id).await;
            assert!(got == value[resume as usize..], "from {resume}");
        }

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

async fn upload_records(node: &Node) -> usize {
    let txn = node.database().store().new_txn(true).await.unwrap();
    let prefix = storage::namespace::Namespace::Systemstore.prefix_key(b"/blob/upload/");
    let mut records = txn
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut count = 0;
    while records.next().await.unwrap().is_some() {
        count += 1;
    }
    records.close().await.unwrap();
    count
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn the_value_of_an_encrypted_edit_may_be_named_again_after_a_sweep() {
    workers::block_on(async {
        for stopped_half_way in [false, true] {
            let node = Node::builder().build().await.unwrap();
            node.add_collection("type Recording { title: String audio: Blob }")
                .await
                .unwrap();
            let who = caller();
            let value = xorshift(31, 200000);
            let doc_id = create_encrypted(&node, &who, &value).await;
            let written = edited(&node, &who, &doc_id, 0, 1000, &[]).await;
            let named = updated_value(&node, &who, &doc_id, &written.id).await;
            assert!(named == value[1000..]);

            if stopped_half_way {
                // The list goes before the record that names it.
                let list = list_key(&written.root.to_cid().to_bytes());
                let txn = node.database().store().new_txn(false).await.unwrap();
                txn.delete_shared(&list).await.unwrap();
                txn.commit().await.unwrap();
                assert_eq!(upload_records(&node).await, 1);
            } else {
                node.database()
                    .sweep_pieces_as(&RequestContext::ambient())
                    .await
                    .unwrap();
                assert_eq!(upload_records(&node).await, 0);
            }

            let other = create(&node, &who, "other", b"old").await;
            let named = updated_value(&node, &who, &other, &written.id).await;
            assert!(named == value[1000..], "half way: {stopped_half_way}");

            node.shutdown().await.unwrap();
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_of_an_encrypted_value_reads_back() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(9, 200000);
        let doc_id = create_encrypted(&node, &who, &value).await;

        let at = 100000;
        let new = xorshift(10, 250);
        let written = edited(&node, &who, &doc_id, at, at + 1000, &new).await;
        let mut expected = Vec::new();
        expected.extend_from_slice(&value[..at as usize]);
        expected.extend_from_slice(&new);
        expected.extend_from_slice(&value[at as usize + 1000..]);
        assert_eq!(written.id, ValueId::of(&expected));

        let got = updated_value(&node, &who, &doc_id, &written.id).await;
        assert_eq!(got, expected);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_grows_a_small_value_past_the_inline_limit() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(11, 1000);
        let doc_id = create(&node, &who, "small", &value).await;

        let size = value.len() as u64;
        let new = xorshift(12, 100000);
        let written = edited(&node, &who, &doc_id, size, size, &new).await;
        let mut expected = value.clone();
        expected.extend_from_slice(&new);
        assert_eq!(written.id, ValueId::of(&expected));

        let got = updated_value(&node, &who, &doc_id, &written.id).await;
        assert_eq!(got, expected);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_outside_the_value_is_refused() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let who = caller();
        let value = xorshift(13, 4096);
        let doc_id = create(&node, &who, "bounds", &value).await;
        let size = value.len();

        let err = node
            .with_identity(who.clone())
            .edit_blob("Recording", &doc_id, "audio", None, 10, 5)
            .await
            .err()
            .expect("edit outside the value must be refused");
        assert!(
            err.to_string().contains(&format!(
                "blob edit out of bounds: bytes 10 to 5 of a value of {size}"
            )),
            "{err}"
        );

        let err = node
            .with_identity(who.clone())
            .edit_blob(
                "Recording",
                &doc_id,
                "audio",
                None,
                size as u64,
                size as u64 + 1,
            )
            .await
            .err()
            .expect("edit outside the value must be refused");
        assert!(
            err.to_string().contains(&format!(
                "blob edit out of bounds: bytes {size} to {} of a value of {size}",
                size + 1
            )),
            "{err}"
        );

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn only_who_may_read_the_document_edits_its_value() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let owner = caller();
        let policy = node
            .with_identity(owner.clone())
            .add_dac_policy(POLICY, None)
            .await
            .unwrap();
        node.with_identity(owner.clone())
            .add_collection(&format!(
                "type Recording @policy(id: \"{policy}\", resource: \"recordings\") {{ title: String audio: Blob }}"
            ))
            .await
            .unwrap();
        let value = xorshift(18, 100_000);
        let response = node
            .with_identity(owner.clone())
            .execute_request(query::QueryRequest::new(format!(
                r#"mutation {{ add_Recording(input: {{title: "talk", audio: "{}"}}) {{ _docID }} }}"#,
                STANDARD.encode(&value)
            )))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let doc_id = response.data.unwrap()["add_Recording"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        let cut = edited(&node, &owner, &doc_id, 10, 100_000, &[]).await;
        assert_eq!(cut.id, ValueId::of(&value[..10]));

        let stranger = node
            .with_identity(caller())
            .edit_blob("Recording", &doc_id, "audio", None, 0, 10)
            .await;
        let nobody = node
            .anonymous()
            .edit_blob("Recording", &doc_id, "audio", None, 0, 10)
            .await;
        for refused in [stranger, nobody] {
            let refused = refused.err().expect("an edit was opened").to_string();
            assert!(refused.contains("document not found"), "{refused}");
        }
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn who_may_not_write_documents_edits_nothing() {
    workers::block_on(async {
        let (owner, reader) = (caller(), caller());
        let node = Node::builder()
            .with_node_acp_owner(owner.to_string())
            .build()
            .await
            .unwrap();
        node.with_identity(owner.clone())
            .add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        for permission in [
            acp::nac::NodePermission::DocumentRead,
            acp::nac::NodePermission::CollectionGet,
        ] {
            node.with_identity(owner.clone())
                .add_nac_actor_relationship(permission.as_str(), reader.as_ref())
                .await
                .unwrap();
        }
        let doc_id = create(&node, &owner, "talk", &xorshift(19, 100_000)).await;

        node.with_identity(reader.clone())
            .read_blob("Recording", &doc_id, "audio", None)
            .await
            .expect("a reader opens");
        let refused = node
            .with_identity(reader)
            .edit_blob("Recording", &doc_id, "audio", None, 0, 10)
            .await
            .err()
            .expect("an edit was opened")
            .to_string();
        assert!(
            refused.contains("not authorized to perform operation")
                && refused.contains("Permission: update-document"),
            "{refused}"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}
