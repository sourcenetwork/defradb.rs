//! A program that embeds the node reads a Blob value from any place in it.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_node::{BlobSeekReader, Node};
use identity::{Did, Identity as _, RawIdentity};

pub(crate) const POLICY: &str = r#"
name: Recordings
resources:
  - name: recordings
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"#;

fn caller() -> Did {
    RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap())
        .unwrap()
        .did()
        .unwrap()
}

/// Varied bytes, so no two pieces of the value are the same.
fn value(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    })
    .take(len)
    .collect()
}

fn create(value: &[u8]) -> String {
    format!(
        r#"mutation {{ add_Recording(input: {{title: "talk", audio: "{}"}}) {{ _docID }} }}"#,
        STANDARD.encode(value)
    )
}

async fn read_whole(mut reader: BlobSeekReader) -> Vec<u8> {
    let mut read = Vec::new();
    loop {
        let next = reader.read(100_000).await.unwrap();
        if next.is_empty() {
            return read;
        }
        read.extend(next);
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn only_who_may_read_the_document_opens_a_reader() {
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
        let audio = value(200 * 1024);
        let created = node
            .with_identity(owner.clone())
            .execute_request(query::QueryRequest::new(create(&audio)))
            .await;
        assert!(created.errors.is_empty(), "{:?}", created.errors);
        let id = created.data.unwrap()["add_Recording"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        let mut reader = node
            .with_identity(owner)
            .read_blob("Recording", &id, "audio", None)
            .await
            .unwrap();
        assert_eq!(reader.size(), audio.len() as u64);
        reader.seek(150_000);
        assert!(reader.read(1000).await.unwrap() == audio[150_000..151_000]);
        reader.seek(0);
        assert!(read_whole(reader).await == audio);

        let stranger = node
            .with_identity(caller())
            .read_blob("Recording", &id, "audio", None)
            .await;
        let nobody = node.anonymous().read_blob("Recording", &id, "audio", None).await;
        for refused in [stranger, nobody] {
            let refused = refused.err().expect("a reader was opened").to_string();
            assert!(refused.contains("document not found"), "{refused}");
        }
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[cfg(feature = "p2p")]
#[test]
#[mantra_macros::req_test("defra.blob.partial.read_ahead")]
fn a_reader_streams_a_value_another_node_holds() {
    use crate::pinc_peers::{connect, pinc_config, replicate, wait_for_docs};

    workers::block_on(async {
        let holder = Node::builder()
            .with_pinc(pinc_config())
            .build()
            .await
            .unwrap();
        let reading = Node::builder()
            .with_pinc(pinc_config())
            .with_blob_read_ahead(16)
            .build()
            .await
            .unwrap();
        for node in [&holder, &reading] {
            node.add_collection("type Recording { title: String audio: Blob }")
                .await
                .unwrap();
        }
        connect(&reading, &holder).await.unwrap();
        replicate(&holder, &reading, &["Recording"]).await.unwrap();
        let audio = value(3 * 1024 * 1024);
        let created = holder.execute(&create(&audio)).await;
        assert!(created.errors.is_empty(), "{:?}", created.errors);
        let id = created.data.unwrap()["add_Recording"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        wait_for_docs(&reading, "Recording", &[&id]).await.unwrap();
        let local = "{ Recording { audio { local } } }";
        let before = reading.execute(local).await.data.unwrap();
        assert_eq!(before["Recording"][0]["audio"]["local"], false);

        let reader = reading
            .read_blob("Recording", &id, "audio", None)
            .await
            .unwrap();
        assert!(read_whole(reader).await == audio);

        let after = reading.execute(local).await.data.unwrap();
        assert_eq!(after["Recording"][0]["audio"]["local"], true);
        reading.shutdown().await.unwrap();
        holder.shutdown().await.unwrap();
    })
    .unwrap();
}
