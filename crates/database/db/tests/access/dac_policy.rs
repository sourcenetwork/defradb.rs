//! DAC policies through the core: `DB::add_dac_policy_as` and its readers,
//! the one path every edge calls, with Go's checks, order and texts.

use std::sync::Arc;

use acp::policy_yaml::{build_policy, parse_policy_yaml};
use acp::{
    LightClientStatus, MemoryZanzibarStore, PersistentZanzibarStore, Policy, PolicyNonce,
    RemotePolicies, ZanzibarStore,
};
use db::{DacPolicies, DacPolicyError, NacConfig, NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use regolith::sync::Atom;
use storage::RegolithStore;

const POLICY: &str = r#"
name: Sensitive Rows
resources:
  - name: users
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"#;
const OWNER_DID: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER_DID: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

fn acting(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

fn local_db() -> (DB, Arc<MemoryZanzibarStore>) {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    let store = Arc::new(MemoryZanzibarStore::new());
    db.set_dac_policies(Arc::new(DacPolicies::local(store.clone())));
    (db, store)
}

/// A remote ACP that creates every policy under one ID and remembers who
/// asked, with which nonce.
#[derive(Default)]
struct Remote {
    creators: Atom<Vec<String>>,
    nonces: Atom<Vec<Option<PolicyNonce>>>,
    get_calls: Atom<usize>,
    unavailable: bool,
    /// The body a lookup answers with, when it answers with one.
    served: Option<Policy>,
    /// A body another caller stores before this lookup's copy is kept.
    winner: Option<(Arc<PersistentZanzibarStore>, Policy)>,
}

#[async_trait::async_trait]
impl RemotePolicies for Remote {
    async fn add_policy(
        &self,
        creator: &str,
        _policy: &str,
        nonce: Option<PolicyNonce>,
    ) -> acp::Result<String> {
        if self.unavailable {
            return Err(acp::Error::PolicyLookup("provider offline".to_owned()));
        }
        let mut creators = self.creators.load_clone();
        creators.push(creator.to_owned());
        self.creators.store(creators);
        let mut nonces = self.nonces.load_clone();
        nonces.push(nonce);
        self.nonces.store(nonces);
        Ok("remote-policy".to_owned())
    }

    async fn get_policy(&self, _policy_id: &str) -> acp::Result<Option<Policy>> {
        if self.unavailable {
            return Err(acp::Error::PolicyLookup("provider offline".to_owned()));
        }
        self.get_calls.store(self.get_calls.load_clone() + 1);
        if let Some((store, winner)) = &self.winner {
            store.store_policy(winner).await?;
        }
        Ok(self.served.clone())
    }

    fn light_client_status(&self) -> acp::Result<LightClientStatus> {
        if self.unavailable {
            return Err(acp::Error::PolicyLookup("provider offline".to_owned()));
        }
        Ok(LightClientStatus {
            height: 7,
            ..Default::default()
        })
    }
}

fn remote_db() -> (DB, Arc<Remote>, Arc<MemoryZanzibarStore>) {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    let remote = Arc::new(Remote::default());
    let mirror = Arc::new(MemoryZanzibarStore::new());
    db.set_dac_policies(Arc::new(DacPolicies::remote(
        remote.clone(),
        mirror.clone(),
    )));
    (db, remote, mirror)
}

/// vera.rs derives a policy's ID from its definition, creator and nonce, so
/// a counter names none of its policies: the request is refused before the
/// remote ACP is asked, and nothing is kept.
#[test]
fn a_counter_names_no_policy_on_a_remote_acp() {
    workers::block_on(async {
        let (db, remote, mirror) = remote_db();
        let err = db
            .add_dac_policy_with_counter_as(&acting(OWNER_DID), POLICY, 1)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, db::Error::DacPolicy(source)
                if matches!(source.as_ref(), DacPolicyError::CounterNeedsLocalAcp)),
            "{err}"
        );
        assert!(remote.creators.load_clone().is_empty());
        assert!(mirror.list_policies().await.unwrap().is_empty());
    })
    .unwrap()
}

