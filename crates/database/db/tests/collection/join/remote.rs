//! A join on a provider that cannot join the transaction: its answers are
//! read at the edge, used only for the request they were read for, read once
//! more before an autocommit commits, and confirmed when an explicit
//! transaction commits.

use super::*;

/// What the provider answers one observation with.
#[derive(Clone, Copy)]
pub(super) enum Answer {
    Holds {
        state: DocumentRegistration,
        owner: Option<&'static str>,
        home: &'static str,
    },
    Unavailable,
}

pub(super) const fn live(owner: &'static str) -> Answer {
    Answer::Holds {
        state: DocumentRegistration::Live,
        owner: Some(owner),
        home: "",
    }
}

pub(super) const fn bare(state: DocumentRegistration) -> Answer {
    Answer::Holds {
        state,
        owner: None,
        home: "",
    }
}

/// A provider outside the transaction that answers each observation with the
/// next line of its script, then with the last one, and counts what it is
/// asked to write.
pub(super) struct Remote {
    script: Vec<Answer>,
    pub(super) observations: AtomicUsize,
    pub(super) writes: AtomicUsize,
}

impl Remote {
    fn current(&self) -> Answer {
        let asked = self.observations.load(Ordering::SeqCst);
        self.script[asked.min(self.script.len() - 1)]
    }
}

#[async_trait]
impl DocumentACP for Remote {
    fn policy_home(&self, _policy: &str) -> String {
        match self.current() {
            Answer::Holds { home, .. } => home.to_owned(),
            Answer::Unavailable => String::new(),
        }
    }

    async fn observe_registration(
        &self,
        _policy: &str,
        _resource: &str,
        _object: &str,
    ) -> acp::Result<acp::RegistrationObservation> {
        let answer = self.current();
        self.observations.fetch_add(1, Ordering::SeqCst);
        match answer {
            Answer::Holds { state, owner, home } => Ok(acp::RegistrationObservation {
                state,
                owner: owner.map(did),
                home: home.to_owned(),
            }),
            Answer::Unavailable => Err(acp::Error::ProviderUnavailable("no answer".into())),
        }
    }

    async fn register_doc_object(
        &self,
        _actor: &Did,
        _policy: &str,
        _resource: &str,
        _doc: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
        Ok(matches!(
            self.current(),
            Answer::Holds {
                state: DocumentRegistration::Live,
                ..
            }
        ))
    }

