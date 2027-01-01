//! Creates under a parent the provider was not told of yet: who the owed
//! records admit, and the order their registrations are sent in.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use regolith::sync::{HopscotchMap, SegQueue};
use storage::RegolithStore;
use zanzibar::ZanzibarStore as _;

use super::*;
use crate::outbox::{NewOwedChange, OwedAuthority, OwedOp, StagedCount};
use crate::{DocumentPermission, Error, ExternalDocumentAcp, OweAgain as _, Subject, VoidedEffect};

const LIBRARY: &str = r#"
name: library
resources:
  - name: house
    relations:
      - name: director
        types: [actor]
    permissions:
      - name: run
        expr: director
      - name: read
      - name: update
      - name: delete
  - name: folder
    relations:
      - name: folder
        types: [folder]
    permissions:
      - name: read
        expr: folder->read
      - name: update
      - name: delete
    collection:
      create: folder->read
  - name: author
    relations:
      - name: house
        types: [house]
      - name: writer
        types: [actor]
      - name: banned
        types: [actor]
    permissions:
      - name: publish
        expr: writer + house->run
      - name: careful
        expr: writer - banned
      - name: both
        expr: writer & house->run
      - name: read
      - name: update
      - name: delete
  - name: book
    relations:
      - name: author
        types: [author]
    permissions:
      - name: read
        expr: author->publish
      - name: update
      - name: delete
    collection:
      create: author->publish
"#;

/// A provider that registers a book only for whoever holds `publish` on its
/// author: the author's owner, or a writer it was told of.
#[derive(Default)]
struct Chain {
    sent: SegQueue<String>,
    authority_pause: SegQueue<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    owners: HopscotchMap<String, Did>,
    writers: HopscotchMap<String, Did>,
    refuses_authors: AtomicBool,
    /// No registration is taken: the provider goes away as it is sent one.
    drops_registrations: AtomicBool,
    /// The node may send for carol.
    carols_key: AtomicBool,
    /// For each author, the team whose members write it.
    teams: HopscotchMap<String, String>,
    /// For each author, the house it was registered with.
    houses: HopscotchMap<String, String>,
    lookups: AtomicUsize,
}

impl Chain {
    fn sent(&self) -> Vec<String> {
        std::iter::from_fn(|| self.sent.pop()).collect()
    }
}