/// The caller's nonce reaches the remote ACP, which derives the ID from it,
/// and the policy it names is kept locally.
#[test]
fn a_callers_nonce_reaches_the_remote_acp_and_its_policy_is_kept() {
    workers::block_on(async {
        let (db, remote, mirror) = remote_db();
        let nonce = PolicyNonce([7; 32]);
        let id = db
            .add_dac_policy_with_nonce_as(&acting(OWNER_DID), POLICY, nonce)
            .await
            .unwrap();
        assert_eq!(id, "remote-policy");
        assert_eq!(remote.nonces.load_clone(), vec![Some(nonce)]);
        assert_eq!(remote.creators.load_clone(), vec![OWNER_DID.to_owned()]);
        assert!(mirror.get_policy(&id).await.unwrap().is_some());
    })
    .unwrap()
}

/// A local ACP numbers its policies, as Go's does: a nonce cannot make its
/// ID, so the request is refused rather than given an ID made another way.
#[test]
fn a_nonce_is_refused_by_a_local_acp() {
    workers::block_on(async {
        let (db, store) = local_db();
        let err = db
            .add_dac_policy_with_nonce_as(&acting(OWNER_DID), POLICY, PolicyNonce([7; 32]))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, db::Error::DacPolicy(source)
                if matches!(source.as_ref(), DacPolicyError::NonceNeedsRemoteAcp)),
            "{err}"
        );
        assert!(store.list_policies().await.unwrap().is_empty());
    })
    .unwrap()
}

/// Go's order still holds for a request with a nonce: the policy is checked
/// before the nonce is.
#[test]
fn an_invalid_policy_with_a_nonce_is_refused_for_the_policy() {
    workers::block_on(async {
        let (db, _) = local_db();
        let err = db
            .add_dac_policy_with_nonce_as(
                &acting(OWNER_DID),
                "resources:\n  - name: users\n",
                PolicyNonce::default(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("name required"), "{err}");
    })
    .unwrap()
}

#[test]
fn a_node_without_acp_refuses_with_gos_text() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let err = db
            .add_dac_policy_as(&acting(OWNER_DID), POLICY)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "operation requires ACP, but ACP not available"
        );
    })
    .unwrap()
}

#[test]
fn an_invalid_policy_carries_gos_wrapper_and_the_reason() {
    workers::block_on(async {
        let (db, _) = local_db();
        let err = db
            .add_dac_policy_as(&acting(OWNER_DID), "resources:\n  - name: users\n")
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(
            message.starts_with("failed to add policy with acp: ")
                && message.contains("name required")
                && message.ends_with(&format!("Type: Local DAC, CreatorID: {OWNER_DID}")),
            "{message}"
        );
    })
    .unwrap()
}

#[test]
fn node_access_is_checked_before_the_creator() {
    workers::block_on(async {
        let (db, _) = local_db();
        let manager = Arc::new(NacManager::new(
            Arc::new(MemoryZanzibarStore::new()),
            NacConfig::new().with_enabled().with_dev_mode(),
        ));
        manager
            .initialize(Some(&Did::new(OWNER_DID).unwrap()))
            .await
            .unwrap();
        db.set_nac_manager(manager);

        for context in [RequestContext::default(), acting(STRANGER_DID)] {
            let err = db.add_dac_policy_as(&context, POLICY).await.unwrap_err();
            assert!(matches!(err, db::Error::NotAuthorized { .. }), "{err}");
        }
        db.add_dac_policy_as(&acting(OWNER_DID), POLICY)
            .await
            .expect("the owner may add policies");
    })
    .unwrap()
}