    async fn check_doc_access(
        &self,
        _actor: &Identity,
        _permission: DocumentPermission,
        _policy: &str,
        _resource: &str,
        _doc: &str,
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// `db` deciding document access on a scripted provider outside its
/// transactions.
pub(super) fn remote_on(db: &Arc<DB>, script: &[Answer]) -> Arc<Remote> {
    let remote = Arc::new(Remote {
        script: script.to_vec(),
        observations: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
    });
    db.set_document_acp(remote.clone());
    remote
}

pub(super) fn remote_node(script: &[Answer]) -> (Arc<DB>, Arc<Remote>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let remote = remote_on(&db, script);
    (db, remote)
}

pub(super) async fn join(db: &Arc<DB>) -> db::Result<Vec<schema::CollectionVersion>> {
    db.add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
        .await
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_remote_answer_is_read_at_the_edge_and_once_more_before_the_commit() {
    workers::block_on(async {
        let (db, remote) = remote_node(&[live(ALICE)]);
        let joined = join(&db).await.unwrap();
        assert_eq!(joined.len(), 1);
        assert!(has(&db, "Ledger"));
        assert_eq!(
            remote.observations.load(Ordering::SeqCst),
            2,
            "one read to decide on, one to confirm it"
        );
        assert_eq!(
            remote.writes.load(Ordering::SeqCst),
            0,
            "a join writes nothing"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn each_state_that_is_not_live_under_the_owner_keeps_its_own_refusal() {
    workers::block_on(async {
        let uniform = [
            live(MALLORY),
            bare(DocumentRegistration::Live),
            bare(DocumentRegistration::Public),
            bare(DocumentRegistration::Closed),
        ];
        for answer in uniform {
            let (db, remote) = remote_node(&[answer]);
            let error = join(&db).await.unwrap_err();
            assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
            assert!(!has(&db, "Ledger"));
            assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
        }

        let (db, remote) = remote_node(&[bare(DocumentRegistration::Awaited)]);
        let error = join(&db).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot join collection Ledger yet: its owner's registration is not certified"
        );
        assert!(matches!(
            join_refusal(error),
            JoinCollectionError::NotCertified(_)
        ));
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);

        // A provider that cannot be reached is not a failed verification.
        let (db, remote) = remote_node(&[Answer::Unavailable]);
        let error = join(&db).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP provider unavailable: no answer");
        assert!(matches!(
            join_refusal(error),
            JoinCollectionError::Provider(acp::Error::ProviderUnavailable(_))
        ));
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_answer_that_changes_before_the_commit_is_decided_again() {
    workers::block_on(async {
        // Given away between the read and the confirmation: refused.
        let (db, remote) = remote_node(&[live(ALICE), live(MALLORY)]);
        let error = join(&db).await.unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);

        // Certified between the two: the new answer is confirmed, then joined.
        let (db, remote) = remote_node(&[live(ALICE), bare(DocumentRegistration::Awaited)]);
        assert!(join(&db).await.is_err());
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_answer_of_another_home_is_never_used() {
    workers::block_on(async {
        let at = |home: &'static str, owner: &'static str| Answer::Holds {
            state: DocumentRegistration::Live,
            owner: Some(owner),
            home,
        };
        // The policy is routed to another home after the first read, where
        // somebody else owns the object: the first home's answer, though it
        // named the expected owner, verifies nothing.
        let (db, remote) = remote_node(&[at("h1", ALICE), at("h2", MALLORY)]);
        let error = join(&db).await.unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert!(!has(&db, "Ledger"));
        assert_eq!(
            remote.observations.load(Ordering::SeqCst),
            2,
            "the object is read again at the new home"
        );

        // Routed to a home that agrees: read and confirmed there.
        let (db, remote) = remote_node(&[at("h1", ALICE), at("h2", ALICE)]);
        join(&db).await.unwrap();
        assert!(has(&db, "Ledger"));
        assert_eq!(remote.observations.load(Ordering::SeqCst), 3);
    })
    .unwrap()
}

/// The answers the provider gives now for what `handle`'s transaction was told.
async fn confirmations(
    remote: &Arc<Remote>,
    requests: Vec<query::prepared::PreparedInputRequest>,
) -> Vec<query::txn::OwnerAnswer> {
    let acp: Arc<dyn DocumentACP> = remote.clone();
    let mut confirmed = Vec::new();
    for request in requests {
        let answer = query::txn::observe_collection_registration(&acp, &request)
            .await
            .unwrap();
        confirmed.push((request, answer));
    }
    confirmed
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_explicit_transaction_confirms_a_remote_answer_at_commit() {
    workers::block_on(async {
        let context = joining(BOB, ALICE);

        // Unchanged at commit: the transaction commits.
        let (db, remote) = remote_node(&[live(ALICE)]);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        let told = registry
            .commit_unless_told_as(&context, &handle)
            .await
            .unwrap();
        assert_eq!(
            told.len(),
            1,
            "the commit waits for the answer to be confirmed"
        );
        assert!(
            !has(&db, "Ledger"),
            "nothing is published before the commit"
        );
        let confirmed = confirmations(&remote, told).await;
        registry
            .commit_confirmed_as(&context, &handle, confirmed)
            .await
            .unwrap();
        assert!(has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);

        // Given away before the commit: the commit fails and nothing is added.
        let (db, remote) = remote_node(&[live(ALICE), live(MALLORY)]);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        let told = registry
            .commit_unless_told_as(&context, &handle)
            .await
            .unwrap();
        let confirmed = confirmations(&remote, told).await;
        let error = registry
            .commit_confirmed_as(&context, &handle, confirmed)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("owner changed"), "{error}");
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_refused_statement_leaves_no_answer_for_the_commit() {
    workers::block_on(async {
        let context = joining(BOB, ALICE);
        let (db, remote) = remote_node(&[live(MALLORY)]);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();
        let error = registry
            .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        let seen = registry
            .get_collections_in_txn_as(&context, handle.as_str())
            .await
            .unwrap();
        assert!(seen.is_empty());

        // The transaction was told nothing it must confirm: it commits at once.
        let told = registry
            .commit_unless_told_as(&context, &handle)
            .await
            .unwrap();
        assert!(told.is_empty());
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}
