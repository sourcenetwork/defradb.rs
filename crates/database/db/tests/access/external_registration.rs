//! External (non-transactional) ACP: a create owes its registration through a
//! record written in its own transaction. Until the provider confirms, the
//! document is readable only by its creator; a redrive settles the record
//! after a provider failure or a crash; an upsert that updates an existing
//! document never registers its caller.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::{Action, ActionStatus};
use events::{Bus, ChannelBus, EventName};
use identity::Did;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::{HopscotchMap, SegQueue};
use storage::corekv::Key;
use storage::keys::systemstore::CollectionNameKey;
use storage::RegolithStore;

use crate::common::failing_write_store::FailingWriteStore;

pub(super) const POLICY: &str = "remote-policy";
pub(super) const RESOURCE: &str = "users";

type Set<K> = HopscotchMap<K, (), rapidhash::fast::RandomState>;

fn set<K>() -> Set<K>
where
    K: std::hash::Hash + Eq + Clone + 'static,
{
    HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
}

/// The relation whose holders manage the others on [`RemoteAcp`].
pub(super) const MANAGER: &str = "manager";

/// A remote provider: unregistered documents are public, a registered one is
/// readable by its owner and by whoever holds a relationship on it, and every
/// call fails while it is down.
///
/// It can be told to behave as a provider that decides authority itself
/// (`strict`), that takes its callers' credentials (`credentials`), and that
/// applies a write and loses the answer (`lose_answer`).
pub(super) struct RemoteAcp {
    owners: HopscotchMap<String, Did, rapidhash::fast::RandomState>,
    grants: Set<(String, String)>,
    managers: Set<(String, String)>,
    pub(super) down: AtomicBool,
    pub(super) registrations: AtomicUsize,
    pub(super) access_checks: AtomicUsize,
    pub(super) owner_lookups: AtomicUsize,
    /// A relationship write is refused unless its requestor owns the
    /// document or holds [`MANAGER`] on it.
    pub(super) strict: AtomicBool,
    /// The next relationship write is applied and then fails, as when the
    /// answer is lost on the way back.
    pub(super) lose_answer: AtomicBool,
    /// A registration is refused: its creator's credentials are missing.
    pub(super) refuse_registration: AtomicBool,
    /// A registration is answered with an error that does not say whether
    /// it is final.
    pub(super) garble_registration: AtomicBool,
    /// A relationship write is answered with this error, which does not say
    /// whether it is final, and is not applied.
    garbled: HopscotchMap<(), String, rapidhash::fast::RandomState>,
    /// The owner the provider names is not a DID the node can read.
    pub(super) malformed_owner: AtomicBool,
    /// The node cannot make the request for an owed change at all.
    pub(super) unsendable: AtomicBool,
    /// The actors the node cannot make that request for.
    unsigned: Set<String>,
    /// Every relationship write applied, in order: add or delete, document,
    /// subject.
    writes: SegQueue<(bool, String, String)>,
    /// Authority is decided from `keys` and `delegations` instead of being
    /// the node's for every DID.
    pub(super) credentials: AtomicBool,
    keys: Set<String>,
    delegations: HopscotchMap<String, String, rapidhash::fast::RandomState>,
    /// Delegations an actor bound to one relationship command: actor,
    /// document, subject and whether it deletes.
    bound: HopscotchMap<(String, String, String, bool), String, rapidhash::fast::RandomState>,
    expired: Set<String>,
    /// Other spellings of an actor, by the one the provider keeps.
    spellings: HopscotchMap<String, Did, rapidhash::fast::RandomState>,
    /// The journal owed changes go through, when the provider keeps one.
    pub(super) journal: regolith::sync::OnceCell<Arc<dyn acp::OwedJournal>>,
    /// Run once an exact observation has its answer, before it returns.
    pub(super) observing: HopscotchMap<(), ObserveHook, rapidhash::fast::RandomState>,
    /// Run after a registration request has landed.
    registration_hook: HopscotchMap<(), RegistrationHook, rapidhash::fast::RandomState>,
    /// Run before the provider answers an owner lookup.
    owner_lookup_hook: HopscotchMap<(), RegistrationHook, rapidhash::fast::RandomState>,
    /// Run before an object is unregistered.
    unregistration_hook: HopscotchMap<(), AsyncHook, rapidhash::fast::RandomState>,
    /// How long a submission of an owed change on each document takes.
    pub(super) slow_submits:
        HopscotchMap<String, std::time::Duration, rapidhash::fast::RandomState>,
    /// Registration requests: each list and each registration sent alone.
    pub(super) submissions: AtomicUsize,
    /// Each registration list sent, its documents in order.
    lists: SegQueue<Vec<String>>,
    /// Documents whose registration is refused, alone or in a list.
    refused_objects: Set<String>,
    /// The next list is applied and its answer lost.
    pub(super) lose_list_answer: AtomicBool,
    pub(super) omit_lost_view_receipt: AtomicBool,
    pub(super) single_view_receipt: regolith::sync::OnceCell<acp::VeraRegistrationReceipt>,
    pub(super) view_journal: regolith::sync::OnceCell<acp::ViewJournalId>,
    pub(super) view_handoffs:
        HopscotchMap<acp::AppAttemptId, acp::ViewRegistrationHandoff, rapidhash::fast::RandomState>,
    pub(super) lose_view_ack: AtomicBool,
    pub(super) view_ack_calls: AtomicUsize,
    /// Documents another settler registers to the caller just before the
    /// next registration request reaches the provider.
    raced: SegQueue<String>,
    /// A registration of a document already held, even for its own owner,
    /// is refused, as vera.rs refuses one.
    pub(super) refuse_held: AtomicBool,
    /// A deleted document's object is archived, as vera.rs does.
    pub(super) archives: AtomicBool,
    /// Whether every policy is routed to another deployment's home.
    pub(super) foreign: AtomicBool,
    /// How many named permission checks it was asked.
    pub(super) named_checks: AtomicUsize,
    /// How many request contexts reached this provider as request-bound delegations.
    pub(super) request_bound_binds: AtomicUsize,
    /// How many bearer contexts for Alice reached this provider as plain bearers.
    pub(super) plain_binds: AtomicUsize,
    /// Objects archived by their owner: registered still, with no owner and
    /// no relationship, and readable by nobody.
    archived: Set<String>,
}

