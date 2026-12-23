//! Whether an actor may create a document under an object whose registration
//! this node still owes an external provider.
//!
//! The provider has no certified state for such an object, so what the node
//! recorded when the object was made decides, read in the create's own
//! transaction: its creator is its owner, its registration's relationships
//! are its relationships, and a grant its creator staged and the provider
//! was not sent yet holds. The record counts only while it waits for its
//! first answer with a credential of its creator. The read is validated, so
//! a registration that settles meanwhile aborts the create, which is then
//! decided on certified state. Objects the provider holds are left to the
//! caller to ask about ([`OwedAnswer::resolve`]).
//!
//! The provider decides again at registration, so the child's registration
//! must follow what it was admitted on: see `external/held.rs`
//! (`proofs/lean/OwedCreate.lean`, `proofs/tla/OwedParent.tla`).

use std::sync::atomic::{AtomicUsize, Ordering};

use datastore::NamespaceView;
use defra_core::thread_bounds::MaybeBoxFuture;
use identity::Did;

use crate::create_decision::{linked, CreateCheck};
use crate::outbox::{live_adds, OwedChange, OwedState, OwedSubject, OwedTuple};
use crate::pending::{PendingRegistration, PendingRegistrations};
use crate::{
    DerivedRelationship, DocumentACP, Identity, OwedDenial, OwedDenials, Policy,
    RelationExpression, Result,
};

/// How deep one decision may follow names and owed objects.
const MAX_DEPTH: usize = 32;
/// How many names one decision may look at, whatever its policy's shape.
const MAX_STEPS: usize = 1024;

/// What the owed records say of a create, before the provider is asked about
/// the objects it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwedAnswer {
    /// They admit nobody here.
    No,
    /// They admit the actor, on the owed changes of these sequences.
    Yes(Vec<u64>),
    /// The provider holds the object: it answers.
    Ask(CreateCheck),
    /// Admitted when any part is.
    Any(Vec<OwedAnswer>),
    /// Admitted when every part is.
    All(Vec<OwedAnswer>),
    /// Admitted when the first is and the second is not. The second rests on
    /// no owed record.
    Except(Box<OwedAnswer>, Box<OwedAnswer>),
}

/// Answers one check on an object the provider holds.
pub trait CertifiedCheck<E>: FnMut(&CreateCheck) -> std::result::Result<bool, E> {}

impl<F, E> CertifiedCheck<E> for F where F: FnMut(&CreateCheck) -> std::result::Result<bool, E> {}

impl OwedAnswer {
    /// `Some` when the actor is admitted, with the owed changes the admission
    /// rests on, given the provider's answers through `certified`.
    pub fn resolve<F, E>(&self, certified: &mut F) -> std::result::Result<Option<Vec<u64>>, E>
    where
        F: CertifiedCheck<E>,
    {
        Ok(match self {
            Self::No => None,
            Self::Yes(changes) => Some(changes.clone()),
            Self::Ask(check) => certified(check)?.then(Vec::new),
            Self::Any(parts) => {
                // The part that waits for the fewest changes.
                let mut best: Option<Vec<u64>> = None;
                for part in parts {
                    if let Some(changes) = part.resolve(certified)? {
                        if best.as_ref().is_none_or(|best| changes.len() < best.len()) {
                            best = Some(changes);
                        }
                    }
                }
                best
            }
            Self::All(parts) => {
                let mut all = Vec::new();
                for part in parts {
                    let Some(changes) = part.resolve(certified)? else {
                        return Ok(None);
                    };
                    for change in changes {
                        if !all.contains(&change) {
                            all.push(change);
                        }
                    }
                }
                Some(all)
            }
            Self::Except(base, subtract) => match base.resolve(certified)? {
                Some(changes) if subtract.resolve(certified)?.is_none() => Some(changes),
                _ => None,
            },
        })
    }

    /// Whether the provider alone answers it.
    fn is_certified(&self) -> bool {
        match self {
            Self::Ask(_) => true,
            Self::No | Self::Yes(_) => false,
            Self::Any(parts) | Self::All(parts) => parts.iter().all(Self::is_certified),
            Self::Except(base, subtract) => base.is_certified() && subtract.is_certified(),
        }
    }
}