#[test]
fn an_added_policy_is_read_back_and_guards_a_collection() {
    workers::block_on(async {
        let (db, _) = local_db();
        let context = acting(OWNER_DID);
        let id = db.add_dac_policy_as(&context, POLICY).await.unwrap();

        let stored = db.get_dac_policy_as(&context, &id).await.unwrap().unwrap();
        assert_eq!(stored.name, "Sensitive Rows");
        assert_eq!(stored.author.as_deref(), Some(OWNER_DID));
        let listed = db.list_dac_policies_as(&context).await.unwrap();
        assert!(listed.iter().any(|policy| policy.id == id));
        assert!(db
            .get_dac_policy_as(&context, "missing")
            .await
            .unwrap()
            .is_none());

        db.validate_resource_interface(&id, "users").await.unwrap();
        let err = db
            .validate_resource_interface(&id, "orders")
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("resource does not exist on the specified policy"),
            "{err}"
        );
    })
    .unwrap()
}

#[test]
fn a_local_node_has_no_light_client() {
    workers::block_on(async {
        let (db, _) = local_db();
        let err = db
            .acp_light_client_status_as(&acting(OWNER_DID))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, db::Error::DacPolicy(source)
            if matches!(source.as_ref(), DacPolicyError::NoLightClient)),
            "{err}"
        );
    })
    .unwrap()
}

#[test]
fn assignment_reads_require_the_subject_and_do_not_treat_unsupported_as_empty() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::remote(
            Arc::new(Remote::default()),
            Arc::new(MemoryZanzibarStore::new()),
        )));
        let query = acp::AssignmentQuery {
            policy: "policy".into(),
            resource: "document".into(),
            relation: "reader".into(),
            subject: "did:key:other".into(),
            issuer: OWNER_DID.into(),
            not_before: None,
        };
        let error = db
            .certified_assignments_as(&acting(OWNER_DID), &query)
            .await
            .unwrap_err();
        assert!(matches!(error, db::Error::DacPolicy(source) if matches!(*source, DacPolicyError::AssignmentSubject)));
        let query = acp::AssignmentQuery {
            subject: OWNER_DID.into(),
            ..query
        };
        let error = db
            .certified_assignments_as(&acting(OWNER_DID), &query)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            db::Error::DacPolicy(source) if matches!(*source, DacPolicyError::Assignments(acp::AssignmentReadError::Unsupported))
        ));
    })
    .unwrap();
}

#[test]
fn a_remote_policy_gets_the_caller_as_creator_and_a_local_copy() {
    workers::block_on(async {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let remote = Arc::new(Remote::default());
        let mirror = Arc::new(MemoryZanzibarStore::new());
        db.set_dac_policies(Arc::new(DacPolicies::remote(
            remote.clone(),
            mirror.clone(),
        )));
        let context = acting(OWNER_DID);

        let id = db.add_dac_policy_as(&context, POLICY).await.unwrap();
        assert_eq!(id, "remote-policy");
        assert_eq!(remote.creators.load_clone(), vec![OWNER_DID.to_owned()]);
        assert_eq!(
            remote.nonces.load_clone(),
            vec![None],
            "without a nonce the remote ACP draws its own"
        );
        let kept = mirror.get_policy(&id).await.unwrap().expect("a local copy");
        assert_eq!(kept.name, "Sensitive Rows");
        assert_eq!(kept.author.as_deref(), Some(OWNER_DID));
        db.validate_resource_interface(&id, "users").await.unwrap();

        let status = db.acp_light_client_status_as(&context).await.unwrap();
        assert_eq!(status.height, 7);
    })
    .unwrap()
}

#[test]
fn a_remote_policy_failure_keeps_its_cause_and_go_context() {
    workers::block_on(async {
        let policies = DacPolicies::remote(
            Arc::new(Remote {
                unavailable: true,
                ..Remote::default()
            }),
            Arc::new(MemoryZanzibarStore::new()),
        );
        let error = policies.get("unavailable-policy").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "policy validation failed with acp: provider offline. PolicyID: unavailable-policy"
        );
        let db::Error::DacPolicy(error) = error else {
            panic!("the database keeps the policy refusal")
        };
        let DacPolicyError::Lookup {
            source: db::DacPolicyCause::Acp(source),
            policy_id,
        } = *error
        else {
            panic!("the lookup retains the ACP cause")
        };
        assert_eq!(policy_id, "unavailable-policy");
        assert!(
            matches!(*source, acp::Error::PolicyLookup(message) if message == "provider offline")
        );
    })
    .unwrap();
}

