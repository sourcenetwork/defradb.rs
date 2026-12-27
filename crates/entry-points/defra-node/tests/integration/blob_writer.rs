//! A program that embeds the node streams a Blob value in and names it in a write.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_node::Node;
use identity::{Identity as _, RawIdentity};

fn caller() -> identity::Did {
    RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap())
        .unwrap()
        .did()
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.writer")]
fn a_written_value_is_its_writers_to_name() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Recording { title: String audio: Blob }")
            .await
            .unwrap();
        let value: Vec<u8> = (0..200 * 1024u32).map(|i| (i % 251) as u8).collect();
        let (writer, other) = (caller(), caller());

        let mut stream = node
            .with_identity(writer.clone())
            .write_blob("Recording", "audio")
            .await
            .unwrap();
        for chunk in value.chunks(70_000) {
            stream.write(chunk.to_vec()).await.unwrap();
        }
        let hash = stream.finish().await.unwrap().id.to_cid();
        let create = format!(
            r#"mutation {{ add_Recording(input: {{title: "talk", audio: {{hash: "{hash}", size: {}}}}}) {{ audio {{ bytes }} }} }}"#,
            value.len()
        );

        let refused = node.with_identity(other).execute(&create).await;
        assert_eq!(
            refused.errors[0].message,
            format!("value not held by this writer. Hash: {hash}")
        );
        let created = node.with_identity(writer).execute(&create).await;
        assert!(created.errors.is_empty(), "{:?}", created.errors);
        assert_eq!(
            created.data.unwrap()["add_Recording"][0]["audio"]["bytes"],
            STANDARD.encode(&value)
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}