#[async_trait]
impl DocumentACP for Chain {
    async fn register_doc_object(
        &self,
        actor: &Did,
        _: &str,
        resource: &str,
        doc: &str,
        links: &[DerivedRelationship],
    ) -> Result<()> {
        self.sent.push(doc.to_owned());
        if self.drops_registrations.load(Ordering::Relaxed) {
            return Err(Error::ProviderUnavailable("away".into()));
        }
        let refused = || {
            Err(Error::CreateNotAuthorized {
                doc_id: doc.to_owned(),
                reason: "refused".into(),
            })
        };
        if resource == "author" && self.refuses_authors.load(Ordering::Relaxed) {
            return refused();
        }
        if resource == "book" {
            let author = &links[0].target_doc_id;
            let owner = self.owners.get(author).is_some_and(|did| did == *actor);
            let member =
                |object: &String| self.writers.get(object).is_some_and(|did| did == *actor);
            let writer = member(author) || self.teams.get(author).is_some_and(|team| member(&team));
            let runs = self
                .houses
                .get(author)
                .and_then(|house| self.owners.get(&house.clone()).map(|did| did == *actor))
                .unwrap_or(false);
            if !owner && !writer && !runs {
                return refused();
            }
        }
        if resource == "author" {
            self.houses
                .insert(doc.to_owned(), links[0].target_doc_id.clone());
        }
        self.owners.insert(doc.to_owned(), actor.clone());
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, doc: &str) -> Result<bool> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        Ok(self.owners.get(&doc.to_owned()).is_some())
    }

    async fn get_doc_owner(&self, _: &str, _: &str, doc: &str) -> Result<Option<Did>> {
        Ok(self.owners.get(&doc.to_owned()))
    }

    async fn check_doc_access(
        &self,
        _: &Identity,
        _: DocumentPermission,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    async fn add_relationship(
        &self,
        actor: &Did,
        target: Subject,
        policy: &str,
        resource: &str,
        doc: &str,
        relation: &str,
        managing: &[String],
    ) -> Result<bool> {
        let target = match target {
            Subject::EntitySet { object_id, .. } => {
                self.sent.push(format!("{relation} on {doc}"));
                self.teams.insert(doc.to_owned(), object_id);
                return Ok(false);
            }
            Subject::Entity(did) => did,
            other => return Err(Error::UnsupportedSubject(other.to_string())),
        };
        self.add_actor_relationship(actor, &target, policy, resource, doc, relation, managing)
            .await
    }

    async fn add_actor_relationship(
        &self,
        actor: &Did,
        target: &Did,
        _: &str,
        _: &str,
        doc: &str,
        relation: &str,
        _: &[String],
    ) -> Result<bool> {
        self.owed_authority(actor)?;
        self.sent.push(format!("{relation} on {doc}"));
        self.writers.insert(doc.to_owned(), target.clone());
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<bool> {
        Ok(true)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Ok(())
    }

    /// The node may send for everybody but carol, whose key comes later.
    fn owed_authority(&self, actor: &Did) -> Result<OwedAuthority> {
        if let Some((started, resume)) = self.authority_pause.pop() {
            started.send(()).unwrap();
            resume
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
        }
        if *actor == did("carol") && !self.carols_key.load(Ordering::Relaxed) {
            return Err(Error::OwedAuthorityUnavailable {
                actor: actor.to_string(),
                reason: "no key and no delegation".into(),
            });
        }
        Ok(OwedAuthority::NodeKey)
    }
}

fn did(name: &str) -> Did {
    Did::new(format!("did:key:{name}")).unwrap()
}

fn link(relation: &str, id: &str) -> DerivedRelationship {
    DerivedRelationship {
        relation: relation.into(),
        target_resource: relation.into(),
        target_doc_id: id.into(),
    }
}

struct Library {
    chain: Arc<Chain>,
    gate: ExternalDocumentAcp,
    store: Arc<RegolithStore>,
    policy: Policy,
}

impl Library {
    fn new() -> Self {
        let chain = Arc::new(Chain::default());
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let parsed = crate::policy_yaml::parse_policy_yaml(LIBRARY).unwrap();
        Self {
            gate: ExternalDocumentAcp::new(Arc::clone(&chain) as _, Arc::clone(&store)),
            chain,
            store,
            policy: crate::policy_yaml::build_policy(&parsed, 0).unwrap(),
        }
    }

    /// Keep the policy in the node's store, as a create under it does.
    async fn hold_policy(&self) {
        crate::PersistentZanzibarStore::from_store(Arc::clone(&self.store))
            .store_policy(&self.policy)
            .await
            .unwrap();
    }

    /// The author `id` that alice creates in `house`, as its record stands.
    fn author(&self, id: &str, house: &str) -> PendingRegistration {
        PendingRegistration::new(did("alice"), &self.policy.id, "author", id)
            .with_relationships(vec![link("house", house)])
            .with_authority(Ok(OwedAuthority::NodeKey), false)
    }

    fn book(&self, id: &str, creator: &str, author: &str) -> PendingRegistration {
        PendingRegistration::new(did(creator), &self.policy.id, "book", id)
            .with_relationships(vec![link("author", author)])
            .gated(true)
            .with_authority(Ok(OwedAuthority::NodeKey), false)
    }

    async fn record(&self, records: &[PendingRegistration]) {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        for record in records {
            PendingRegistrations::new(&view)
                .record(record)
                .await
                .unwrap();
        }
        drop(view);
        txn.commit().await.unwrap();
    }

    /// `actor` stages `op` of bob's `writer` relation on the author `id`.
    async fn stage(&self, actor: &str, id: &str, op: OwedOp) -> u64 {
        self.stage_change(NewOwedChange {
            txn: None,
            tuple: OwedTuple {
                policy_id: self.policy.id.clone(),
                resource: "author".into(),
                object: id.into(),
                relation: "writer".into(),
                subject: to("bob"),
            },
            op,
            actor: did(actor),
            authority: OwedAuthority::NodeKey,
            authority_checked: true,
        })
        .await
    }

    async fn stage_change(&self, change: NewOwedChange) -> u64 {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        let changes = self.gate.owed_changes(&view, StagedCount::new());
        let staged = changes.stage(change).await.unwrap();
        drop(changes);
        drop(view);
        txn.commit().await.unwrap();
        staged.seq
    }

    /// Whether `actor` may create a book of the author `a` under `create`,
    /// where the provider says `actor` runs the house `run`: the changes that
    /// rests on.
    async fn admits(&self, create: &str, actor: &str) -> Option<Vec<u64>> {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        let answer = OwedCreate::new(&view, &self.gate, &self.policy, &did(actor))
            .decide(create, &[link("author", "a")])
            .await
            .unwrap()
            .expect("the author is owed");
        answer
            .resolve(&mut |check: &CreateCheck| {
                Ok::<_, Error>(check.resource == "house" && check.object == "run")
            })
            .unwrap()
            .map(|basis| basis.changes)
    }

    /// The house `id` that `creator` creates.
    fn house(&self, creator: &str, id: &str) -> PendingRegistration {
        PendingRegistration::new(did(creator), &self.policy.id, "house", id)
            .with_authority(Ok(OwedAuthority::NodeKey), false)
    }

    /// `creator` creates the book `id` of `author` on what is owed now.
    async fn create_book(&self, id: &str, creator: &str, author: &str) {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        let basis = OwedCreate::new(&view, &self.gate, &self.policy, &did(creator))
            .decide(PUBLISH, &[link("author", author)])
            .await
            .unwrap()
            .expect("the author is owed")
            .resolve(&mut |_: &CreateCheck| Ok::<_, Error>(false))
            .unwrap()
            .expect("admitted");
        PendingRegistrations::new(&view)
            .record(&self.book(id, creator, author).after(basis))
            .await
            .unwrap();
        drop(view);
        txn.commit().await.unwrap();
    }

    async fn drain(&self) -> crate::RedriveReport {
        self.gate.drain_owed_once().await.unwrap().0
    }

    async fn owed(&self, resource: &str, id: &str) -> Option<PendingRegistration> {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 0, true)
            .await
            .unwrap();
        let view = txn.acpstore();
        PendingRegistrations::new(&view)
            .get(&self.policy.id, resource, id)
            .await
            .unwrap()
    }
}