/// A node stores the policy it adds with its author, and a body it stored
/// before that field existed keeps the bytes it has: re-adding it with the
/// same counter succeeds, as it must for a host that registers its schema
/// again on every start.
#[test]
fn re_adding_a_policy_keeps_the_body_the_node_already_holds() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = DB::from_arc(store.clone()).unwrap();
        let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store));
        db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
        let context = acting(OWNER_DID);

        let first = db
            .add_dac_policy_with_counter_as(&context, POLICY, 1)
            .await
            .unwrap();
        let stored = zanzibar.get_policy(&first).await.unwrap().expect("stored");
        assert_eq!(stored.author.as_deref(), Some(OWNER_DID));
        let again = db
            .add_dac_policy_with_counter_as(&context, POLICY, 1)
            .await
            .unwrap();
        assert_eq!(again, first);
    })
    .unwrap();
}

/// A body stored with no author, as every node upgraded to this field's
/// node holds, re-adds under the same counter and keeps its author: the
/// node never rewrites a body it holds.
#[test]
fn a_policy_stored_without_an_author_re_adds_unchanged() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let parsed = parse_policy_yaml(POLICY).unwrap();
        let legacy = build_policy(&parsed, 1).unwrap();
        assert_eq!(legacy.author, None);
        zanzibar.store_policy(&legacy).await.unwrap();

        let db = DB::from_arc(store).unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
        let context = acting(OWNER_DID);
        let added = db
            .add_dac_policy_with_counter_as(&context, POLICY, 1)
            .await
            .unwrap();
        assert_eq!(added, legacy.id);
        assert_eq!(
            zanzibar.get_policy(&added).await.unwrap().unwrap().author,
            None,
            "the held body keeps its bytes"
        );
    })
    .unwrap();
}

/// A policy the node fetched from a remote ACP is kept with no author, and
/// adding it again under the same nonce writes the body it holds unchanged.
#[test]
fn a_fetched_policy_re_adds_under_its_nonce_unchanged() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = Arc::new(Remote::default());
        let mirror = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        // What `DacPolicies::get` keeps after asking the remote ACP.
        let parsed = parse_policy_yaml(POLICY).unwrap();
        let mut fetched = build_policy(&parsed, 1).unwrap();
        fetched.id = "remote-policy".to_owned();
        assert_eq!(fetched.author, None);
        mirror.store_policy(&fetched).await.unwrap();

        let db = DB::from_arc(store).unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::remote(remote, mirror.clone())));
        let context = acting(OWNER_DID);
        let nonce = PolicyNonce([3; 32]);
        let added = db
            .add_dac_policy_with_nonce_as(&context, POLICY, nonce)
            .await
            .unwrap();
        assert_eq!(added, "remote-policy");
        assert_eq!(
            mirror.get_policy(&added).await.unwrap().unwrap().author,
            None,
            "the held body keeps its bytes"
        );
    })
    .unwrap();
}

/// A second identity that adds a policy the node already holds under the
/// same ID, having stored it as the first identity did, succeeds and leaves
/// the first identity its author.
#[test]
fn a_second_identity_adding_a_held_policy_keeps_the_first_author() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let parsed = parse_policy_yaml(POLICY).unwrap();
        let mut first = build_policy(&parsed, 1).unwrap();
        first.author = Some(OWNER_DID.to_owned());
        zanzibar.store_policy(&first).await.unwrap();

        let db = DB::from_arc(store).unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
        let context = acting(STRANGER_DID);
        let added = db
            .add_dac_policy_with_counter_as(&context, POLICY, 1)
            .await
            .unwrap();
        assert_eq!(added, first.id);
        let held = zanzibar.get_policy(&added).await.unwrap().expect("stored");
        assert_eq!(
            held.author.as_deref(),
            Some(OWNER_DID),
            "the first identity keeps the policy"
        );
    })
    .unwrap();
}

