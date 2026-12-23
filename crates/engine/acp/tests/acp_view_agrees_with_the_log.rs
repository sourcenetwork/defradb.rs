//! The query path of a log-backed policy against the relationship log: the
//! view written through `ViewEntries` into a regolith store, read back in a
//! snapshot by `acp::acp_view::holds` under the model of the revisions in
//! force, must answer every document permission of every actor on every
//! object as `LogState::holds_permission` does, after every operation a node
//! takes in. The logs are those of the log's own differential test
//! (`relationship_log::testing`), with and without its extra shapes; `*`
//! stands for everyone exactly when the generated context says so, as it
//! always does in DefraDB. Every other check reads one subject per page, so
//! listings span pages. `ACP_VIEW_CASES` sets the number of cases (default
//! 60).

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use acp::acp_view::{self, LIMITS};
use acp::zanzibar::store::{TransactionZanzibarStore, ViewEntries};
use acp::{Identity, Relationship, Subject};
use acp_rs::defra::model::{resources_model, DOCUMENT_PERMISSIONS};
use acp_rs::domain::Object;
use acp_rs::eval::Limits;
use acp_rs::policy::Compiled;
use datastore::BasicTxn;
use identity::Did;
use relationship_log::testing::{
    arrival, case_with, creator_of, Case, Rng, Shapes, ACTORS, RESOURCES, T, VERSION,
};
use relationship_log::{Action, Log, LogState, Subject as LogSubject};
use storage::RegolithStore;

const POLICY: &str = "p";

/// How the host names an actor of the generated logs.
struct Host {
    everyone: bool,
}

impl Host {
    fn did(&self, actor: &str) -> Did {
        if actor == "*" && self.everyone {
            return Did::wildcard();
        }
        let id = if actor == "*" { "star" } else { actor };
        Did::new(format!("did:key:{}", id.to_lowercase())).unwrap()
    }

    fn subject(&self, actor: &str) -> Subject {
        let did = self.did(actor);
        if did.is_wildcard() {
            Subject::Wildcard
        } else {
            Subject::Entity(did)
        }
    }

    fn caller(&self, actor: &str) -> Identity {
        let did = self.did(actor);
        if did.is_wildcard() {
            Identity::Anonymous
        } else {
            Identity::Authenticated(did)
        }
    }

    fn resource(&self, state: &LogState<T>, object: &str) -> Option<&'static str> {
        let home = state.home(&object.to_owned())?;
        RESOURCES
            .iter()
            .find(|(collection, _)| *collection == home)
            .map(|(_, resource)| *resource)
    }

    /// The view of `state`, as `materialize` writes it from a judgement.
    fn view(&self, state: &LogState<T>) -> ViewEntries {
        let evaluation = state.evaluation().unwrap();
        let mut view = ViewEntries::default();
        for tuple in &evaluation.tuples {
            let Some(resource) = self.resource(state, &tuple.object) else {
                continue;
            };
            let subject = match &tuple.subject {
                LogSubject::Actor(actor) => self.subject(actor),
                LogSubject::Userset { object, relation } => {
                    let Some(group) = self.resource(state, object) else {
                        continue;
                    };
                    Subject::entity_set(group, object.clone(), relation.clone())
                }
            };
            view.tuple(
                POLICY,
                Relationship::new(
                    resource,
                    tuple.object.clone(),
                    tuple.relation.clone(),
                    subject,
                ),
            );
        }
        for (object, owner) in &evaluation.owners {
            if let Some(resource) = self.resource(state, object) {
                view.tuple(
                    POLICY,
                    Relationship::new(resource, object.clone(), "owner", self.subject(owner)),
                );
            }
        }
        for op in state.log().operations() {
            let Action::Create(create) = &op.action else {
                continue;
            };
            if !state.valid(&op.id) {
                continue;
            }
            let Some(resource) = self.resource(state, &create.object) else {
                continue;
            };
            for link in &create.links {
                if let Some(target) = self.resource(state, &link.object) {
                    view.link(
                        POLICY,
                        Relationship::new(
                            resource,
                            create.object.clone(),
                            link.relation.clone(),
                            Subject::entity_set(target, link.object.clone(), ""),
                        ),
                    );
                }
            }
        }
        view
    }
}

/// The revision in force for each collection: the second once a counting
/// bump names its version.
fn model_in_force(case: &Case, state: &LogState<T>) -> Compiled {
    let mut positions: BTreeMap<&str, usize> = RESOURCES.iter().map(|(c, _)| (*c, 0)).collect();
    for op in state.log().operations() {
        if let Action::Bump(bump) = &op.action {
            if state.valid(&op.id) && bump.version == VERSION {
                if let Some(position) = positions.get_mut(bump.collection.as_str()) {
                    *position = 1;
                }
            }
        }
    }
    resources_model(RESOURCES.iter().map(|(collection, resource)| {
        let revision = &case.revisions[positions[collection]];
        (*resource, &revision.resources[*resource])
    }))
    .unwrap()
}