const PUBLISH: &str = "author->publish";

#[test]
fn the_creator_of_an_owed_object_creates_under_it_and_a_stranger_does_not() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "other")]).await;
        assert_eq!(library.admits(PUBLISH, "alice").await, Some(vec![]));
        assert_eq!(library.admits(PUBLISH, "mallory").await, None);
    })
    .unwrap();
}

#[test]
fn nothing_owed_leaves_the_decision_to_the_provider() {
    workers::block_on(async {
        let library = Library::new();
        let txn = datastore::BasicTxn::new(library.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        let answer = OwedCreate::new(&view, &library.gate, &library.policy, &did("alice"))
            .decide(PUBLISH, &[link("author", "a")])
            .await
            .unwrap();
        assert_eq!(answer, None);
    })
    .unwrap();
}

#[test]
fn an_owed_object_passes_on_what_the_provider_grants_on_the_object_it_names() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "run")]).await;
        assert_eq!(library.admits(PUBLISH, "director").await, Some(vec![]));
    })
    .unwrap();
}

#[test]
fn a_record_that_is_not_waiting_for_its_first_answer_admits_nobody() {
    workers::block_on(async {
        let refused = OwedState::Refused {
            reason: "no".into(),
        };
        type Change = fn(&mut PendingRegistration, OwedState);
        let broken: [(&str, Change); 6] = [
            ("refused", |record, refused| record.state = refused),
            ("refused as a create", |record, _| {
                record.refuse_create("no".into());
            }),
            ("waiting for authority", |record, _| {
                record.state = OwedState::AwaitingAuthority;
            }),
            ("without authority", |record, _| record.authority = None),
            ("failed before", |record, _| record.attempts = 1),
            ("of a peer's document", |record, _| {
                record.replica_of = Some(did("carol"));
            }),
        ];
        for (what, change) in broken {
            let library = Library::new();
            let mut author = library.author("a", "run");
            change(&mut author, refused.clone());
            library.record(&[author]).await;
            for actor in ["alice", "director"] {
                assert_eq!(library.admits(PUBLISH, actor).await, None, "{what}");
            }
        }
    })
    .unwrap();
}

