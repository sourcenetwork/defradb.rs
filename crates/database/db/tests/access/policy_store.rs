//! The policy store: a policy as a chain of signed revisions, the fork rule
//! over them, and collections bound to their owner and policy.

use std::sync::Arc;

use acp::MemoryZanzibarStore;
use cid::Cid;
use crypto::PrivateKey as _;
use db::access::dac::revision::{policy_id, PolicyRevision, RevisionBody};
use db::access::signed::Signer;
use db::{DacPolicies, DB};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::RequestContext;
use storage::RegolithStore;

const FIRST: &str = r#"
name: shared
resources:
  - name: doc
    relations:
      - name: admin
        types: [actor]
    permissions:
      - name: read
        expr: admin
      - name: share
        expr: admin
      - name: decrypt
        expr: admin
      - name: finalize
      - name: update
      - name: delete
  - name: group
    relations:
      - name: admin
        types: [actor, doc->admin]
        manages: [member]
      - name: member
        types: [actor]
    permissions:
      - name: read
      - name: share
      - name: decrypt
      - name: finalize
      - name: update
      - name: delete
"#;

fn grown() -> String {
    FIRST.replace(
        "      - name: admin\n        types: [actor]\n    permissions:\n      - name: read\n        expr: admin\n      - name: share\n        expr: admin\n      - name: decrypt\n        expr: admin\n      - name: finalize\n",
        "      - name: admin\n        types: [actor]\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: admin + reader\n      - name: share\n        expr: admin + reader\n      - name: decrypt\n        expr: admin + reader\n      - name: finalize\n",
    )
}

fn reversed() -> String {
    FIRST
        .replace(
            "      - name: admin\n        types: [actor]\n    permissions:",
            "      - name: admin\n        types: [actor, group->member]\n    permissions:",
        )
        .replace("types: [actor, doc->admin]", "types: [actor]")
}

/// A secp256k1 key from `byte`, and the DID it signs as.
pub(crate) fn key(byte: u8) -> (SigningConfig, String) {
    let private = crypto::Secp256k1PrivateKey::from_bytes(&[byte; 32]).unwrap();
    let public = private.public_key();
    let config = SigningConfig {
        key_type: SigningKeyType::Secp256k1,
        private_key_bytes: vec![byte; 32],
        public_key_hex: public.to_hex_string(),
        public_key_bytes: public.raw().to_vec(),
        remote_signer: None,
        signing_authorization: None,
    };
    let did = public.did().unwrap();
    (config, did)
}

/// A request by the holder of key `byte`, carrying the key.
pub(crate) fn signed_by(byte: u8) -> RequestContext {
    let (config, did) = key(byte);
    RequestContext::default()
        .with_identity(Some(did))
        .with_signing(Some(config))
}

fn local_db() -> Arc<DB<RegolithStore>> {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    db.set_dac_policies(Arc::new(DacPolicies::local(Arc::new(
        MemoryZanzibarStore::new(),
    ))));
    Arc::new(db)
}

#[test]
fn a_policy_needs_a_key_to_sign_its_genesis() {
    workers::block_on(async {
        let db = local_db();
        let (_, did) = key(1);
        let error = db
            .add_dac_policy_as(&RequestContext::default().with_identity(Some(did.clone())), FIRST)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("a policy revision must be signed by its owner, but the node holds no key for {did} and has no identity of its own")
        );
    })
    .unwrap()
}

#[test]
fn the_policy_id_is_derived_from_the_signed_genesis_and_its_nonce() {
    workers::block_on(async {
        let db = local_db();
        let id = db
            .add_dac_policy_with_counter_as(&signed_by(1), FIRST, 7)
            .await
            .unwrap();
        let chain = db.policy_chain(&id).await.unwrap().unwrap();
        assert_eq!(chain.owner(), key(1).1);
        assert_eq!(policy_id(&chain.genesis, "7"), id);
        assert_eq!(chain.chain.in_force(), [chain.genesis]);
        assert!(db
            .get_dac_policy_as(&signed_by(1), &id)
            .await
            .unwrap()
            .is_some());

        let again = local_db();
        let same = again
            .add_dac_policy_with_counter_as(&signed_by(1), FIRST, 7)
            .await
            .unwrap();
        assert_eq!(same, id);
        let other = again
            .add_dac_policy_with_counter_as(&signed_by(2), FIRST, 7)
            .await
            .unwrap();
        assert_ne!(other, id);
    })
    .unwrap()
}