/// What a test runs inside an exact observation, after the provider answered.
pub(super) type ObserveHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

pub(super) type RegistrationHook = Arc<dyn Fn() + Send + Sync>;
pub(super) type AsyncHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

impl RemoteAcp {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            owners: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            grants: set(),
            managers: set(),
            down: AtomicBool::new(false),
            registrations: AtomicUsize::new(0),
            access_checks: AtomicUsize::new(0),
            owner_lookups: AtomicUsize::new(0),
            strict: AtomicBool::new(false),
            lose_answer: AtomicBool::new(false),
            refuse_registration: AtomicBool::new(false),
            garble_registration: AtomicBool::new(false),
            garbled: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            malformed_owner: AtomicBool::new(false),
            unsendable: AtomicBool::new(false),
            writes: SegQueue::new(),
            credentials: AtomicBool::new(false),
            keys: set(),
            unsigned: set(),
            delegations: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            bound: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            expired: set(),
            spellings: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            journal: regolith::sync::OnceCell::new(),
            observing: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            registration_hook: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            owner_lookup_hook: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            unregistration_hook: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            slow_submits: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            submissions: AtomicUsize::new(0),
            lists: SegQueue::new(),
            refused_objects: set(),
            lose_list_answer: AtomicBool::new(false),
            omit_lost_view_receipt: AtomicBool::new(false),
            single_view_receipt: regolith::sync::OnceCell::new(),
            view_journal: regolith::sync::OnceCell::new(),
            view_handoffs: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            lose_view_ack: AtomicBool::new(false),
            view_ack_calls: AtomicUsize::new(0),
            raced: SegQueue::new(),
            refuse_held: AtomicBool::new(false),
            archives: AtomicBool::new(false),
            foreign: AtomicBool::new(false),
            named_checks: AtomicUsize::new(0),
            request_bound_binds: AtomicUsize::new(0),
            plain_binds: AtomicUsize::new(0),
            archived: set(),
        })
    }

    /// `did` carries `token`, a delegation bound to one change only: `did`'s
    /// change of `subject` on `doc_id`, an add or a delete.
    pub(super) fn bind_delegation(
        &self,
        did: &Did,
        doc_id: &str,
        subject: &Did,
        delete: bool,
        token: &str,
    ) {
        self.bound.insert(
            (
                did.to_string(),
                doc_id.to_string(),
                subject.to_string(),
                delete,
            ),
            token.to_string(),
        );
    }

    /// Answer relationship writes with `error`, or apply them again.
    pub(super) fn garble(&self, error: Option<&str>) {
        match error {
            Some(error) => self.garbled.insert((), error.to_string()),
            None => self.garbled.remove(&()),
        };
    }

    pub(super) fn on_registration(&self, hook: RegistrationHook) {
        self.registration_hook.insert((), hook);
    }

    pub(super) fn on_owner_lookup(&self, hook: RegistrationHook) {
        self.owner_lookup_hook.insert((), hook);
    }

    pub(super) fn on_unregistration(&self, hook: AsyncHook) {
        self.unregistration_hook.insert((), hook);
    }

    /// The node holds `did`'s key.
    pub(super) fn hold_key(&self, did: &Did) {
        self.keys.insert(did.to_string(), ());
    }

    /// Whether the node can make the request for an owed change of `did`.
    pub(super) fn can_sign(&self, did: &Did, can: bool) {
        if can {
            self.unsigned.remove(&did.to_string());
        } else {
            self.unsigned.insert(did.to_string(), ());
        }
    }

    pub(super) fn drop_key(&self, did: &Did) {
        self.keys.remove(&did.to_string());
    }

    /// The request being served carries `token` for `did`.
    pub(super) fn carry_delegation(&self, did: &Did, token: &str) {
        self.delegations.insert(did.to_string(), token.to_string());
    }

    /// The request being served carries nothing for `did` any more.
    pub(super) fn forget_delegation(&self, did: &Did) {
        self.delegations.remove(did.as_str());
    }

    pub(super) fn expire(&self, token: &str) {
        self.expired.insert(token.to_string(), ());
    }

    /// `other` is another spelling of the actor the provider keeps as `kept`.
    pub(super) fn respell(&self, other: &Did, kept: &Did) {
        self.spellings.insert(other.to_string(), kept.clone());
    }

    /// Refuse the registration of `doc_id`, alone or in a list.
    pub(super) fn refuse_object(&self, doc_id: &str) {
        self.refused_objects.insert(doc_id.to_string(), ());
    }

    /// Another settler registers `doc_id` to the caller just before the next
    /// registration request arrives: after this node asked whether it is
    /// held, before its own request lands.
    pub(super) fn race_registration(&self, doc_id: &str) {
        self.raced.push(doc_id.to_string());
    }

    /// Apply the registrations another settler made meanwhile.
    fn others_register(&self, identity: &Did) {
        while let Some(doc) = self.raced.pop() {
            self.owners.insert(doc, identity.clone());
            self.registrations.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The registration lists sent so far, oldest first, taken out.
    pub(super) fn lists(&self) -> Vec<Vec<String>> {
        std::iter::from_fn(|| self.lists.pop()).collect()
    }

    /// The relationship writes applied so far, oldest first, taken out.
    pub(super) fn take_writes(&self) -> Vec<(bool, String, String)> {
        std::iter::from_fn(|| self.writes.pop()).collect()
    }

    pub(super) fn holds(&self, doc_id: &str, subject: &Did) -> bool {
        self.granted(doc_id, subject.as_str())
    }

    pub(super) fn manages(&self, requestor: &Did, doc_id: &str) -> bool {
        self.owner(doc_id).as_ref() == Some(requestor)
            || self
                .managers
                .contains_key(&(doc_id.to_string(), requestor.to_string()))
    }

    /// Apply one relationship write as the provider decides it.
    fn write(
        &self,
        add: bool,
        requestor: &Did,
        target: &Did,
        doc_id: &str,
        relation: &str,
    ) -> acp::Result<bool> {
        self.reachable()?;
        if let Some(error) = self.garbled.get(&()) {
            return Err(acp::Error::Storage(error));
        }
        if self.strict.load(Ordering::SeqCst) && !self.manages(requestor, doc_id) {
            return Err(acp::Error::NotManager {
                operation: "change relationship".into(),
            });
        }
        let key = (doc_id.to_string(), target.to_string());
        let held = if relation == MANAGER {
            &self.managers
        } else {
            &self.grants
        };
        let changed = if add {
            held.insert(key, ()).is_none()
        } else {
            held.remove(&key).is_some()
        };
        self.writes
            .push((add, doc_id.to_string(), target.to_string()));
        if self.lose_answer.swap(false, Ordering::SeqCst) {
            return Err(acp::Error::ProviderUnavailable("answer lost".into()));
        }
        Ok(changed)
    }

    fn granted(&self, doc_id: &str, subject: &str) -> bool {
        !self.archived.contains_key(doc_id)
            && self
                .grants
                .contains_key(&(doc_id.to_string(), subject.to_string()))
    }

    fn reachable(&self) -> acp::Result<()> {
        if self.down.load(Ordering::SeqCst) {
            return Err(acp::Error::ProviderUnavailable(
                "provider unreachable".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn owner(&self, doc_id: &str) -> Option<Did> {
        if self.archived.contains_key(doc_id) {
            return None;
        }
        self.owners.get(doc_id)
    }

    pub(super) fn registered_objects(&self) -> usize {
        self.owners.len()
    }
}

impl RemoteAcp {
    fn register_one(&self, identity: &Did, doc_id: &str) -> acp::Result<bool> {
        self.submissions.fetch_add(1, Ordering::SeqCst);
        self.reachable()?;
        self.others_register(identity);
        if self.refused_objects.contains_key(doc_id) {
            return Err(acp::Error::PermissionDenied(format!(
                "the policy refuses {doc_id}"
            )));
        }
        if self.refuse_registration.load(Ordering::SeqCst) {
            return Err(acp::Error::PermissionDenied(
                "no credentials for the creator".into(),
            ));
        }
        if self.garble_registration.load(Ordering::SeqCst) {
            return Err(acp::Error::Storage("code 13".into()));
        }
        if let Some(owner) = self
            .owners
            .insert_if_absent(doc_id.to_owned(), identity.clone())
        {
            if owner != *identity {
                return Err(acp::Error::DocumentAlreadyRegistered(doc_id.into()));
            }
            if self.refuse_held.load(Ordering::SeqCst) {
                return Err(acp::Error::Storage(format!(
                    "Vera: transaction error: {doc_id} is registered already"
                )));
            }
            return Ok(false);
        }
        self.registrations.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = self.registration_hook.get(&()) {
            hook();
        }
        Ok(true)
    }
}

#[async_trait::async_trait]
impl DocumentACP for RemoteAcp {
    fn bind_request(&self, context: &defra_core::RequestContext) -> Option<Arc<dyn DocumentACP>> {
        if context.bearer_names_request() {
            self.request_bound_binds.fetch_add(1, Ordering::SeqCst);
        } else if context.bearer_token_for(alice().as_str()).is_some() {
            self.plain_binds.fetch_add(1, Ordering::SeqCst);
        }
        None
    }

    async fn register_doc_object(
        &self,
        identity: &Did,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.register_one(identity, doc_id).map(|_| ())
    }

    async fn register_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
    ) -> acp::Result<()> {
        self.register_view_objects(identity, objects).await.result
    }

    async fn register_view_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
    ) -> acp::ViewRegistrationAnswer {
        let mut answer = acp::ViewRegistrationAnswer {
            result: Ok(()),
            created: Vec::new(),
            unattributed: Vec::new(),
            receipts: Vec::new(),
        };
        if objects.len() >= 2 {
            self.submissions.fetch_add(1, Ordering::SeqCst);
            self.lists.push(
                objects
                    .iter()
                    .map(|object| object.object_id.to_owned())
                    .collect(),
            );
            if let Err(error) = self.reachable() {
                answer.result = Err(acp::RegistrationFailure::new(0, error).into());
                return answer;
            }
            self.others_register(identity);
            let takes = !self.refuse_registration.load(Ordering::SeqCst)
                && !self.garble_registration.load(Ordering::SeqCst)
                && objects.iter().all(|object| {
                    !self.refused_objects.contains_key(object.object_id)
                        && !self.owners.contains_key(object.object_id)
                });
            if takes {
                for (index, object) in objects.iter().enumerate() {
                    match self
                        .owners
                        .insert_if_absent(object.object_id.to_owned(), identity.clone())
                    {
                        None => {
                            answer.created.push(index);
                            self.registrations.fetch_add(1, Ordering::SeqCst);
                        }
                        Some(owner) if owner == *identity => {}
                        Some(_) => {
                            answer.result = Err(acp::RegistrationFailure::new(
                                index,
                                acp::Error::DocumentAlreadyRegistered(object.object_id.into()),
                            )
                            .into());
                            return answer;
                        }
                    }
                }
                if let Some(hook) = self.registration_hook.get(&()) {
                    hook();
                }
                if self.lose_list_answer.swap(false, Ordering::SeqCst) {
                    // The fixture provider can still attribute the effects
                    // through its receipt even when the command answer is lost.
                    answer.result = Err(acp::RegistrationFailure::new(
                        0,
                        acp::Error::ProviderUnavailable("the answer was lost".into()),
                    )
                    .into());
                    if self.omit_lost_view_receipt.load(Ordering::SeqCst) {
                        answer.unattributed = std::mem::take(&mut answer.created);
                    }
                }
                return answer;
            }
        }
        for (index, object) in objects.iter().enumerate() {
            match self.register_one(identity, object.object_id) {
                Ok(true) => {
                    answer.created.push(index);
                    if objects.len() == 1 {
                        if let Some(receipt) = self.single_view_receipt.get() {
                            answer.receipts.push((index, *receipt));
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    answer.result = Err(acp::RegistrationFailure::new(index, error).into());
                    break;
                }
            }
        }
        answer
    }

    async fn undo_attributed_view_registration(
        &self,
        _actor: &Did,
        object: acp::AcpObject<'_>,
    ) -> acp::Result<()> {
        self.unregister_doc_object(object.policy_id, object.resource, object.object_id)
            .await
    }

    fn view_registration_batch_limit(&self) -> Option<std::num::NonZeroUsize> {
        self.view_journal.get()?;
        std::num::NonZeroUsize::new(16)
    }

    fn view_journal_id(&self) -> Option<acp::ViewJournalId> {
        self.view_journal.get().copied()
    }

    async fn register_bound_view_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
        attempts: &[acp::ViewRegistrationAttempt],
        dispatch: &dyn acp::ViewRegistrationDispatch,
    ) -> (
        acp::ViewRegistrationAnswer,
        Vec<acp::ViewRegistrationHandoff>,
    ) {
        let Some(journal) = self.view_journal_id() else {
            return (
                self.register_view_objects(identity, objects).await,
                Vec::new(),
            );
        };
        let list = attempts
            .iter()
            .find(|attempt| attempt.start == 0 && attempt.len == objects.len())
            .expect("one exact list is planned");
        let permit = dispatch
            .release(list.id, journal)
            .await
            .expect("the list is released");
        let answer = self.register_view_objects(identity, objects).await;
        assert!(answer.result.is_ok(), "fixture provider must execute");
        let handoff = acp::ViewRegistrationHandoff {
            id: permit.attempt,
            created: true,
            receipt: acp::VeraRegistrationReceipt {
                deployment: 7,
                submission: [17; 32],
                revision: 19,
                execution_block: Some([23; 32]),
                sequence: 3,
            },
        };
        self.view_handoffs.insert(handoff.id, handoff);
        (
            acp::ViewRegistrationAnswer {
                result: Err(acp::Error::ProviderUnavailable("bound answer lost".into())),
                created: Vec::new(),
                unattributed: (0..objects.len()).collect(),
                receipts: Vec::new(),
            },
            Vec::new(),
        )
    }

    async fn view_registration_outcome(
        &self,
        id: acp::AppAttemptId,
    ) -> acp::Result<acp::ViewRegistrationLookup> {
        Ok(self.view_handoffs.get(&id).map_or(
            acp::ViewRegistrationLookup::Unbound,
            acp::ViewRegistrationLookup::Settled,
        ))
    }

    async fn acknowledge_view_registration(
        &self,
        handoff: acp::ViewRegistrationHandoff,
    ) -> acp::Result<()> {
        self.view_ack_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(retained) = self.view_handoffs.remove(&handoff.id) {
            assert_eq!(retained, handoff);
            if self.lose_view_ack.swap(false, Ordering::SeqCst) {
                return Err(acp::Error::ProviderUnavailable(
                    "handoff acknowledgment lost".into(),
                ));
            }
        }
        Ok(())
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        self.reachable()?;
        Ok(self.owners.contains_key(doc_id))
    }

    async fn get_doc_owner(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<Option<Did>> {
        self.reachable()?;
        self.owner_lookups.fetch_add(1, Ordering::SeqCst);
        let owner = self.owner(doc_id);
        if let Some(hook) = self.owner_lookup_hook.get(&()) {
            hook();
        }
        if self.malformed_owner.load(Ordering::SeqCst) {
            return Err(acp::Error::Storage("invalid owner DID".into()));
        }
        Ok(owner)
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        _permission: DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        self.reachable()?;
        self.access_checks.fetch_add(1, Ordering::SeqCst);
        if self.archived.contains_key(doc_id) {
            return Ok(false);
        }
        Ok(match (self.owners.get(doc_id), identity) {
            (None, _) => true,
            (Some(_), _) if self.granted(doc_id, "*") => true,
            (Some(owner), Identity::Authenticated(did)) => {
                *did == owner || self.granted(doc_id, did.as_str())
            }
            (Some(_), _) => false,
        })
    }

    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        self.write(true, requestor, target, doc_id, relation)
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        self.write(false, requestor, target, doc_id, relation)
    }

    async fn check_named_permission(
        &self,
        subject: &Did,
        permission: &str,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        self.named_checks.fetch_add(1, Ordering::SeqCst);
        self.reachable()?;
        Ok(permission == MANAGER
            && self
                .managers
                .contains_key(&(doc_id.to_string(), subject.to_string())))
    }

    /// A requester who neither owns the document nor manages its relations
    /// is refused alike, registered or not, as vera.rs refuses one.
    async fn observe_actor_relationship(
        &self,
        observation: acp::ActorRelationshipObservation<'_>,
    ) -> acp::Result<bool> {
        self.reachable()?;
        if !self.manages(observation.requester, observation.document) {
            return Err(acp::Error::NotManager {
                operation: "observe relationship".into(),
            });
        }
        let key = (
            observation.document.to_string(),
            observation.target.to_string(),
        );
        let held = if observation.relation == MANAGER {
            self.managers.contains_key(&key)
        } else {
            self.grants.contains_key(&key)
        };
        if let Some(hook) = self.observing.get(&()) {
            hook().await;
        }
        Ok(held)
    }

    fn is_foreign_policy(&self, _policy_id: &str) -> bool {
        self.foreign.load(Ordering::SeqCst)
    }

    fn canonical_actor(&self, did: &Did) -> Did {
        self.spellings
            .get(did.as_str())
            .unwrap_or_else(|| did.clone())
    }

    fn owed_authority(&self, actor: &Did) -> acp::Result<acp::OwedAuthority> {
        if !self.credentials.load(Ordering::SeqCst) || self.keys.contains_key(actor.as_str()) {
            return Ok(acp::OwedAuthority::NodeKey);
        }
        match self.delegations.get(actor.as_str()) {
            Some(token) => Ok(acp::OwedAuthority::Delegation { token }),
            None => Err(acp::Error::OwedAuthorityUnavailable {
                actor: actor.to_string(),
                reason: "no key and no delegation".into(),
            }),
        }
    }

    fn stages_archive_on_delete(&self) -> bool {
        self.archives.load(Ordering::SeqCst)
    }

    /// Only the object's owner archives it, as vera.rs decides.
    async fn archive_doc_object(
        &self,
        actor: &Did,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<()> {
        self.reachable()?;
        if self.owner(doc_id).as_ref() != Some(actor) {
            return Err(acp::Error::NotOwner {
                operation: "archive object".into(),
            });
        }
        self.archived.insert(doc_id.to_string(), ());
        Ok(())
    }

    fn command_authority(
        &self,
        actor: &Did,
        command: acp::ProviderCommand<'_>,
    ) -> acp::Result<acp::OwedAuthority> {
        if let acp::ProviderCommand::Relationship { tuple, op } = command {
            if let acp::OwedSubject::Actor { did } = &tuple.subject {
                let key = (
                    actor.to_string(),
                    tuple.object.clone(),
                    did.to_string(),
                    op == acp::OwedOp::Delete,
                );
                if let Some(token) = self.bound.get(&key) {
                    return Ok(acp::OwedAuthority::Delegation { token });
                }
            }
        }
        self.owed_authority(actor)
    }

    fn owed_journal(&self) -> Option<Arc<dyn acp::OwedJournal>> {
        self.journal.get().cloned()
    }

    async fn submit_owed_change(&self, change: &acp::OwedChange) -> acp::Submission {
        if self.unsendable.load(Ordering::SeqCst)
            || self.unsigned.contains_key(change.actor.as_str())
        {
            return acp::Submission::NotSent {
                reason: "the node could not sign the request".into(),
            };
        }
        if self.credentials.load(Ordering::SeqCst) {
            let usable = match &change.authority {
                acp::OwedAuthority::NodeKey => self.keys.contains_key(change.actor.as_str()),
                acp::OwedAuthority::Delegation { token } => !self.expired.contains_key(token),
            };
            if !usable {
                return acp::Submission::AwaitingAuthority {
                    reason: "the recorded authority no longer holds".into(),
                };
            }
        }
        if let Some(took) = self.slow_submits.get(&change.tuple.object) {
            workers::delay(took).unwrap().await.unwrap();
        }
        acp::outbox::submit_relationship(self, change).await
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<()> {
        self.reachable()?;
        if let Some(hook) = self.unregistration_hook.get(&()) {
            hook().await;
        }
        // A provider that archives on delete keeps the object until its
        // archive lands, as vera.rs does.
        if !self.archives.load(Ordering::SeqCst) {
            self.owners.remove(doc_id);
        }
        Ok(())
    }
}

pub(super) fn alice() -> Did {
    Did::new("did:key:z6MkalicE").unwrap()
}

pub(super) fn bob() -> Did {
    Did::new("did:key:z6MkboB").unwrap()
}

pub(super) fn mallory() -> Did {
    Did::new("did:key:z6MkmallorY").unwrap()
}

/// The provider as every reader and writer sees it.
pub(super) fn gate(
    remote: &Arc<RemoteAcp>,
    store: Arc<RegolithStore>,
) -> Arc<acp::ExternalDocumentAcp> {
    Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store))
}

pub(super) type Runner = QueryRunner;

pub(super) struct Node {
    pub(super) db: Arc<DB>,
    pub(super) runner: Runner,
    pub(super) registry: Arc<DbTransactionRegistry>,
}

pub(super) async fn node(
    store: Arc<RegolithStore>,
    acp: Arc<dyn DocumentACP>,
    create_schema: bool,
) -> Node {
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    if create_schema {
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
    }
    db.set_document_acp(acp.clone());
    let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::clone(&registry),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(&db))))
    .with_acp(acp);
    Node {
        db,
        runner,
        registry,
    }
}

pub(super) fn request(query: &str, identity: Option<Did>) -> QueryRequest {
    let mut request = QueryRequest::new(query);
    request.identity = identity;
    request
}

/// The names `identity` can read.
pub(super) async fn readable(runner: &Runner, identity: Option<Did>) -> Vec<String> {
    let response = runner
        .execute(request("{ Users { name } }", identity))
        .await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    let mut names: Vec<String> = response.data.unwrap()["Users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

async fn create_in_txn(runner: &Runner, identity: Did, name: &str) -> String {
    let handle = runner.begin_txn(false).await.unwrap();
    let response = runner
        .execute_in_txn(
            request(
                &format!(r#"mutation {{ add_Users(input: {{name: "{name}"}}) {{ _docID }} }}"#),
                Some(identity),
            ),
            &handle,
        )
        .await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    let doc_id = response.data.unwrap()["add_Users"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string();
    // The registration may fail after the durable commit; the document stays.
    let _ = runner.commit_txn(&handle).await;
    doc_id
}

#[test]
fn creating_a_branchable_view_settles_its_external_registration() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let context = defra_core::RequestContext::default()
            .with_identity(Some(alice().to_string()));
        let views = node.registry.add_view(
            &context,
            "Users { name }",
            r#"type UserView @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#,
            None,
            Default::default(),
        ).await.unwrap();
        assert_eq!(remote.owner(&views[0].collection_id), Some(alice()));
        assert_eq!(remote.registrations.load(Ordering::SeqCst), 1);
        assert!(node.db.get_collection("UserView").unwrap().is_some());
    })
    .unwrap();
}

#[test]
fn a_failed_branchable_view_undoes_its_external_registration() {
    branchable_materialized_view_refresh(true);
}

#[test]
fn a_branchable_view_completes_one_action_across_registration_attempts() {
    branchable_materialized_view_refresh(false);
}

fn branchable_materialized_view_refresh(refuse_write: bool) {
    workers::block_on(async move {
        let armed = Arc::new(AtomicBool::new(false));
        let refused = Arc::clone(&armed);
        let view_name = CollectionNameKey::new("UserView").bytes();
        let store = Arc::new(FailingWriteStore::in_memory(Arc::new(move |key, value| {
            if refused.load(Ordering::SeqCst)
                && value.is_some()
                && key.strip_prefix(b"s") == Some(&view_name[..])
            {
                return Err(storage::Error::Other("view name write refused".into()));
            }
            Ok(())
        })));
        let remote = RemoteAcp::new();
        let requested = Arc::clone(&armed);
        remote.on_registration(Arc::new(move || requested.store(refuse_write, Ordering::SeqCst)));
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let mut db = DB::open_from_arc(store).await.unwrap();
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        db.set_event_bus(bus.clone());
        let db = Arc::new(db);
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        let context = defra_core::RequestContext::default()
            .with_identity(Some(alice().to_string()));
        let mut events = bus.subscribe(&[EventName::ActionExecution]);
        let result = registry
            .add_view(
                &context,
                "Users { name }",
                r#"type UserView @storage(mode: Materialized) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#,
                None,
                Default::default(),
            )
            .await;
        let visible = db.get_collection("UserView").unwrap().is_some();
        // No build starts before the views commit, so a refused add leaves
        // no action and announces none.
        if refuse_write {
            assert!(result.unwrap_err().to_string().contains("view name write refused"));
            assert!(!visible);
            assert_eq!(remote.registered_objects(), 0);
            assert!(db.list_actions().await.unwrap().is_empty());
            assert_eq!(remote.registrations.load(Ordering::SeqCst), 1);
            assert!(events.try_recv().is_err());
            return;
        }
        let (status, collection_id) = {
            let views = result.unwrap();
            assert!(visible);
            assert_eq!(remote.owner(&views[0].collection_id), Some(alice()));
            assert!(db.list_actions().await.unwrap().is_empty());
            (ActionStatus::COMPLETED, views[0].collection_id.clone())
        };
        assert_eq!(remote.registrations.load(Ordering::SeqCst), 1);
        for status in [ActionStatus::IN_PROGRESS, status] {
            let event = events.try_recv().unwrap();
            let execution = event.as_action_execution().unwrap();
            assert_eq!(execution.collection_id, collection_id);
            assert_eq!(execution.action, Action::REFRESH_DATASTORE);
            assert_eq!(execution.status, status);
        }
        assert!(events.try_recv().is_err());
    })
    .unwrap();
}

/// A view's refresh announces COMPLETED only once its transaction commits:
/// an attempt that conflicts at commit and is run again announces nothing.
#[test]
fn a_view_attempt_that_conflicts_at_commit_announces_completion_once() {
    use storage::corekv::{Store as _, Writer as _};
    workers::block_on(async {
        let fired = Arc::new(AtomicBool::new(false));
        // Weak, as the store owns this callback: a strong reference would keep
        // the store alive past the test.
        let cell: Arc<regolith::sync::OnceCell<std::sync::Weak<FailingWriteStore>>> =
            Arc::new(regolith::sync::OnceCell::new());
        let status_prefix = storage::keys::systemstore::ActionStatusKey::prefix();
        let (trigger, rival_store) = (Arc::clone(&fired), Arc::clone(&cell));
        let store = Arc::new(FailingWriteStore::in_memory(Arc::new(move |key, value| {
            let is_status = key
                .strip_prefix(b"s")
                .is_some_and(|key| key.starts_with(&status_prefix));
            // The attempt that holds the lease clears the action record: commit a
            // rival write to that key first, so this attempt conflicts at commit.
            if value.is_none() && is_status && !trigger.swap(true, Ordering::SeqCst) {
                let store = rival_store.get().unwrap().upgrade().unwrap();
                let key = key.to_vec();
                std::thread::spawn(move || {
                    workers::block_on(async move {
                        let txn = store.new_txn(false).await.unwrap();
                        txn.set_shared(&key, b"rival").await.unwrap();
                        txn.commit().await.unwrap();
                    })
                    .unwrap();
                })
                .join()
                .unwrap();
            }
            Ok(())
        })));
        cell.set(Arc::downgrade(&store)).ok();
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        let mut db = DB::open_from_arc(store).await.unwrap();
        db.set_event_bus(Arc::clone(&bus));
        let db = Arc::new(db);
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();
        let mut events = bus.subscribe(&[EventName::ActionExecution]);
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        registry
            .add_view(
                &defra_core::RequestContext::default(),
                "Users { name }",
                "type UserView @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        assert!(fired.load(Ordering::SeqCst), "the rival write never ran");
        let mut statuses = Vec::new();
        while let Ok(event) = events.try_recv() {
            let execution = event.as_action_execution().unwrap();
            statuses.push((execution.action, execution.status));
        }
        assert_eq!(
            statuses,
            vec![
                (Action::REFRESH_DATASTORE, ActionStatus::IN_PROGRESS),
                (Action::REFRESH_DATASTORE, ActionStatus::COMPLETED),
            ],
            "a conflicting attempt must not announce completion"
        );
    })
    .unwrap();
}

#[test]
fn an_upsert_that_updates_a_public_document_never_registers_its_caller() {
    workers::block_on(async {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let remote = RemoteAcp::new();
    let node = node(store.clone(), gate(&remote, store), true).await;
    let created = node
        .runner
        .execute(request(
            r#"mutation { add_Users(input: {name: "open"}) { _docID } }"#,
            None,
        ))
        .await;
    assert!(!created.has_errors(), "{:?}", created.errors);
    let doc_id = created.data.unwrap()["add_Users"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string();

    let handle = node.runner.begin_txn(false).await.unwrap();
    let upserted = node
        .runner
        .execute_in_txn(
            request(
                r#"mutation {
                    upsert_Users(filter: {name: {_eq: "open"}}, add: {name: "fresh"}, update: {name: "taken"}) { _docID name }
                }"#,
                Some(bob()),
            ),
            &handle,
        )
        .await;
    assert!(!upserted.has_errors(), "{:?}", upserted.errors);
    assert_eq!(upserted.data.unwrap()["upsert_Users"][0]["_docID"], doc_id);
    node.runner.commit_txn(&handle).await.unwrap();

    assert_eq!(
        remote.owner(&doc_id),
        None,
        "the upsert took the document over"
    );
    assert_eq!(readable(&node.runner, Some(mallory())).await, ["taken"]);
})
    .unwrap()
}

#[test]
fn a_failed_registration_keeps_the_document_private_until_a_redrive_settles_it() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let gate = gate(&remote, store.clone());
        let node = node(store, gate.clone(), true).await;
        remote.down.store(true, Ordering::SeqCst);

        let doc_id = create_in_txn(&node.runner, alice(), "secret").await;
        let autocommit = node
            .runner
            .execute(request(
                r#"mutation { add_Users(input: {name: "also secret"}) { _docID } }"#,
                Some(alice()),
            ))
            .await;
        drop(autocommit);

        assert_eq!(remote.owner(&doc_id), None);
        assert!(readable(&node.runner, Some(mallory())).await.is_empty());
        assert!(readable(&node.runner, None).await.is_empty());
        assert_eq!(
            readable(&node.runner, Some(alice())).await,
            ["also secret", "secret"]
        );

        remote.down.store(false, Ordering::SeqCst);
        let report = gate.redrive_owed().await.unwrap();
        assert_eq!((report.settled, report.failed), (2, 0));
        assert_eq!(remote.owner(&doc_id), Some(alice()));
        assert!(readable(&node.runner, Some(mallory())).await.is_empty());
        assert_eq!(
            readable(&node.runner, Some(alice())).await,
            ["also secret", "secret"]
        );
        assert_eq!(
            gate.redrive_owed().await.unwrap(),
            acp::RedriveReport::default()
        );
    })
    .unwrap()
}