#[test]
fn a_grant_counts_when_the_creator_made_it_and_until_it_is_taken_back() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "other")]).await;
        assert_eq!(library.admits(PUBLISH, "bob").await, None);
        let grant = library.stage("alice", "a", OwedOp::Add).await;
        assert_eq!(library.admits(PUBLISH, "bob").await, Some(vec![grant]));
        assert_eq!(library.admits(PUBLISH, "mallory").await, None);
        library.stage("alice", "a", OwedOp::Delete).await;
        assert_eq!(library.admits(PUBLISH, "bob").await, None);
        // A later grant does not lift the revocation before it settles.
        library.stage("alice", "a", OwedOp::Add).await;
        assert_eq!(library.admits(PUBLISH, "bob").await, None);
        assert_eq!(library.admits(PUBLISH, "alice").await, Some(vec![]));

        let forged = Library::new();
        forged.record(&[forged.author("a", "other")]).await;
        forged.stage("mallory", "a", OwedOp::Add).await;
        assert_eq!(forged.admits(PUBLISH, "bob").await, None);
    })
    .unwrap();
}

#[test]
fn an_intersection_needs_both_sides_and_a_difference_admits_only_the_owner() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "other")]).await;
        library.stage("alice", "a", OwedOp::Add).await;
        assert_eq!(library.admits("author->both", "bob").await, None);
        assert_eq!(library.admits("author->careful", "bob").await, None);
        assert_eq!(
            library.admits("author->careful", "alice").await,
            Some(vec![])
        );
        // What an owed object lacks cannot be subtracted.
        assert_eq!(
            library
                .admits("author->publish - author->careful", "alice")
                .await,
            None
        );

        let runs = Library::new();
        runs.record(&[runs.author("a", "run")]).await;
        assert_eq!(runs.admits("author->both", "bob").await, None);
        let second = runs.stage("alice", "a", OwedOp::Add).await;
        assert_eq!(runs.admits("author->both", "bob").await, Some(vec![second]));
    })
    .unwrap();
}

/// The records are read by policy, resource and ID: the book before its
/// author, so the order they are sent in is not the one they are read in.
#[test]
fn a_registration_follows_its_parents() {
    workers::block_on(async {
        let library = Library::new();
        library
            .record(&[library.author("a", "z"), library.house("alice", "z")])
            .await;
        library.create_book("0", "alice", "a").await;
        let report = library.drain().await;
        assert_eq!((report.settled, report.failed), (3, 0), "{report:?}");
        assert_eq!(library.chain.sent(), ["a", "0", "z"]);
        for (resource, id) in [("house", "z"), ("author", "a"), ("book", "0")] {
            assert_eq!(library.owed(resource, id).await, None);
        }
    })
    .unwrap();
}

#[test]
fn a_child_waits_while_its_parent_waits_for_authority() {
    workers::block_on(async {
        let library = Library::new();
        let mut parent = library.author("a", "other");
        parent.creator = did("carol");
        parent.state = OwedState::AwaitingAuthority;
        parent.authority = None;
        library
            .record(&[parent, library.book("b", "alice", "a")])
            .await;
        library.drain().await;
        library.drain().await;
        assert!(library.chain.sent().is_empty());
        let child = library.owed("book", "b").await.expect("still owed");
        assert_eq!((child.state, child.attempts), (OwedState::Staged, 0));
    })
    .unwrap();
}

#[test]
fn a_child_of_a_parent_refused_for_good_is_refused_for_good() {
    workers::block_on(async {
        let library = Library::new();
        library.chain.refuses_authors.store(true, Ordering::Relaxed);
        library
            .record(&[
                library.author("a", "other").gated(true),
                library.book("b", "alice", "a"),
            ])
            .await;
        library.drain().await;
        assert_eq!(library.chain.sent(), ["a", "b"]);
        assert!(library
            .owed("book", "b")
            .await
            .expect("kept until released")
            .create_refused());
    })
    .unwrap();
}

#[test]
fn a_registration_follows_the_grant_it_was_admitted_on() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "other")]).await;
        library.stage("alice", "a", OwedOp::Add).await;
        library.create_book("b", "bob", "a").await;
        let report = library.drain().await;
        assert_eq!(library.chain.sent(), ["a", "writer on a", "b"]);
        assert_eq!(
            (report.settled, report.failed, report.retryable),
            (2, 0, 0),
            "{report:?}"
        );
        assert!(!report.wants_another_pass());
        assert_eq!(library.owed("book", "b").await, None);
    })
    .unwrap();
}

/// A provider that takes what the node sends without a delegation, or under
/// any but `old`.
struct Delegated {
    chain: Arc<Chain>,
    token: Option<String>,
}

#[async_trait]
impl DocumentACP for Delegated {
    fn bind_request(&self, context: &defra_core::RequestContext) -> Option<Arc<dyn DocumentACP>> {
        Some(Arc::new(Self {
            chain: Arc::clone(&self.chain),
            token: context.bearer_token_for(did("bob").as_str()),
        }))
    }