#[test]
fn a_revision_is_signed_by_the_owner_and_checked_against_its_history() {
    workers::block_on(async {
        let db = local_db();
        let id = db.add_dac_policy_as(&signed_by(1), FIRST).await.unwrap();
        let genesis = db
            .policy_chain(&id)
            .await
            .unwrap()
            .unwrap()
            .genesis
            .to_string();

        let stranger = db
            .publish_dac_policy_revision_as(&signed_by(2), &id, None, &grown())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            stranger.starts_with(&format!(
                "only the owner of policy {id} publishes its revisions"
            )),
            "{stranger}"
        );

        let reversing = db
            .publish_dac_policy_revision_as(&signed_by(1), &id, None, &reversed())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            reversing.contains(
                "together with the earlier revisions of the policy: management is not a hierarchy"
            ),
            "{reversing}"
        );

        let second = db
            .publish_dac_policy_revision_as(&signed_by(1), &id, None, &grown())
            .await
            .unwrap();
        assert_eq!(second.follows.as_deref(), Some(genesis.as_str()));
        assert_eq!(second.state, acp::RevisionState::Current);

        let unknown = db
            .publish_dac_policy_revision_as(&signed_by(1), "nope", None, &grown())
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(unknown, "policy nope is not held");
    })
    .unwrap()
}

#[test]
fn a_fork_keeps_both_sides_and_the_lowest_cid_is_in_force() {
    workers::block_on(async {
        let db = local_db();
        let id = db.add_dac_policy_as(&signed_by(1), FIRST).await.unwrap();
        let genesis = db
            .policy_chain(&id)
            .await
            .unwrap()
            .unwrap()
            .genesis
            .to_string();
        let viewer = grown()
            .replace("name: reader", "name: viewer")
            .replace("+ reader", "+ viewer");
        let a = db
            .publish_dac_policy_revision_as(&signed_by(1), &id, Some(&genesis), &grown())
            .await
            .unwrap();
        let b = db
            .publish_dac_policy_revision_as(&signed_by(1), &id, Some(&genesis), &viewer)
            .await
            .unwrap();
        let (a, b): (Cid, Cid) = (a.cid.parse().unwrap(), b.cid.parse().unwrap());
        let chain = db.policy_chain(&id).await.unwrap().unwrap();
        let (winner, loser) = if a < b { (a, b) } else { (b, a) };
        assert_eq!(chain.chain.current(), Some(&winner));
        assert!(chain.chain.void().contains(&loser));
        assert_eq!(chain.revisions.len(), 3);
        let after_loser = db
            .publish_dac_policy_revision_as(&signed_by(1), &id, Some(&loser.to_string()), &grown())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            after_loser.ends_with("lost a fork, and no revision may follow it"),
            "{after_loser}"
        );
    })
    .unwrap()
}

#[test]
fn a_tampered_revision_does_not_verify() {
    let (config, did) = key(3);
    let signer = Signer::from_config(config).unwrap();
    let revision = PolicyRevision::sign(RevisionBody::genesis(&did, "1", FIRST), &signer).unwrap();
    assert_eq!(revision.signer().unwrap(), did);
    let decoded = PolicyRevision::decode(&revision.encode().unwrap()).unwrap();
    assert_eq!(decoded, revision);
    let mut tampered = revision.clone();
    tampered.body.definition = grown();
    assert!(tampered.signer().is_err());
    assert!(RevisionBody::genesis(&did, "1", FIRST).is_well_formed());
}

#[test]
fn a_collection_is_bound_to_its_owner_and_its_versions_chain() {
    workers::block_on(async {
        let db = local_db();
        let owner = signed_by(1);
        let id = db.add_dac_policy_as(&owner, FIRST).await.unwrap();
        let sdl = format!(r#"type Users @policy(id: "{id}", resource: "doc") {{ name: String }}"#);
        let added = db.add_collection(&owner, &sdl).await.unwrap();
        let policy = added[0].policy.clone().unwrap();
        assert_eq!(policy.owner.as_deref(), Some(key(1).1.as_str()));
        let genesis = db.policy_chain(&id).await.unwrap().unwrap().genesis;
        assert_eq!(policy.revision, Some(genesis.to_string()));

        let lookup = db.policy_lookup(&id).await.unwrap().unwrap();
        let collection = &lookup.collections[&added[0].collection_id];
        assert_eq!(collection.owner, key(1).1);
        assert_eq!(collection.resource, "doc");
        assert_eq!(collection.start, 0);
        assert_eq!(lookup.versions.values().copied().collect::<Vec<_>>(), [0]);
        lookup.context().unwrap();

        let other = local_db();
        let other_id = other.add_dac_policy_as(&owner, FIRST).await.unwrap();
        assert_eq!(other_id, id);
        let by_another = other.add_collection(&signed_by(2), &sdl).await.unwrap();
        assert_ne!(by_another[0].collection_id, added[0].collection_id);

        let branchable = format!(
            r#"type Things @branchable @policy(id: "{id}", resource: "doc") {{ name: String }}"#
        );
        let refused = db
            .add_collection(&owner, &branchable)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("a branchable collection cannot have a policy for now"),
            "{refused}"
        );
    })
    .unwrap()
}