#[test]
fn a_crash_before_registration_is_settled_by_the_redrive_at_the_next_open() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let remote = RemoteAcp::new();
        let doc_id = {
            let store = Arc::new(RegolithStore::open(dir.path()).unwrap());
            let node = node(store.clone(), gate(&remote, store), true).await;
            remote.down.store(true, Ordering::SeqCst);
            let doc_id = create_in_txn(&node.runner, alice(), "before crash").await;
            node.db.close().await.unwrap();
            doc_id
        };
        remote.down.store(false, Ordering::SeqCst);
        assert_eq!(remote.owner(&doc_id), None);

        let store = Arc::new(RegolithStore::open(dir.path()).unwrap());
        let gate = gate(&remote, store.clone());
        let node = node(store, gate.clone(), false).await;
        assert!(readable(&node.runner, Some(mallory())).await.is_empty());
        let report = gate.redrive_owed().await.unwrap();
        assert_eq!((report.settled, report.failed), (1, 0));
        assert_eq!(remote.owner(&doc_id), Some(alice()));
        assert_eq!(remote.registrations.load(Ordering::SeqCst), 1);
        assert!(readable(&node.runner, Some(mallory())).await.is_empty());
        assert_eq!(
            readable(&node.runner, Some(alice())).await,
            ["before crash"]
        );
    })
    .unwrap()
}