    fn owed_authority(&self, actor: &Did) -> Result<OwedAuthority> {
        match &self.token {
            Some(token) if token == "old" => Err(Error::OwedAuthorityUnavailable {
                actor: actor.to_string(),
                reason: "expired".into(),
            }),
            _ => Ok(OwedAuthority::NodeKey),
        }
    }

    async fn register_doc_object(
        &self,
        actor: &Did,
        policy: &str,
        resource: &str,
        doc: &str,
        links: &[DerivedRelationship],
    ) -> Result<()> {
        self.chain
            .register_doc_object(actor, policy, resource, doc, links)
            .await
    }

    async fn is_doc_registered(&self, policy: &str, resource: &str, doc: &str) -> Result<bool> {
        self.chain.is_doc_registered(policy, resource, doc).await
    }

    async fn check_doc_access(
        &self,
        _: &Identity,
        _: DocumentPermission,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    async fn add_actor_relationship(
        &self,
        actor: &Did,
        target: &Did,
        policy: &str,
        resource: &str,
        doc: &str,
        relation: &str,
        managing: &[String],
    ) -> Result<bool> {
        self.chain
            .add_actor_relationship(actor, target, policy, resource, doc, relation, managing)
            .await
    }

    async fn delete_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<bool> {
        Ok(true)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The book's own delegation expired while it waited; bob owes a change of it
/// under a later one.
#[test]
fn a_registration_tried_again_is_sent_under_its_creators_later_delegation() {
    workers::block_on(async {
        let mut library = Library::new();
        library.gate = ExternalDocumentAcp::new(
            Arc::new(Delegated {
                chain: Arc::clone(&library.chain),
                token: None,
            }),
            Arc::clone(&library.store),
        );
        let under = |token: &str| OwedAuthority::Delegation {
            token: token.into(),
        };
        library.record(&[library.author("a", "other")]).await;
        library.stage("alice", "a", OwedOp::Add).await;
        library.create_book("b", "bob", "a").await;
        let mut book = library.owed("book", "b").await.unwrap();
        book.authority = Some(under("old"));
        library.record(&[book]).await;
        library
            .stage_change(NewOwedChange {
                txn: None,
                tuple: OwedTuple {
                    policy_id: library.policy.id.clone(),
                    resource: "book".into(),
                    object: "b".into(),
                    relation: "reader".into(),
                    subject: to("dave"),
                },
                op: OwedOp::Add,
                actor: did("bob"),
                authority: under("new"),
                authority_checked: true,
            })
            .await;
        library.drain().await;
        assert_eq!(library.chain.sent(), ["a", "writer on a", "b"]);
        assert_eq!(library.owed("book", "b").await, None);
    })
    .unwrap();
}

#[test]
fn registrations_settled_together_keep_the_order_they_name_each_other_in() {
    workers::block_on(async {
        let library = Library::new();
        library
            .record(&[
                library.author("a", "other"),
                library.book("b", "alice", "a"),
                library.book("c", "bob", "a"),
            ])
            .await;
        let policy = library.policy.id.as_str();
        let outcomes = library
            .gate
            .redrive_registrations(&[
                crate::AcpObject::new(policy, "author", "a"),
                crate::AcpObject::new(policy, "book", "b"),
                crate::AcpObject::new(policy, "book", "c"),
            ])
            .await;
        assert!(outcomes[0].is_ok() && outcomes[1].is_ok(), "{outcomes:?}");
        assert!(
            matches!(outcomes[2], Err(Error::CreateNotAuthorized { .. })),
            "{outcomes:?}"
        );
        assert_eq!(library.chain.sent(), ["a", "b", "c"]);
    })
    .unwrap();
}

/// Authors are created by anybody, so an author's registration waits for no
/// house. A book admitted through the house waits for both, also once the
/// author is settled and its record is gone.
#[test]
fn a_registration_follows_the_house_it_was_admitted_through() {
    workers::block_on(async {
        let library = Library::new();
        library
            .record(&[library.house("dora", "z"), library.author("a", "z")])
            .await;
        library.create_book("0", "dora", "a").await;
        library.drain().await;
        assert_eq!(library.owed("book", "0").await, None, "sent and taken");
        assert_eq!(library.chain.sent(), ["a", "z", "0"]);

        let apart = Library::new();
        apart
            .record(&[apart.house("dora", "z"), apart.author("a", "z")])
            .await;
        apart.create_book("0", "dora", "a").await;
        let policy = &apart.policy.id;
        let author = [crate::AcpObject {
            policy_id: policy,
            resource: "author",
            object_id: "a",
            relationships: &[],
        }];
        assert!(apart.gate.redrive_registrations(&author).await[0].is_ok());
        apart.drain().await;
        assert_eq!(apart.owed("book", "0").await, None, "sent and taken");
        assert_eq!(apart.chain.sent(), ["a", "z", "0"]);
    })
    .unwrap();
}

/// Each folder names the next, and the records are read from the deepest up.
#[test]
fn a_long_chain_of_owed_objects_settles_in_one_pass() {
    const LENGTH: usize = 10_000;
    workers::block_on(async {
        let library = Library::new();
        let folder = |index: usize| {
            let record = PendingRegistration::new(
                did("alice"),
                &library.policy.id,
                "folder",
                &format!("{index:05}"),
            )
            .with_authority(Ok(OwedAuthority::NodeKey), false);
            if index + 1 == LENGTH {
                record
            } else {
                record
                    .with_relationships(vec![link("folder", &format!("{:05}", index + 1))])
                    .gated(true)
            }
        };
        let records: Vec<_> = (0..LENGTH).map(folder).collect();
        library.record(&records).await;
        library.drain().await;
        let expected: Vec<_> = (0..LENGTH)
            .rev()
            .map(|index| format!("{index:05}"))
            .collect();
        assert!(library.chain.sent() == expected, "sent from the root down");
    })
    .unwrap();
}

/// No create makes such records; were they there, a pass still ends.
#[test]
fn objects_that_name_each_other_stay_owed() {
    workers::block_on(async {
        let library = Library::new();
        let folder = |id: &str, parent: &str| {
            PendingRegistration::new(did("alice"), &library.policy.id, "folder", id)
                .with_authority(Ok(OwedAuthority::NodeKey), false)
                .with_relationships(vec![link("folder", parent)])
                .gated(true)
        };
        library.record(&[folder("a", "b"), folder("b", "a")]).await;
        let report = library.drain().await;
        assert_eq!((report.failed, report.retryable), (2, 0), "{report:?}");
        assert!(library.chain.sent().is_empty());
    })
    .unwrap();
}

#[test]
fn what_the_records_admit_is_admitted_while_the_provider_is_away() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "run")]).await;
        library.stage("alice", "a", OwedOp::Add).await;
        let txn = datastore::BasicTxn::new(library.store.as_ref(), 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        for (actor, create, admitted) in [
            ("alice", PUBLISH, true),
            ("alice", "author->publish + author->run", true),
            // What only the provider can tell stays unknown.
            ("director", PUBLISH, false),
            // A grant admits, whatever the provider would say.
            ("bob", PUBLISH, true),
        ] {
            let mut asked = 0;
            let answer = OwedCreate::new(&view, &library.gate, &library.policy, &did(actor))
                .decide(create, &[link("author", "a")])
                .await
                .unwrap()
                .expect("the author is owed")
                .resolve(&mut |_: &CreateCheck| {
                    asked += 1;
                    Err(Error::ProviderUnavailable("away".into()))
                });
            assert_eq!(
                answer.as_ref().is_ok_and(Option::is_some),
                admitted,
                "{actor}: {answer:?}"
            );
            assert_eq!(answer.is_err(), !admitted, "{actor}");
            assert_eq!(asked > 0, actor != "alice", "{actor}");
        }
    })
    .unwrap();
}