#[test]
fn a_later_version_is_signed_by_the_owner_and_follows_the_first() {
    workers::block_on(async {
        let db = local_db();
        let owner = signed_by(1);
        let id = db.add_dac_policy_as(&owner, FIRST).await.unwrap();
        db.add_collection(
            &owner,
            &format!(r#"type Users @policy(id: "{id}", resource: "doc") {{ name: String }}"#),
        )
        .await
        .unwrap();
        let patch =
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#;
        let refused = db
            .patch_collection(&signed_by(2), patch, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("only the owner of collection Users publishes its versions"),
            "{refused}"
        );
        db.patch_collection(&owner, patch, None).await.unwrap();
        let lookup = db.policy_lookup(&id).await.unwrap().unwrap();
        let chain = lookup.version_chains.values().next().unwrap();
        assert_eq!(chain.in_force().len(), 2);
        assert_eq!(
            lookup.versions.values().copied().collect::<Vec<_>>(),
            [0, 0]
        );
    })
    .unwrap()
}

/// A node that holds no key of its caller signs the caller's genesis with
/// its own: the caller owns the policy, the record shows the node signed it,
/// and only the caller publishes the next revision.
#[test]
fn the_node_attests_a_policy_for_a_caller_whose_key_it_does_not_hold() {
    workers::block_on(async {
        let node = identity::RawIdentity::from_bytes(crypto::KeyType::Secp256k1, &[9; 32]).unwrap();
        let db = DB::with_options(
            RegolithStore::in_memory().unwrap(),
            db::DbOptions::default().with_node_identity(node),
        )
        .unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::local(Arc::new(
            MemoryZanzibarStore::new(),
        ))));
        let db = Arc::new(db);
        let caller = |byte: u8| RequestContext::default().with_identity(Some(key(byte).1));
        let id = db.add_dac_policy_as(&caller(1), FIRST).await.unwrap();
        let chain = db.policy_chain(&id).await.unwrap().unwrap();
        assert_eq!(chain.owner(), key(1).1);
        let genesis = &chain.revisions[&chain.genesis];
        assert_eq!(genesis.signer().unwrap(), key(9).1, "the node signed it");
        assert_ne!(genesis.signer().unwrap(), genesis.body.owner);

        let refused = db
            .publish_dac_policy_revision_as(&caller(2), &id, None, &grown())
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains(&format!(
                "the owner is {}, but this revision is published by {}",
                key(1).1,
                key(2).1
            )),
            "{refused}"
        );
        db.publish_dac_policy_revision_as(&caller(1), &id, None, &grown())
            .await
            .unwrap();
    })
    .unwrap()
}

/// A genesis its owner signed away from any node is the same policy on every
/// node it is submitted to, again and again, and a peer takes it from a node
/// that holds it; one its owner did not sign is refused.
#[test]
fn a_signed_genesis_is_one_policy_wherever_it_is_submitted() {
    use db::access::dac::revision::{sign_genesis, DEFAULT_NONCE};
    workers::block_on(async {
        let owner = Signer::from_key_bytes(crypto::KeyType::Secp256k1, &[1; 32]).unwrap();
        assert_eq!(owner.did(), key(1).1);
        let signed = sign_genesis(&owner, DEFAULT_NONCE, FIRST).unwrap();
        let anyone = RequestContext::default();
        let (left, right) = (local_db(), local_db());
        let stored = left
            .add_signed_dac_policy_as(&anyone, &signed.record)
            .await
            .unwrap();
        assert_eq!(stored.policy_id, signed.policy_id);
        assert_eq!(stored.cid, signed.cid.to_string());
        assert_eq!(stored.owner, key(1).1);
        for _ in 0..2 {
            let again = right
                .add_signed_dac_policy_as(&signed_by(2), &signed.record)
                .await
                .unwrap();
            assert_eq!(again, stored);
        }
        let resigned = sign_genesis(&owner, DEFAULT_NONCE, FIRST).unwrap();
        assert_eq!(resigned.record, signed.record, "signing is deterministic");

        let peer = local_db();
        let bundle = left
            .policy_bundle(&signed.policy_id, &[])
            .await
            .unwrap()
            .unwrap();
        let received = peer.receive_policy_bundle(bundle).await.unwrap();
        assert_eq!(received.revisions_stored, vec![signed.cid]);
        assert!(received.rejected.is_empty(), "{:?}", received.rejected);

        let other = Signer::from_key_bytes(crypto::KeyType::Secp256k1, &[2; 32]).unwrap();
        let attested =
            PolicyRevision::sign(RevisionBody::genesis(&key(1).1, "", FIRST), &other).unwrap();
        let (cid, bytes) = attested.block().unwrap();
        let refused = left
            .add_signed_dac_policy_as(&anyone, &bytes)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains(&format!(
                "policy revision {cid} is refused: it names {} as its owner but is signed by {}",
                key(1).1,
                key(2).1
            )),
            "{refused}"
        );
        assert!(left
            .policy_chain(&policy_id(&cid, ""))
            .await
            .unwrap()
            .is_none());
    })
    .unwrap()
}