/// One actor's creates under one policy, decided on what the node owes as
/// one transaction sees it.
pub struct OwedCreate<'a> {
    view: &'a NamespaceView,
    provider: &'a dyn DocumentACP,
    policy: &'a Policy,
    actor: Did,
    steps: AtomicUsize,
}

type Answering<'f> = MaybeBoxFuture<'f, Result<OwedAnswer>>;

impl<'a> OwedCreate<'a> {
    /// `view` is the transaction's ACP namespace.
    pub fn new(
        view: &'a NamespaceView,
        provider: &'a dyn DocumentACP,
        policy: &'a Policy,
        actor: &Did,
    ) -> Self {
        Self {
            view,
            provider,
            policy,
            actor: provider.canonical_actor(actor),
            steps: AtomicUsize::new(0),
        }
    }

    /// The answer of `create` over `derived`, or `None` when the provider
    /// holds, as far as the node knows, every object it names.
    pub async fn decide(
        &self,
        create: &str,
        derived: &[DerivedRelationship],
    ) -> Result<Option<OwedAnswer>> {
        let mut owes = false;
        for link in derived {
            owes = owes
                || self
                    .owed(&link.target_resource, &link.target_doc_id)
                    .await?
                    .is_some();
        }
        if !owes {
            return Ok(None);
        }
        let create = crate::create_decision::parse(create)?;
        self.collection_create(&create, derived).await.map(Some)
    }

    async fn owed(&self, resource: &str, object: &str) -> Result<Option<PendingRegistration>> {
        PendingRegistrations::new(self.view)
            .get(&self.policy.id, resource, object)
            .await
    }