#[test]
fn a_child_behind_a_parked_parent_is_tried_again_once_the_parent_goes() {
    workers::block_on(async {
        let library = Library::new();
        let mut parent = library.author("a", "other");
        parent.creator = did("carol");
        parent.state = OwedState::AwaitingAuthority;
        library
            .record(&[parent, library.book("b", "carol", "a")])
            .await;
        let report = library.drain().await;
        assert_eq!(
            report.retryable, 0,
            "nothing the node may send now: {report:?}"
        );
        assert!(!report.wants_another_pass());

        library.chain.carols_key.store(true, Ordering::Relaxed);
        let entry = crate::OwedRef::Registration {
            policy_id: library.policy.id.clone(),
            resource: "author".into(),
            object: "a".into(),
        };
        library
            .gate
            .reauthorize(&did("carol"), &entry)
            .await
            .unwrap();
        // Ends at once: the drainer has a pass to make.
        library.gate.staged_changes_committed().await;
        library.drain().await;
        assert_eq!(library.owed("book", "b").await, None);
        assert_eq!(library.chain.sent(), ["a", "b"]);
    })
    .unwrap();
}

#[test]
fn a_provider_found_away_is_not_asked_for_what_waits() {
    workers::block_on(async {
        let library = Library::new();
        library.record(&[library.author("a", "other")]).await;
        library.stage("alice", "a", OwedOp::Add).await;
        library.create_book("b", "bob", "a").await;
        library
            .chain
            .drops_registrations
            .store(true, Ordering::Relaxed);
        let object = |resource, object_id| crate::AcpObject {
            policy_id: &library.policy.id,
            resource,
            object_id,
            relationships: &[],
        };
        let outcomes = library
            .gate
            .redrive_registrations(&[object("author", "a"), object("book", "b")])
            .await;
        for outcome in &outcomes {
            assert!(
                matches!(outcome, Err(Error::ProviderUnavailable(_))),
                "{outcomes:?}"
            );
        }
        assert_eq!(library.chain.sent(), ["a"]);
        assert_eq!(library.chain.lookups.load(Ordering::Relaxed), 2);
    })
    .unwrap();
}