/// A collection's genesis states its owner and nobody signs it: two nodes
/// that define the same schema naming a developer whose key neither holds
/// define the same collection with the same first record. Naming the owner
/// gives the namer nothing: a later version needs the owner's own signature,
/// which a peer takes and refuses from anyone else.
#[test]
fn a_collection_naming_its_owner_is_the_same_collection_on_every_node() {
    use db::access::dac::revision::{sign_genesis, DEFAULT_NONCE};
    use db::access::exchange::PolicyBundle;
    use db::collection::identity::{CollectionVersionRecord, VersionBody};
    workers::block_on(async {
        let developer = Signer::from_key_bytes(crypto::KeyType::Secp256k1, &[7; 32]).unwrap();
        let policy = sign_genesis(&developer, DEFAULT_NONCE, FIRST).unwrap();
        let sdl = format!(
            r#"type Users @policy(id: "{}", resource: "doc", owner: "{}") {{ name: String }}"#,
            policy.policy_id,
            developer.did()
        );
        let (left, right) = (local_db(), local_db());
        let mut added = Vec::new();
        for (db, caller) in [(&left, 2), (&right, 3)] {
            db.add_signed_dac_policy_as(&RequestContext::default(), &policy.record)
                .await
                .unwrap();
            let collection = db.add_collection(&signed_by(caller), &sdl).await.unwrap();
            added.push(collection[0].clone());
        }
        assert_eq!(added[0].collection_id, added[1].collection_id);
        assert_eq!(added[0].version_id, added[1].version_id);
        assert_eq!(
            added[0].policy.as_ref().unwrap().owner.as_deref(),
            Some(developer.did())
        );
        let lookups = [
            left.policy_lookup(&policy.policy_id)
                .await
                .unwrap()
                .unwrap(),
            right
                .policy_lookup(&policy.policy_id)
                .await
                .unwrap()
                .unwrap(),
        ];
        let firsts: Vec<_> = lookups
            .iter()
            .map(|lookup| lookup.records.keys().copied().collect::<Vec<_>>())
            .collect();
        assert_eq!(firsts[0], firsts[1], "the genesis record is the same");
        assert_eq!(
            lookups[0].collections[&added[0].collection_id].owner,
            developer.did()
        );

        let patch =
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#;
        let refused = left
            .patch_collection(&signed_by(2), patch, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("only the owner of collection Users publishes its versions"),
            "{refused}"
        );

        let first = firsts[0][0];
        let later = |signer: &Signer| {
            let record = CollectionVersionRecord::sign(
                VersionBody {
                    collection: added[0].collection_id.clone(),
                    version: added[0].version_id.clone(),
                    policy: policy.policy_id.clone(),
                    resource: "doc".to_owned(),
                    revision: policy.cid,
                    follows: Some(first),
                    owner: developer.did().to_owned(),
                },
                signer,
            )
            .unwrap();
            record.block().unwrap()
        };
        let bundle = |bytes: Vec<u8>| PolicyBundle {
            policy_id: policy.policy_id.clone(),
            versions: vec![serde_bytes::ByteBuf::from(bytes)],
            ..PolicyBundle::default()
        };
        let mallory = Signer::from_key_bytes(crypto::KeyType::Secp256k1, &[8; 32]).unwrap();
        let (forged, forged_bytes) = later(&mallory);
        let received = right
            .receive_policy_bundle(bundle(forged_bytes))
            .await
            .unwrap();
        assert!(received.versions_stored.is_empty());
        assert!(
            received
                .rejected
                .iter()
                .any(|(cid, reason)| *cid == forged.to_string()
                    && reason.contains(&format!("is signed by {}", mallory.did()))),
            "{:?}",
            received.rejected
        );
        let (signed, signed_bytes) = later(&developer);
        let received = right
            .receive_policy_bundle(bundle(signed_bytes))
            .await
            .unwrap();
        assert_eq!(received.versions_stored, vec![signed]);
        assert!(received.rejected.is_empty(), "{:?}", received.rejected);
    })
    .unwrap()
}
