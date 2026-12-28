use crypto::{Key as _, PrivateKey as _};
use defra_core::signing::{SigningConfig, SigningKeyType};
use identity::Identity as _;
use serde_json::json;

use super::{EmbeddedSigner, Node};

fn identity() -> identity::RawIdentity {
    identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap()
}

fn signed_identity() -> (identity::RawIdentity, SigningConfig) {
    let private = crypto::generate_ed25519().unwrap();
    let public = private.public_key();
    let config = SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: private.raw_owned(),
        public_key_bytes: public.raw_owned(),
        public_key_hex: hex::encode(public.raw()),
        remote_signer: None,
        signing_authorization: None,
    };
    (
        identity::RawIdentity::from_private_key(private).unwrap(),
        config,
    )
}

/// A node administrator holding the DAC bypass and both relationship node
/// permissions changes a document's relationships only as its owner or a
/// manager would: on another identity's document it is refused with the
/// outsider's error, adding or deleting, through the embedder's route.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.no_node_admin")]
fn a_node_administrator_changes_no_relationship_it_neither_owns_nor_manages() {
    edge::testing::edge().block_on(async {
        let admin = identity();
        let (user, user_signing) = signed_identity();
        let agent = identity();
        let outsider = identity();
        let admin_did = admin.did().unwrap().to_string();
        let user_did = user.did().unwrap().to_string();
        let agent_did = agent.did().unwrap().to_string();
        let outsider_did = outsider.did().unwrap().to_string();
        let node = Node::builder().enable_signing().with_node_acp_owner(admin_did.clone()).build().await.unwrap();
        let node_did = node.node_identity_did().unwrap().to_owned();
        let as_admin = || node.with_identity(identity::Did::new(&admin_did).unwrap());
        for did in [&node_did, &user_did, &agent_did, &outsider_did] {
            for permission in [acp::nac::NodePermission::DocumentRead, acp::nac::NodePermission::DocumentUpdate,
                acp::nac::NodePermission::CollectionGet, acp::nac::NodePermission::DacRelationAdd,
                acp::nac::NodePermission::DacRelationDelete] {
                as_admin().add_nac_actor_relationship(permission.as_str(), did).await.unwrap();
            }
        }
        as_admin().add_nac_actor_relationship(acp::nac::NodePermission::DacBypass.as_str(), &node_did).await.unwrap();
        let policy = as_admin().create_dac_policy("name: Admin fixture\nresources:\n  - name: records\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: share\n        expr: reader\n      - name: decrypt\n        expr: reader\n      - name: finalize\n      - name: update\n      - name: delete\n").await.unwrap();
        as_admin().add_collection(&format!("type AdminRecord @policy(id: \"{policy}\", resource: \"records\") {{ name: String }}")).await.unwrap();
        let created = node.execute_request(EmbeddedSigner::from_config(user_signing).unwrap().attach(query::QueryRequest::new("mutation($input:AdminRecordMutationInputArg!) { create_AdminRecord(input:$input) {_docID} }")
            .with_variables(json!({"input":{"name":"foreign"}})).with_identity(Some(user.did().unwrap())))).await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc = created.data.unwrap()["create_AdminRecord"][0]["_docID"].as_str().unwrap().to_owned();

        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert!(!node.with_transaction(txn).acting_for(identity::Did::new(&user_did).unwrap()).add_dac_actor_relationship("AdminRecord", &doc, "reader", &agent_did).await.unwrap());
        node.with_transaction(txn).commit().await.unwrap();

        let refusal = |actor: String, delete: bool| {
            let node = &node;
            let doc = &doc;
            let target = if delete { agent_did.clone() } else { "*".to_owned() };
            async move {
                let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
                let acting = node.with_transaction(txn).acting_for(identity::Did::new(&actor).unwrap());
                let result = match delete {
                    true => acting.delete_dac_actor_relationship("AdminRecord", doc, "reader", &target).await,
                    false => acting.add_dac_actor_relationship("AdminRecord", doc, "reader", &target).await,
                };
                node.with_transaction(txn).discard().await.unwrap();
                result.expect_err("only the owner or a manager changes the relationship").to_string()
            }
        };
        for delete in [false, true] {
            let expected = refusal(outsider_did.clone(), delete).await;
            assert!(expected.contains("not document owner"), "{expected}");
            assert_eq!(refusal(admin_did.clone(), delete).await, expected);
            assert_eq!(refusal(node_did.clone(), delete).await, expected);
        }

        let agent_reads = node.execute_request(query::QueryRequest::new("{ AdminRecord {_docID} }").with_identity(Some(agent.did().unwrap()))).await;
        assert_eq!(agent_reads.data.unwrap()["AdminRecord"].as_array().unwrap().len(), 1);
        let outsider_reads = node.execute_request(query::QueryRequest::new("{ AdminRecord {_docID} }").with_identity(Some(outsider.did().unwrap()))).await;
        assert_eq!(outsider_reads.data.unwrap()["AdminRecord"].as_array().unwrap().len(), 0);
        node.shutdown().await.unwrap();
    }).unwrap();
}