/// What a takeover voided, as the provider hands it back.
fn voided(record: PendingRegistration) -> VoidedEffect {
    VoidedEffect::Registration {
        creator: record.creator,
        policy_id: record.policy_id,
        resource: record.resource_name,
        object: record.doc_id,
        relationships: record.relationships,
        authority: OwedAuthority::NodeKey,
        request_bound: false,
    }
}

impl Library {
    /// The voided grant of `relation` on `object` that `actor` made.
    fn voided_grant(
        &self,
        actor: &str,
        (resource, object, relation): (&str, &str, &str),
        subject: OwedSubject,
    ) -> VoidedEffect {
        VoidedEffect::Change(NewOwedChange {
            txn: None,
            tuple: OwedTuple {
                policy_id: self.policy.id.clone(),
                resource: resource.into(),
                object: object.into(),
                relation: relation.into(),
                subject,
            },
            op: OwedOp::Add,
            actor: did(actor),
            authority: OwedAuthority::NodeKey,
            authority_checked: true,
        })
    }
}

fn to(name: &str) -> OwedSubject {
    OwedSubject::Actor { did: did(name) }
}

const WRITER_OF_A: (&str, &str, &str) = ("author", "a", "writer");

/// A takeover voids the author, bob's grant and bob's book: the book follows
/// them again.
#[test]
fn a_registration_owed_again_follows_what_it_was_admitted_on() {
    workers::block_on(async {
        let library = Library::new();
        library
            .gate
            .owe_again(&[
                voided(library.author("a", "other")),
                library.voided_grant("alice", WRITER_OF_A, to("bob")),
                voided(library.book("b", "bob", "a")),
            ])
            .await
            .unwrap();
        library.drain().await;
        assert_eq!(library.owed("book", "b").await, None);
        assert_eq!(library.chain.sent(), ["a", "writer on a", "b"]);
    })
    .unwrap();
}

/// Bob wrote as a member of a team, and carol, who made him one, is not
/// there to do it again.
#[test]
fn a_registration_owed_again_follows_the_membership_it_was_admitted_on() {
    workers::block_on(async {
        let library = Library::new();
        library.hold_policy().await;
        let members = OwedSubject::EntitySet {
            resource: "team".into(),
            object: "t".into(),
            relation: "member".into(),
        };
        library
            .gate
            .owe_again(&[
                voided(library.author("a", "other")),
                library.voided_grant("carol", ("team", "t", "member"), to("bob")),
                library.voided_grant("alice", WRITER_OF_A, members),
                voided(library.book("b", "bob", "a")),
            ])
            .await
            .unwrap();
        library.drain().await;
        let book = library.owed("book", "b").await.expect("it waits");
        assert_eq!((book.state, book.attempts), (OwedState::Staged, 0));
        assert_eq!(library.chain.sent(), ["a", "writer on a"]);
    })
    .unwrap();
}

