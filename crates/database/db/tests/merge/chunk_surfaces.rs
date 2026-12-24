//! Read surfaces of merged chunks: what a peer's merge leaves for the
//! surfaces to show. Who is shown a chunk under a policy is in
//! `read::chunk_visibility`, on a node that judges the policy's log.

use crypto::{Key as _, PrivateKey as _};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::RequestContext;
use document::DocID;
use identity::Did;
use serde_json::Value;

use super::chunk_update_journal::{merge_chunk, node, owner, stranger, Node, BODY, CHUNKS};

pub(super) async fn add_article(node: &Node) -> String {
    add_article_with(node, owner(), BODY).await
}

pub(super) async fn add_article_with(node: &Node, author: Did, body: &str) -> String {
    let created = node
        .run(
            &format!(r#"mutation {{ add_Article(input: {{body: "{body}"}}) {{ _docID }} }}"#),
            Some(author),
        )
        .await;
    created["add_Article"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

pub(super) fn readers() -> [Option<Did>; 2] {
    [None, Some(stranger())]
}

fn signing() -> SigningConfig {
    let key = crypto::generate_ed25519().unwrap();
    let public = key.public_key();
    SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw().to_vec(),
        public_key_bytes: public.raw_owned(),
        public_key_hex: hex::encode(public.raw()),
        remote_signer: None,
        signing_authorization: None,
    }
}

pub(super) fn doc_ids(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["_docID"].as_str().unwrap().to_string())
        .collect()
}

pub(super) async fn chunks(node: &Node, reader: Option<Did>) -> Vec<String> {
    let data = node
        .run(&format!("{{ {CHUNKS} {{ _docID }} }}"), reader)
        .await;
    doc_ids(&data[CHUNKS])
}

pub(super) async fn commits(node: &Node, chunk_id: &str, reader: Option<Did>) -> usize {
    let data = node
        .run(
            &format!(r#"{{ _commits(docID: "{chunk_id}") {{ cid }} }}"#),
            reader,
        )
        .await;
    data["_commits"].as_array().unwrap().len()
}

async fn signed_bytes(node: &Node, cid: &cid::Cid, reader: Option<Did>) -> db::Result<()> {
    db::block::verify::authorized_signed_block_bytes_as(
        &RequestContext::default(),
        &node.db,
        node.acp.as_ref(),
        &cid.to_string(),
        &acp::Identity::from(reader),
    )
    .await
    .map(|_| ())
}

#[test]
fn a_chunk_block_whose_parent_has_not_arrived_is_not_served() {
    workers::block_on(async {
        let author = node().await;
        let peer = node().await;
        let missing = DocID::new_v0_from_seed("parent not merged yet").to_string();
        let (_, cid) = merge_chunk(&author, &peer, &missing, BODY, Some(&signing())).await;

        let denied = signed_bytes(&peer, &cid, Some(owner())).await.unwrap_err();
        assert!(
            denied.to_string().contains("parent is not known here"),
            "{denied}"
        );
    })
    .unwrap()
}