/// A lookup that fetches a body the remote ACP holds without an author, when
/// another caller stored an authored body under the same ID before the copy
/// is kept, keeps the held body: the returned copy and the stored copy both
/// carry the first author.
#[test]
fn a_fetched_copy_keeps_the_author_the_node_recorded() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let parsed = parse_policy_yaml(POLICY).unwrap();
        let mut fetched = build_policy(&parsed, 1).unwrap();
        fetched.id = "remote-policy".to_owned();
        assert_eq!(fetched.author, None);
        let mut winner = fetched.clone();
        winner.author = Some(OWNER_DID.to_owned());
        let remote = Arc::new(Remote {
            served: Some(fetched),
            winner: Some((zanzibar.clone(), winner)),
            ..Default::default()
        });
        let db = DB::from_arc(store).unwrap();
        db.set_dac_policies(Arc::new(DacPolicies::remote(
            remote.clone(),
            zanzibar.clone(),
        )));

        let policies = db.dac_policies().unwrap();
        let got = policies
            .get("remote-policy")
            .await
            .unwrap()
            .expect("the fetched copy is kept");
        assert_eq!(remote.get_calls.load_clone(), 1, "the remote lookup ran");
        assert_eq!(
            got.author.as_deref(),
            Some(OWNER_DID),
            "the returned copy keeps the held author"
        );
        assert_eq!(
            zanzibar
                .get_policy("remote-policy")
                .await
                .unwrap()
                .unwrap()
                .author
                .as_deref(),
            Some(OWNER_DID),
            "the stored copy keeps the held author"
        );
    })
    .unwrap();
}

/// A policy only the remote ACP holds binds to a collection through a patch:
/// it is fetched and kept before the patch's transaction, so the transaction
/// reads it where it commits and writes no copy of its own.
#[test]
fn a_patch_binds_a_policy_only_the_remote_acp_holds() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mirror = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let mut served = build_policy(&parse_policy_yaml(POLICY).unwrap(), 1).unwrap();
        served.id = "remote-policy".to_owned();
        let remote = Arc::new(Remote {
            served: Some(served),
            ..Default::default()
        });
        // No retry: a read of the policy that is not made before the
        // transaction conflicts the patch's commit, and a retry would hide it.
        let db = Arc::new(
            DB::open_from_arc_with_options(store, db::DbOptions::new().with_max_txn_retries(0))
                .await
                .unwrap(),
        );
        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(mirror.clone())));
        db.set_dac_policies(Arc::new(DacPolicies::remote(remote.clone(), mirror.clone())));
        let context = acting(OWNER_DID);
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();

        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"remote-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .as_ref()
                .map(|policy| policy.id.as_str()),
            Some("remote-policy")
        );
        assert!(mirror.get_policy("remote-policy").await.unwrap().is_some());
        assert_eq!(remote.get_calls.load_clone(), 1, "asked once, outside the transaction");
    })
    .unwrap();
}

/// An explicit transaction asks no remote ACP, so it cannot bind a policy only
/// the remote ACP holds: it is refused rather than bound under a body the node
/// never held, which registering documents would write as a default policy.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_explicit_patch_refuses_a_policy_only_the_remote_acp_holds() {
    use query::txn::TransactionRegistry;
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mirror = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let mut served = build_policy(&parse_policy_yaml(POLICY).unwrap(), 1).unwrap();
        served.id = "remote-policy".to_owned();
        let remote = Arc::new(Remote {
            served: Some(served),
            ..Default::default()
        });
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(mirror.clone())));
        db.set_dac_policies(Arc::new(DacPolicies::remote(remote.clone(), mirror.clone())));
        let context = acting(OWNER_DID);
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let registry = db::DbTransactionRegistry::new(db.clone());
        let tx = registry.begin_as(&context, false).await.unwrap();

        let refused = registry
            .patch_collection_in_txn_as(
                &context,
                tx.as_str(),
                r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"remote-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();

        assert!(
            refused.to_string().contains("held only by the remote ACP"),
            "{refused}"
        );
        assert_eq!(remote.get_calls.load_clone(), 0, "a transaction asks no remote ACP");
        assert!(mirror.get_policy("remote-policy").await.unwrap().is_none());
    })
    .unwrap();
}