/// A grant to somebody else admitted nothing of bob's.
#[test]
fn a_registration_owed_again_does_not_wait_for_a_grant_to_another() {
    workers::block_on(async {
        let library = Library::new();
        library
            .gate
            .owe_again(&[
                voided(library.author("a", "other")),
                library.voided_grant("carol", WRITER_OF_A, to("dave")),
                library.voided_grant("alice", WRITER_OF_A, to("bob")),
                voided(library.book("b", "bob", "a")),
            ])
            .await
            .unwrap();
        library.drain().await;
        assert_eq!(library.owed("book", "b").await, None);
        assert_eq!(library.chain.sent(), ["a", "writer on a", "b"]);
    })
    .unwrap();
}

/// A grant of a relation the book's `create` never asks for.
#[test]
fn a_registration_owed_again_does_not_wait_for_a_grant_its_create_never_asks_for() {
    workers::block_on(async {
        let library = Library::new();
        library.hold_policy().await;
        library
            .gate
            .owe_again(&[
                voided(library.author("a", "other")),
                library.voided_grant("carol", ("author", "a", "banned"), to("bob")),
                library.voided_grant("alice", WRITER_OF_A, to("bob")),
                voided(library.book("b", "bob", "a")),
            ])
            .await
            .unwrap();
        library.drain().await;
        assert_eq!(library.owed("book", "b").await, None);
        assert_eq!(library.chain.sent(), ["a", "writer on a", "b"]);
    })
    .unwrap();
}

/// Nothing gates an author: it did not wait for its house when it was made.
#[test]
fn an_ungated_registration_owed_again_waits_for_nothing() {
    workers::block_on(async {
        let library = Library::new();
        library.hold_policy().await;
        library
            .gate
            .owe_again(&[
                voided(library.house("carol", "h")),
                library.voided_grant("carol", ("house", "h", "director"), to("alice")),
                voided(library.author("a", "h")),
                voided(library.book("b", "alice", "a")),
            ])
            .await
            .unwrap();
        assert!(library.owed("book", "b").await.unwrap().hidden());
        let author = library.owed("author", "a").await.unwrap();
        assert!(!author.hidden());
        assert_eq!(author.follows().count(), 0);
        assert!(author.after.is_empty());
    })
    .unwrap();
}

/// The parent was parked, so no pass comes back for the child by itself.
#[test]
fn a_parked_registration_settled_with_others_wakes_the_drainer() {
    workers::block_on(async {
        for held in [false, true] {
            let library = Library::new();
            let mut parent = library.author("a", "other");
            parent.state = OwedState::Refused {
                reason: "no".into(),
            };
            library.record(&[parent, library.house("alice", "z")]).await;
            if held {
                library.chain.owners.insert("a".into(), did("alice"));
            }
            let policy = library.policy.id.as_str();
            let outcomes = library
                .gate
                .redrive_registrations(&[
                    crate::AcpObject::new(policy, "author", "a"),
                    crate::AcpObject::new(policy, "house", "z"),
                ])
                .await;
            assert!(outcomes.iter().all(Result::is_ok), "{outcomes:?}");
            workers::timeout(
                std::time::Duration::from_secs(5),
                library.gate.staged_changes_committed(),
            )
            .await
            .expect("the drainer is woken");
        }
    })
    .unwrap();
}

#[test]
fn reauthorization_preserves_a_final_refusal_during_the_authority_check() {
    let library = Library::new();
    library.chain.refuses_authors.store(true, Ordering::Relaxed);
    workers::block_on(library.record(&[library.author("a", "other").gated(true)])).unwrap();
    let (started, paused) = std::sync::mpsc::channel();
    let (resume, waiting) = std::sync::mpsc::channel();
    library.chain.authority_pause.push((started, waiting));
    std::thread::scope(|scope| {
        let retry = scope.spawn(|| {
            let entry = crate::OwedRef::Registration {
                policy_id: library.policy.id.clone(),
                resource: "author".into(),
                object: "a".into(),
            };
            workers::block_on(library.gate.reauthorize(&did("alice"), &entry))
                .unwrap()
                .unwrap()
        });
        paused
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        workers::block_on(library.drain()).unwrap();
        let refused = workers::block_on(library.owed("author", "a"))
            .unwrap()
            .unwrap();
        assert!(refused.create_refused());
        resume.send(()).unwrap();
        assert!(matches!(retry.join().unwrap(), crate::OwedOutcome::Owed(_)));
        assert_eq!(library.chain.sent(), ["a"]);
        assert_eq!(
            workers::block_on(library.owed("author", "a")).unwrap(),
            Some(refused)
        );
    });
}