    /// `create` itself: only arrows admit in it, as in
    /// [`crate::create_decision::admits`].
    fn collection_create<'f>(
        &'f self,
        create: &'f RelationExpression,
        derived: &'f [DerivedRelationship],
    ) -> Answering<'f> {
        Box::pin(async move {
            Ok(match create {
                RelationExpression::TupleToUserset {
                    tuple_relation,
                    computed_relation,
                } => {
                    self.through(derived, tuple_relation, computed_relation, 0)
                        .await?
                }
                RelationExpression::Union(parts) => {
                    let mut answers = Vec::with_capacity(parts.len());
                    for part in parts {
                        answers.push(self.collection_create(part, derived).await?);
                    }
                    OwedAnswer::Any(answers)
                }
                RelationExpression::Intersection(parts) => {
                    let mut answers = Vec::with_capacity(parts.len());
                    for part in parts {
                        answers.push(self.collection_create(part, derived).await?);
                    }
                    OwedAnswer::All(answers)
                }
                RelationExpression::Difference { base, subtract } => {
                    let subtract = self.collection_create(subtract, derived).await?;
                    // An owed record may lack what the provider would
                    // subtract, so it subtracts everybody.
                    if !subtract.is_certified() {
                        return Ok(OwedAnswer::No);
                    }
                    let base = self.collection_create(base, derived).await?;
                    OwedAnswer::Except(Box::new(base), Box::new(subtract))
                }
                _ => OwedAnswer::No,
            })
        })
    }

    async fn through(
        &self,
        links: &[DerivedRelationship],
        relation: &str,
        computed: &str,
        depth: usize,
    ) -> Result<OwedAnswer> {
        let mut answers = Vec::new();
        for link in linked(links, relation) {
            answers.push(
                self.on_object(&link.target_resource, &link.target_doc_id, computed, depth)
                    .await?,
            );
        }
        Ok(OwedAnswer::Any(answers))
    }

    /// Whether the actor holds `name` on `object`.
    async fn on_object(
        &self,
        resource: &str,
        object: &str,
        name: &str,
        depth: usize,
    ) -> Result<OwedAnswer> {
        let Some(owed) = self.owed(resource, object).await? else {
            return Ok(OwedAnswer::Ask(CreateCheck {
                computed: name.to_owned(),
                resource: resource.to_owned(),
                object: object.to_owned(),
            }));
        };
        if depth >= MAX_DEPTH || !owed.vouches() {
            return Ok(OwedAnswer::No);
        }
        let owns = self.provider.canonical_actor(&owed.creator) == self.actor;
        let denial = OwedDenials::new(self.view)
            .on(
                self.provider,
                &Identity::Authenticated(self.actor.clone()),
                &self.policy.id,
                resource,
                object,
            )
            .await?;
        match denial {
            OwedDenial::None => {}
            OwedDenial::UnlessOwner if owns => {}
            _ => return Ok(OwedAnswer::No),
        }
        self.named(&owed, name, owns, depth).await
    }

    /// The relation or permission `name` of the owed object's resource.
    fn named<'f>(
        &'f self,
        owed: &'f PendingRegistration,
        name: &'f str,
        owns: bool,
        depth: usize,
    ) -> Answering<'f> {
        Box::pin(async move {
            if name == crate::relation::OWNER_RELATION {
                return Ok(if owns {
                    OwedAnswer::Yes(Vec::new())
                } else {
                    OwedAnswer::No
                });
            }
            let Some(declared) = self
                .policy
                .get_resource(&owed.resource_name)
                .and_then(|resource| resource.get_relation(name))
            else {
                return Ok(OwedAnswer::No);
            };
            if declared.expression == RelationExpression::This {
                return self.granted(owed, name).await;
            }
            self.expression(owed, &declared.expression, owns, depth + 1)
                .await
        })
    }

    fn expression<'f>(
        &'f self,
        owed: &'f PendingRegistration,
        expression: &'f RelationExpression,
        owns: bool,
        depth: usize,
    ) -> Answering<'f> {
        Box::pin(async move {
            // A permission may name itself through others.
            if depth >= MAX_DEPTH || self.steps.fetch_add(1, Ordering::Relaxed) >= MAX_STEPS {
                return Ok(OwedAnswer::No);
            }
            Ok(match expression {
                RelationExpression::ComputedUserset { relation } => {
                    self.named(owed, relation, owns, depth).await?
                }
                RelationExpression::TupleToUserset {
                    tuple_relation,
                    computed_relation,
                } => {
                    self.through(
                        &owed.relationships,
                        tuple_relation,
                        computed_relation,
                        depth + 1,
                    )
                    .await?
                }
                RelationExpression::Union(parts) => {
                    let mut answers = Vec::with_capacity(parts.len());
                    for part in parts {
                        answers.push(self.expression(owed, part, owns, depth).await?);
                    }
                    OwedAnswer::Any(answers)
                }
                RelationExpression::Intersection(parts) => {
                    let mut answers = Vec::with_capacity(parts.len());
                    for part in parts {
                        answers.push(self.expression(owed, part, owns, depth).await?);
                    }
                    OwedAnswer::All(answers)
                }
                // A difference included: the record may lack what the
                // provider would subtract.
                _ => OwedAnswer::No,
            })
        })
    }

    /// Whether the owed object's creator granted the actor `relation`, by a
    /// change that waits for its first answer and nothing takes back.
    async fn granted(&self, owed: &PendingRegistration, relation: &str) -> Result<OwedAnswer> {
        let tuple = OwedTuple {
            policy_id: owed.policy_id.clone(),
            resource: owed.resource_name.clone(),
            object: owed.doc_id.clone(),
            relation: relation.to_owned(),
            subject: OwedSubject::Actor {
                did: self.actor.clone(),
            },
        };
        let creator = self.provider.canonical_actor(&owed.creator);
        let grant = live_adds(self.view, &tuple)
            .await?
            .into_iter()
            .find(|change: &OwedChange| {
                change.state == OwedState::Staged
                    && change.attempts == 0
                    && self.provider.canonical_actor(&change.actor) == creator
            });
        Ok(match grant {
            Some(grant) => OwedAnswer::Yes(vec![grant.seq]),
            None => OwedAnswer::No,
        })
    }
}

#[cfg(test)]
#[path = "owed_create_tests.rs"]
mod tests;
