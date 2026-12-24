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
//! must follow what it was admitted on ([`CreateBasis`]): see `external/held.rs`
//! (`proofs/lean/OwedCreate.lean`, `proofs/tla/OwedParent.tla`).

use std::sync::atomic::{AtomicUsize, Ordering};

use datastore::NamespaceView;
use defra_core::thread_bounds::MaybeBoxFuture;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use serde::{Deserialize, Serialize};

use crate::create_decision::{linked, CreateCheck};
use crate::outbox::{live_adds, OwedChange, OwedState, OwedSubject, OwedTuple};
use crate::pending::{PendingRegistration, PendingRegistrations};
use crate::{
    DerivedRelationship, DocumentACP, Identity, OwedDenial, OwedDenials, Policy,
    RelationExpression, Result,
};

/// How deep one decision may follow names and owed objects.
pub(crate) const MAX_DEPTH: usize = 32;
/// How many names one decision may look at, whatever its policy's shape.
const MAX_STEPS: usize = 1024;

/// The owed records a create was admitted on: its registration is sent once
/// they are settled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateBasis {
    /// The resource and ID of each object whose registration counted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registrations: Vec<(String, String)>,
    /// The sequence of each relationship change that counted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<u64>,
}

impl CreateBasis {
    pub(crate) fn is_empty(&self) -> bool {
        self.registrations.is_empty() && self.changes.is_empty()
    }

    fn and(&mut self, other: Self) {
        for object in other.registrations {
            if !self.registrations.contains(&object) {
                self.registrations.push(object);
            }
        }
        for change in other.changes {
            if !self.changes.contains(&change) {
                self.changes.push(change);
            }
        }
    }

    /// Whether it waits for less than `other`: a change may wait for its
    /// actor, so it weighs more than any registration.
    fn is_less_than(&self, other: &Self) -> bool {
        (self.changes.len(), self.registrations.len())
            < (other.changes.len(), other.registrations.len())
    }
}

/// What the owed records say of a create, before the provider is asked about
/// the objects it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwedAnswer {
    /// They admit nobody here.
    No,
    /// They admit the actor, on the owed changes of these sequences.
    Yes(Vec<u64>),
    /// What the record of this owed object says.
    Under((String, String), Box<OwedAnswer>),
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
    /// What the admission rests on when the actor is admitted, given the
    /// provider's answers through `certified`. The provider is asked only
    /// where the records do not admit the actor on registrations alone, and
    /// what it does not answer admits nobody and hides no admission.
    pub fn resolve<F, E>(&self, certified: &mut F) -> std::result::Result<Option<CreateBasis>, E>
    where
        F: CertifiedCheck<E>,
    {
        Ok(match self {
            Self::No => None,
            Self::Yes(changes) => Some(CreateBasis {
                registrations: Vec::new(),
                changes: changes.clone(),
            }),
            Self::Under(object, answer) => answer.resolve(certified)?.map(|mut basis| {
                basis.and(CreateBasis {
                    registrations: vec![object.clone()],
                    changes: Vec::new(),
                });
                basis
            }),
            Self::Ask(check) => certified(check)?.then(CreateBasis::default),
            Self::Any(parts) => return Self::any(parts, certified),
            Self::All(parts) => {
                let mut all = CreateBasis::default();
                for part in Self::records_first(parts) {
                    let Some(basis) = part.resolve(certified)? else {
                        return Ok(None);
                    };
                    all.and(basis);
                }
                Some(all)
            }
            Self::Except(base, subtract) => match base.resolve(certified)? {
                Some(basis) if subtract.resolve(certified)?.is_none() => Some(basis),
                _ => None,
            },
        })
    }

    fn any<F, E>(
        parts: &[OwedAnswer],
        certified: &mut F,
    ) -> std::result::Result<Option<CreateBasis>, E>
    where
        F: CertifiedCheck<E>,
    {
        let mut best: Option<CreateBasis> = None;
        let mut unanswered = None;
        for part in Self::records_first(parts) {
            if part.asks() && best.as_ref().is_some_and(|best| best.changes.is_empty()) {
                break;
            }
            match part.resolve(certified) {
                Ok(Some(basis)) => {
                    if best.as_ref().is_none_or(|best| basis.is_less_than(best)) {
                        best = Some(basis);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    unanswered.get_or_insert(error);
                }
            }
        }
        match (best, unanswered) {
            (None, Some(error)) => Err(error),
            (best, _) => Ok(best),
        }
    }

    /// The parts the records alone answer, then those the provider is asked
    /// about.
    fn records_first(parts: &[OwedAnswer]) -> impl Iterator<Item = &OwedAnswer> {
        let recorded = parts.iter().filter(|part| !part.asks());
        recorded.chain(parts.iter().filter(|part| part.asks()))
    }

    /// Whether the provider is asked for any of it.
    fn asks(&self) -> bool {
        match self {
            Self::Ask(_) => true,
            Self::No | Self::Yes(_) => false,
            Self::Under(_, answer) => answer.asks(),
            Self::Any(parts) | Self::All(parts) => parts.iter().any(Self::asks),
            Self::Except(base, subtract) => base.asks() || subtract.asks(),
        }
    }

    /// Whether the provider alone answers it.
    fn is_certified(&self) -> bool {
        match self {
            Self::Ask(_) => true,
            Self::No | Self::Yes(_) | Self::Under(..) => false,
            Self::Any(parts) | Self::All(parts) => parts.iter().all(Self::is_certified),
            Self::Except(base, subtract) => base.is_certified() && subtract.is_certified(),
        }
    }
}

/// Every name a decision of `create` may ask of an object, the holders of the
/// relations `usersets` included: a grant of any other name admitted nobody
/// (`an_unasked_name_changes_nothing` in `proofs/lean/OwedCreate.lean`).
pub(crate) fn asked_names<'a, I>(
    policy: &Policy,
    create: &str,
    usersets: I,
) -> Result<RapidHashSet<String>>
where
    I: Iterator<Item = &'a str>,
{
    let mut left: Vec<String> = usersets.map(str::to_owned).collect();
    name_all(&crate::create_decision::parse(create)?, &mut left);
    let mut asked = RapidHashSet::new();
    while let Some(name) = left.pop() {
        if asked.contains(&name) {
            continue;
        }
        for resource in &policy.resources {
            if let Some(declared) = resource.get_relation(&name) {
                name_all(&declared.expression, &mut left);
            }
        }
        asked.insert(name);
    }
    Ok(asked)
}

fn name_all(expression: &RelationExpression, out: &mut Vec<String>) {
    match expression {
        RelationExpression::ComputedUserset { relation } => out.push(relation.clone()),
        RelationExpression::TupleToUserset {
            tuple_relation,
            computed_relation,
        } => out.extend([tuple_relation.clone(), computed_relation.clone()]),
        RelationExpression::FixedTargetUserset {
            computed_relation, ..
        } => out.push(computed_relation.clone()),
        RelationExpression::Union(parts) | RelationExpression::Intersection(parts) => {
            for part in parts {
                name_all(part, out);
            }
        }
        RelationExpression::Difference { base, subtract } => {
            name_all(base, out);
            name_all(subtract, out);
        }
        _ => {}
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
        let answer = self.named(&owed, name, owns, depth).await?;
        Ok(OwedAnswer::Under(
            (resource.to_owned(), object.to_owned()),
            Box::new(answer),
        ))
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