#[derive(Default)]
struct Tally {
    states: usize,
    checks: usize,
    held: usize,
}

async fn write(store: &Arc<RegolithStore>, id: u64, wanted: &ViewEntries) {
    let txn = BasicTxn::new(store.as_ref(), id, false).await.unwrap();
    let view = TransactionZanzibarStore::new(txn.acpstore());
    let stored = view.read_view(POLICY).await.unwrap();
    view.write_view(POLICY, &stored, wanted).await.unwrap();
    drop(view);
    txn.commit().await.unwrap();
}

async fn run(seed: u64, shapes: Shapes, tally: &mut Tally) {
    let case = case_with(seed, shapes);
    let host = Host {
        everyone: case.everyone,
    };
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let mut rng = Rng(seed ^ 0x5151);
    let order = arrival(&mut rng, &case.ops);
    let mut state = LogState::new(Log::new(Vec::new()).unwrap(), case.context.clone()).unwrap();
    let paged = Limits {
        page_size: NonZeroUsize::MIN,
        ..LIMITS
    };
    for (n, op) in order.iter().enumerate() {
        state.add(op.clone(), creator_of(&case, op)).unwrap();
        write(&store, n as u64 * 2 + 1, &host.view(&state)).await;
        let compiled = model_in_force(&case, &state);
        let txn = BasicTxn::new(store.as_ref(), n as u64 * 2 + 2, true)
            .await
            .unwrap();
        let view = TransactionZanzibarStore::new_unvalidated(txn.acpstore());
        tally.states += 1;
        let mut check = 0usize;
        for id in &case.objects {
            for actor in ACTORS {
                for permission in DOCUMENT_PERMISSIONS {
                    let log = state
                        .holds_permission(id, &actor.to_owned(), permission)
                        .unwrap();
                    let Some(resource) = host.resource(&state, id) else {
                        assert!(!log, "seed {seed}: {actor} {permission} on {id}, no home");
                        continue;
                    };
                    check += 1;
                    let limits = if check.is_multiple_of(2) {
                        paged
                    } else {
                        LIMITS
                    };
                    let caller = acp_view::caller(&host.caller(actor)).unwrap();
                    let object = Object::new(resource, id.as_str());
                    let viewed = acp_view::holds(
                        &view, POLICY, &compiled, limits, &object, permission, &caller,
                    )
                    .await
                    .unwrap();
                    tally.checks += 1;
                    tally.held += usize::from(log);
                    assert_eq!(
                        viewed, log,
                        "seed {seed} {shapes:?} after {}: {actor} {permission} on {id}: \
                         view {viewed}, log {log}",
                        op.id
                    );
                }
            }
        }
    }
}

#[test]
fn the_query_path_answers_every_permission_as_the_log() {
    let cases: u64 = std::env::var("ACP_VIEW_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let mut seeds = Rng(0x00ac_9158);
    let mut tally = Tally::default();
    workers::block_on(async {
        for n in 0..cases {
            // Never `narrowing`: there the view and the log differ in
            // meaning (question R1 of the acp.rs move).
            let shapes = Shapes {
                extras: n % 2 == 1,
                narrowing: false,
            };
            run(seeds.draw(), shapes, &mut tally).await;
        }
    })
    .unwrap();
    println!(
        "{cases} cases, {} states, {} checks ({} held)",
        tally.states, tally.checks, tally.held
    );
    assert!(tally.held > 0 && tally.held < tally.checks);
}

/// A link a create carries is followed; a grant of the link relation to a
/// bare object is not (the log never follows one); a grant to everyone
/// reaches an anonymous caller, and nothing else does.
#[test]
fn links_are_followed_and_bare_object_grants_are_not() {
    let text = "name: links\n\
                resources:\n\
                - name: note\n\
                \x20 relations:\n\
                \x20 - name: parent\n\
                \x20   types: [note]\n\
                \x20 - name: reader\n\
                \x20   types: [actor]\n\
                \x20 permissions:\n\
                \x20 - name: read\n\
                \x20   expr: reader + parent->read\n\
                \x20 - name: share\n\
                \x20   expr: reader + parent->read\n\
                \x20 - name: decrypt\n\
                \x20   expr: reader + parent->read\n\
                \x20 - name: update\n\
                \x20 - name: delete\n";
    let compiled = acp_rs::defra::model::model(&acp_rs::defra::parse(text).unwrap()).unwrap();
    let did = |name: &str| Did::new(format!("did:key:{name}")).unwrap();
    let mut view = ViewEntries::default();
    for note in ["p", "c", "d", "q"] {
        view.tuple(
            POLICY,
            Relationship::new("note", note, "owner", Subject::Entity(did("a"))),
        );
    }
    view.tuple(
        POLICY,
        Relationship::new("note", "p", "reader", Subject::Entity(did("b"))),
    );
    view.link(
        POLICY,
        Relationship::new("note", "c", "parent", Subject::entity_set("note", "p", "")),
    );
    view.tuple(
        POLICY,
        Relationship::new("note", "d", "parent", Subject::entity_set("note", "p", "")),
    );
    view.tuple(
        POLICY,
        Relationship::new("note", "q", "reader", Subject::Wildcard),
    );
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    workers::block_on(async {
        write(&store, 1, &view).await;
        let txn = BasicTxn::new(store.as_ref(), 2, true).await.unwrap();
        let view = TransactionZanzibarStore::new_unvalidated(txn.acpstore());
        let reads = |note: &'static str, identity: Identity| {
            let view = &view;
            let compiled = &compiled;
            async move {
                let actor = acp_view::caller(&identity).unwrap();
                acp_view::holds(
                    view,
                    POLICY,
                    compiled,
                    LIMITS,
                    &Object::new("note", note),
                    "read",
                    &actor,
                )
                .await
                .unwrap()
            }
        };
        let b = || Identity::Authenticated(did("b"));
        assert!(reads("p", b()).await);
        assert!(reads("c", b()).await, "a link is followed");
        assert!(!reads("d", b()).await, "a bare object grant is not a link");
        assert!(reads("q", Identity::Anonymous).await);
        assert!(reads("q", b()).await);
        assert!(!reads("p", Identity::Anonymous).await);
        assert!(reads("d", Identity::Authenticated(did("a"))).await);
    })
    .unwrap();
}

/// The cost of one `read` check in a snapshot of an in-memory store, over a
/// view of 10,000 documents of the benchmark's policy (an owner, readers on
/// 500 of them), by acp.rs's evaluator and by the zanzibar engine it
/// replaces, for the owner, a reader and a stranger. Run with
/// `--run-ignored only` in an optimized build.
#[test]
#[ignore = "a measurement, not a check"]
fn cost_of_one_read_check() {
    const DOCS: usize = 10_000;
    let text = "name: bench\n\
                resources:\n\
                - name: doc\n\
                \x20 relations:\n\
                \x20 - name: admin\n\
                \x20   manages: [reader, writer]\n\
                \x20   types: [actor]\n\
                \x20 - name: reader\n\
                \x20   types: [actor]\n\
                \x20 - name: writer\n\
                \x20   types: [actor]\n\
                \x20 - name: finalizer\n\
                \x20   types: [actor]\n\
                \x20 permissions:\n\
                \x20 - name: read\n\
                \x20   expr: reader + writer\n\
                \x20 - name: share\n\
                \x20   expr: reader + writer\n\
                \x20 - name: decrypt\n\
                \x20   expr: reader + writer\n\
                \x20 - name: update\n\
                \x20   expr: writer\n\
                \x20 - name: finalize\n\
                \x20   expr: finalizer\n\
                \x20 - name: delete\n";
    let policy = acp_rs::defra::parse(text).unwrap();
    let compiled = acp_rs::defra::model::model(&policy).unwrap();
    let mut engine_policy = acp::policy_yaml::build_policy(&policy, 0).unwrap();
    engine_policy.id = POLICY.to_owned();
    let did = |name: &str| Did::new(format!("did:key:{name}")).unwrap();
    let mut view = ViewEntries::default();
    for n in 0..DOCS {
        let id = format!("doc{n:05}");
        view.tuple(
            POLICY,
            Relationship::new("doc", id.as_str(), "owner", Subject::Entity(did("owner"))),
        );
        if n < 500 {
            view.tuple(
                POLICY,
                Relationship::new("doc", id.as_str(), "reader", Subject::Entity(did("reader"))),
            );
        }
    }
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    workers::block_on(async {
        write(&store, 1, &view).await;
        let txn = BasicTxn::new(store.as_ref(), 2, true).await.unwrap();
        let view = Arc::new(TransactionZanzibarStore::new_unvalidated(txn.acpstore()));
        let mut zanzibar = acp::PermissionEngine::new(view.clone());
        zanzibar.add_policy(&engine_policy);
        for who in ["owner", "reader", "stranger"] {
            let caller = acp_view::actor(&did(who)).unwrap();
            let docs: Vec<String> = (0..500).map(|n| format!("doc{:05}", n * 20)).collect();
            let started = std::time::Instant::now();
            let mut held = 0;
            for _ in 0..4 {
                for id in &docs {
                    let object = Object::new("doc", id.as_str());
                    held += usize::from(
                        acp_view::holds(&view, POLICY, &compiled, LIMITS, &object, "read", &caller)
                            .await
                            .unwrap(),
                    );
                }
            }
            let acp = started.elapsed() / (4 * docs.len() as u32);
            let started = std::time::Instant::now();
            let mut old = 0;
            for _ in 0..4 {
                for id in &docs {
                    old += usize::from(
                        zanzibar
                            .check(POLICY, "doc", id, "read", &did(who))
                            .await
                            .unwrap(),
                    );
                }
            }
            let zanzibar = started.elapsed() / (4 * docs.len() as u32);
            assert_eq!(held, old, "{who}");
            println!("{who}: acp.rs {acp:?}, zanzibar {zanzibar:?} per read check ({held} held)");
        }
    })
    .unwrap();
}
