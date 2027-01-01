//! Registrations a create owes an external ACP provider.
//!
//! An external provider (Vera) cannot join the create's transaction, so the
//! create writes a record of the registration it owes into that transaction.
//! The record commits with the document: until the provider confirms the
//! registration and the record is cleared, the document is readable only by
//! its creator, and a crash or a failed provider call leaves the record for a
//! redrive to complete. A record exists only for a document its transaction
//! created, so an upsert that found an existing document owes nothing.
//!
//! The record says what lets the node send the registration as the creator
//! ([`PendingRegistration::authority`]), so a later submission needs nothing
//! from the request that made the create, and what its last submission came
//! to ([`PendingRegistration::state`], [`PendingRegistration::last_error`]).
//! A record written before these fields existed reads as owed with nothing
//! recorded: the fields are written only when they say something, so such a
//! record keeps its bytes.

use datastore::{NamespaceView, WeakNamespaceView};
use identity::Did;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::outbox::{OwedAuthority, OwedState};

/// The most bytes of a failed submission's reason a record keeps.
const MAX_REASON_BYTES: usize = 512;

fn staged() -> OwedState {
    OwedState::Staged
}

fn is_staged(state: &OwedState) -> bool {
    *state == OwedState::Staged
}

fn is_plain(request_bound: &bool) -> bool {
    !*request_bound
}

fn is_zero(attempts: &u32) -> bool {
    *attempts == 0
}

/// Start of every owed-registration key in the ACP namespace.
pub(crate) const PENDING_PREFIX: &[u8] = b"/acp-pending/";

/// One owed registration: `creator` becomes the owner of `doc_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRegistration {
    pub creator: Did,
    pub policy_id: String,
    pub resource_name: String,
    pub doc_id: String,
    /// What the document carries through its `@policy(relation:)` fields,
    /// sent with the registration so the provider checks the collection's
    /// `create` over them and stores them with the owner. Written only when
    /// there are some, so a record of an ungated create keeps its bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relationships: Vec<crate::DerivedRelationship>,
    /// Whether the document's collection gates creates: until the provider
    /// holds the registration, at most its creator on this node reads the
    /// document ([`Self::hidden`]).
    #[serde(default, skip_serializing_if = "is_plain")]
    pub gated: bool,
    /// Whether the provider refused this registration as a create its
    /// creator may not make ([`Error::CreateNotAuthorized`]), which is final:
    /// it is never sent again. Set only beside a refused state.
    #[serde(default, skip_serializing_if = "is_plain")]
    pub create_refused: bool,
    /// A refusal prevents this registration from vouching for children
    /// during retries. Only gated documents also lose creator visibility.
    #[serde(default, skip_serializing_if = "is_plain")]
    pub was_refused: bool,
    /// The local row created with this registration, if cleanup may remove it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_create_short_id: Option<u64>,
    /// What lets the node send the registration as `creator`: its own key
    /// for that DID, or the delegation the create carried, as presented.
    /// `None` when the create carried nothing the provider takes: the
    /// registration then waits for a credential
    /// ([`crate::DocumentACP::reauthorize_owed`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<OwedAuthority>,
    /// Whether the recorded delegation was presented as bound to this one
    /// registration. It is presented the same way when the registration is
    /// sent: a provider takes neither kind in the other's place.
    #[serde(default, skip_serializing_if = "is_plain")]
    pub request_bound: bool,
    /// The explicit transaction that made the create, where there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<u64>,
    /// The run of the process `txn` is a transaction of
    /// ([`crate::outbox::run_epoch`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    /// Where the registration stands. It is submitted in every state; the
    /// state says what the last submission came to.
    #[serde(default = "staged", skip_serializing_if = "is_staged")]
    pub state: OwedState,
    /// Submissions the provider answered with an error, one after the other.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempts: u32,
    /// Why the last submission failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The creator of a replicated document this node registers as itself
    /// (see [`crate::replica`]): `creator` is then the node's own actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_of: Option<Did>,
    /// The owed records the create was admitted on: the registration is sent
    /// only once they are settled ([`crate::OwedCreate`]).
    #[serde(default, skip_serializing_if = "crate::CreateBasis::is_empty")]
    pub after: crate::CreateBasis,
}

impl PendingRegistration {
    pub fn new(creator: Did, policy_id: &str, resource_name: &str, doc_id: &str) -> Self {
        Self {
            creator,
            policy_id: policy_id.to_string(),
            resource_name: resource_name.to_string(),
            doc_id: doc_id.to_string(),
            relationships: Vec::new(),
            gated: false,
            create_refused: false,
            was_refused: false,
            local_create_short_id: None,
            authority: None,
            request_bound: false,
            txn: None,
            epoch: None,
            state: OwedState::Staged,
            attempts: 0,
            last_error: None,
            replica_of: None,
            after: crate::CreateBasis::default(),
        }
    }

    /// The command this registration is sent as.
    pub fn command(&self) -> crate::ProviderCommand<'_> {
        crate::ProviderCommand::RegisterObject {
            policy_id: &self.policy_id,
            resource: &self.resource_name,
            object: &self.doc_id,
            relationships: &self.relationships,
        }
    }

    /// Send this registration through `provider` as its creator.
    pub(crate) async fn submit(&self, provider: &dyn crate::DocumentACP) -> Result<()> {
        provider
            .register_doc_object(
                &self.creator,
                &self.policy_id,
                &self.resource_name,
                &self.doc_id,
                &self.relationships,
            )
            .await
    }

    /// This registration sent with `relationships`, what the document
    /// carries through its `@policy(relation:)` fields.
    #[must_use]
    pub fn with_relationships(mut self, relationships: Vec<crate::DerivedRelationship>) -> Self {
        self.relationships = relationships;
        self
    }

    /// This registration of a document in a collection whose policy gates
    /// creates (`gated`): nobody but its creator on this node reads the
    /// document until the provider holds the registration.
    #[must_use]
    pub fn gated(mut self, gated: bool) -> Self {
        self.gated = gated;
        self
    }

    /// Tie a gated registration to the row created in the same transaction.
    #[must_use]
    pub fn with_local_create(mut self, doc_short_id: u64) -> Self {
        if self.gated {
            self.local_create_short_id = Some(doc_short_id);
        }
        self
    }

    /// Whether the local create awaits cleanup after its final refusal.
    pub fn needs_create_cleanup(&self) -> bool {
        self.gated
            && self.replica_of.is_none()
            && self.create_refused()
            && self.local_create_short_id.is_some()
    }

    /// Whether the provider refused this registration because its creator
    /// may not create the document in its collection: such a document stays
    /// unregistered and is hidden from every reader, its creator included.
    pub fn create_refused(&self) -> bool {
        self.create_refused && matches!(self.state, OwedState::Refused { .. })
    }

    /// Park this record as refused as a create, for good.
    pub(crate) fn refuse_create(&mut self, reason: String) {
        self.park(
            OwedState::Refused {
                reason: reason.clone(),
            },
            reason,
        );
        self.create_refused = true;
    }

    /// Whether the document is hidden from every reader, its creator
    /// included, while the provider does not hold its registration: the
    /// provider refused it as a create, or its collection gates creates and
    /// the provider ever refused it for any reason, or this record is not of a
    /// create on this node, as for one a takeover voided. Otherwise a gated
    /// create is its creator's to use while it waits, like an ungated one.
    pub fn hidden(&self) -> bool {
        self.create_refused()
            || (self.gated
                && (self.local_create_short_id.is_none()
                    || self.was_refused
                    || matches!(self.state, OwedState::Refused { .. })))
    }

    /// This registration made by the receiving node for a replicated
    /// document whose genesis `creator` signed.
    #[must_use]
    pub fn for_replica_of(mut self, creator: Did) -> Self {
        self.replica_of = Some(creator);
        self
    }

    /// This registration sent with `authority`, a delegation presented as
    /// bound to it when `request_bound`, or parked as waiting for authority,
    /// with the reason, when the create carried none.
    #[must_use]
    pub fn with_authority(mut self, authority: Result<OwedAuthority>, request_bound: bool) -> Self {
        match authority {
            Ok(authority) => {
                self.request_bound =
                    request_bound && matches!(authority, OwedAuthority::Delegation { .. });
                self.authority = Some(authority);
            }
            Err(error) => self.park(OwedState::AwaitingAuthority, error.to_string()),
        }
        self
    }

    /// This registration of a create admitted on the owed records of `basis`.
    #[must_use]
    pub fn after(mut self, basis: crate::CreateBasis) -> Self {
        self.after = basis;
        self
    }

    /// The resource and ID of each object whose registration, while owed,
    /// this one follows: those it names, and those its create was admitted
    /// through. A create that nothing gates follows none.
    pub(crate) fn follows(&self) -> impl Iterator<Item = (&str, &str)> {
        let named = self
            .relationships
            .iter()
            .map(|link| (link.target_resource.as_str(), link.target_doc_id.as_str()));
        let through = self
            .after
            .registrations
            .iter()
            .map(|(resource, object)| (resource.as_str(), object.as_str()));
        named
            .chain(through)
            .filter(|_| self.gated && self.replica_of.is_none())
            .filter(|&object| object != (self.resource_name.as_str(), self.doc_id.as_str()))
    }

    /// Whether the record can vouch for what it says before the provider
    /// answers: it waits for its first answer, holds a credential of its
    /// creator, and was made here for a create of that creator, not for a
    /// document a peer sent.
    pub(crate) fn vouches(&self) -> bool {
        self.state == OwedState::Staged
            && !self.hidden()
            && !self.was_refused
            && self.attempts == 0
            && self.authority.is_some()
            && self.replica_of.is_none()
    }

    /// This registration made by the explicit transaction `txn`.
    #[must_use]
    pub fn in_transaction(mut self, txn: Option<u64>) -> Self {
        self.txn = txn;
        self.epoch = txn.map(|_| crate::outbox::run_epoch());
        self
    }

    /// Have this registration sent again. A refusal it had is remembered,
    /// also one recorded before refusals were.
    pub(crate) fn restage(&mut self) {
        self.remember_refusal();
        self.state = OwedState::Staged;
    }

    fn remember_refusal(&mut self) {
        self.was_refused |= matches!(self.state, OwedState::Refused { .. });
    }

    /// Record what a submission came to and why, the reason cut to what a
    /// record keeps.
    pub(crate) fn park(&mut self, state: OwedState, reason: String) {
        self.create_refused = false;
        self.remember_refusal();
        let cut = |mut text: String| {
            let mut keep = text.len().min(MAX_REASON_BYTES);
            while !text.is_char_boundary(keep) {
                keep -= 1;
            }
            text.truncate(keep);
            text
        };
        self.state = match state {
            OwedState::Refused { reason } => OwedState::Refused {
                reason: cut(reason),
            },
            other => other,
        };
        self.last_error = Some(cut(reason));
    }

    /// Whether `other` records the same create: everything but what its
    /// submissions came to.
    pub(crate) fn same_create(&self, other: &Self) -> bool {
        self.creator == other.creator
            && self.policy_id == other.policy_id
            && self.resource_name == other.resource_name
            && self.doc_id == other.doc_id
            && self.relationships == other.relationships
            && self.local_create_short_id == other.local_create_short_id
            && self.txn == other.txn
            && self.epoch == other.epoch
    }

    /// The key this registration is recorded under.
    pub fn key(&self) -> Vec<u8> {
        pending_key(&self.policy_id, &self.resource_name, &self.doc_id)
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

/// The key of the registration owed for one document. Each part is preceded by
/// its length, so no two (policy, resource, document) triples share a key.
pub fn pending_key(policy_id: &str, resource_name: &str, doc_id: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(
        PENDING_PREFIX.len() + 24 + policy_id.len() + resource_name.len() + doc_id.len(),
    );
    key.extend_from_slice(PENDING_PREFIX);
    for part in [policy_id, resource_name, doc_id] {
        key.extend_from_slice(&(part.len() as u64).to_be_bytes());
        key.extend_from_slice(part.as_bytes());
    }
    key
}

/// Owed registrations as one transaction sees them: its own writes over its
/// snapshot. Reads are validated point reads, so a registration settled or
/// recorded by a transaction that commits first aborts a decision made on it.
/// The handle does not keep the transaction in use: once it is committed,
/// rolled back or dropped, nothing is owed through it.
#[derive(Clone)]
pub struct PendingRegistrations {
    view: WeakNamespaceView,
}

impl PendingRegistrations {
    /// `view` is the transaction's ACP namespace.
    pub fn new(view: &NamespaceView) -> Self {
        Self {
            view: view.downgrade(),
        }
    }

    fn active_view(&self) -> Result<NamespaceView> {
        self.view
            .upgrade()
            .ok_or_else(|| Error::Storage("the transaction is no longer active".into()))
    }

    /// The no-owner records of the same transaction.
    pub fn unowned(&self) -> crate::UnownedDocuments {
        crate::UnownedDocuments::sharing(self.view.clone())
    }

    /// Record, in this transaction, the registration its create owes.
    pub async fn record(&self, pending: &PendingRegistration) -> Result<()> {
        self.active_view()?
            .set(&pending.key(), &pending.encode()?)
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }

    /// The registration owed for a document, if any.
    pub async fn get(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<PendingRegistration>> {
        let Some(view) = self.view.upgrade() else {
            return Ok(None);
        };
        view.get(&pending_key(policy_id, resource_name, doc_id))
            .await
            .map_err(|error| Error::Storage(error.to_string()))?
            .map(|bytes| PendingRegistration::decode(&bytes))
            .transpose()
    }

    /// Drop the registration owed for a document this transaction deletes.
    pub async fn clear(&self, policy_id: &str, resource_name: &str, doc_id: &str) -> Result<()> {
        self.active_view()?
            .delete(&pending_key(policy_id, resource_name, doc_id))
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_requires_a_final_refusal_of_the_local_create() {
        let mut refused = PendingRegistration::new(
            Did::new("did:key:creator").unwrap(),
            "policy",
            "books",
            "document",
        )
        .gated(true);
        refused.local_create_short_id = Some(1);
        refused.last_error = Some("provider unavailable".into());
        assert!(!refused.needs_create_cleanup());

        refused.refuse_create("create refused".into());
        assert!(refused.needs_create_cleanup());
        assert!(!refused
            .clone()
            .for_replica_of(Did::new("did:key:replica").unwrap())
            .needs_create_cleanup());

        refused.local_create_short_id = None;
        assert!(!refused.needs_create_cleanup());
    }

    #[test]
    fn only_a_waiting_local_create_is_shown_to_its_creator() {
        let gated = || {
            PendingRegistration::new(
                Did::new("did:key:creator").unwrap(),
                "policy",
                "books",
                "document",
            )
            .gated(true)
        };
        assert!(gated().hidden(), "no create of this node");

        let mut local = gated().with_local_create(1);
        assert!(!local.hidden());
        assert!(!PendingRegistration::decode(&local.encode().unwrap())
            .unwrap()
            .hidden());

        local.refuse_create("create refused".into());
        assert!(local.hidden(), "a refused create");

        let mut parked = gated().with_local_create(1);
        parked.state = OwedState::Refused {
            reason: "relation not found".into(),
        };
        assert!(!parked.create_refused());
        assert!(parked.hidden(), "refused for another reason");
    }

    #[test]
    fn a_reauthorized_ungated_parent_stays_visible_without_vouching() {
        let mut parent = PendingRegistration::new(
            Did::new("did:key:creator").unwrap(),
            "policy",
            "authors",
            "author",
        )
        .gated(false)
        .with_local_create(1)
        .with_authority(Ok(OwedAuthority::NodeKey), false);
        assert!(parent.vouches());
        parent.park(
            OwedState::Refused {
                reason: "invalid relation".into(),
            },
            "invalid relation".into(),
        );
        parent.restage();
        parent.attempts = 0;
        let parent = PendingRegistration::decode(&parent.encode().unwrap()).unwrap();
        assert!(!parent.hidden());
        assert!(!parent.vouches());
    }

    #[test]
    fn a_refused_registration_staged_again_stays_hidden() {
        let refused = |gated| {
            let mut owed = PendingRegistration::new(
                Did::new("did:key:creator").unwrap(),
                "policy",
                "books",
                "document",
            )
            .gated(gated)
            .with_local_create(1);
            owed.state = OwedState::Refused {
                reason: "relation not found".into(),
            };
            PendingRegistration::decode(&owed.encode().unwrap()).unwrap()
        };
        let mut staged = refused(true);
        staged.restage();
        assert_eq!(staged.state, OwedState::Staged);
        assert!(staged.hidden());
        assert!(PendingRegistration::decode(&staged.encode().unwrap())
            .unwrap()
            .hidden());

        let mut waiting = refused(true);
        waiting.park(OwedState::AwaitingAuthority, "expired".into());
        assert!(waiting.hidden());

        let mut ungated = refused(false);
        ungated.restage();
        assert!(!ungated.hidden(), "an ungated create is its creator's");
    }

    #[test]
    fn keys_of_distinct_triples_differ() {
        let triples = [
            ("ab", "c", "d"),
            ("a", "bc", "d"),
            ("a", "b", "cd"),
            ("", "abc", "d"),
            ("abc", "", "d"),
        ];
        for (i, left) in triples.iter().enumerate() {
            for right in &triples[i + 1..] {
                assert_ne!(
                    pending_key(left.0, left.1, left.2),
                    pending_key(right.0, right.1, right.2),
                    "{left:?} and {right:?} share a key"
                );
            }
        }
    }

    #[test]
    fn a_record_round_trips_and_names_its_key() {
        let pending = PendingRegistration::new(
            Did::new("did:key:creator").unwrap(),
            "policy",
            "users",
            "bae-1",
        );
        assert_eq!(
            PendingRegistration::decode(&pending.encode().unwrap()).unwrap(),
            pending
        );
        assert_eq!(pending.key(), pending_key("policy", "users", "bae-1"));
        assert!(pending.key().starts_with(PENDING_PREFIX));
    }

    #[test]
    fn redrive_rebuilds_the_same_command_with_its_relationships() {
        let owed =
            PendingRegistration::new(Did::new("did:key:creator").unwrap(), "policy", "jobs", "j")
                .with_relationships(vec![crate::DerivedRelationship {
                    relation: "node".into(),
                    target_resource: "nodes".into(),
                    target_doc_id: "n".into(),
                }])
                .gated(true);
        let restored = PendingRegistration::decode(&owed.encode().unwrap()).unwrap();
        assert!(restored.gated && restored.hidden());
        assert!(
            matches!(restored.command(), crate::ProviderCommand::RegisterObject { resource: "jobs", object: "j", relationships, .. } if relationships.len() == 1 && relationships[0].target_doc_id == "n")
        );
        assert_eq!(owed.command(), restored.command());
    }

    #[test]
    fn a_record_without_the_later_fields_keeps_its_bytes_and_reads_as_owed() {
        let old = r#"{"creator":"did:key:creator","policy_id":"policy","resource_name":"users","doc_id":"bae-1"}"#;
        let pending = PendingRegistration::decode(old.as_bytes()).unwrap();
        assert_eq!(pending.authority, None);
        assert_eq!(pending.txn, None);
        assert_eq!(pending.state, OwedState::Staged);
        assert_eq!(pending.attempts, 0);
        assert_eq!(pending.last_error, None);
        assert_eq!(pending.replica_of, None);
        assert_eq!(pending.encode().unwrap(), old.as_bytes());
    }

    #[test]
    fn a_record_keeps_its_authority_and_what_its_submission_came_to() {
        let creator = Did::new("did:key:creator").unwrap();
        let recorded = PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
            .with_authority(
                Ok(OwedAuthority::Delegation {
                    token: "header.claims.signature".into(),
                }),
                true,
            )
            .in_transaction(Some(7));
        assert_eq!(recorded.state, OwedState::Staged);
        assert!(recorded.request_bound);
        let by_key = PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
            .with_authority(Ok(OwedAuthority::NodeKey), true);
        assert!(!by_key.request_bound, "a key is bound to no request");
        assert_eq!(
            PendingRegistration::decode(&recorded.encode().unwrap()).unwrap(),
            recorded
        );
        assert!(!format!("{recorded:?}").contains("header.claims.signature"));

        let parked = PendingRegistration::new(creator, "policy", "users", "bae-1").with_authority(
            Err(Error::OwedAuthorityUnavailable {
                actor: "did:key:creator".into(),
                reason: "the request carries no delegation".into(),
            }),
            false,
        );
        assert_eq!(parked.authority, None);
        assert_eq!(parked.state, OwedState::AwaitingAuthority);
        assert!(parked
            .last_error
            .as_deref()
            .is_some_and(|reason| reason.contains("carries no delegation")));
        assert_eq!(
            PendingRegistration::decode(&parked.encode().unwrap()).unwrap(),
            parked
        );
        assert!(parked.same_create(&recorded.clone().in_transaction(None)));
        assert!(!parked.same_create(&recorded));
    }

    #[test]
    fn a_record_keeps_its_relationships_and_tells_a_create_refusal() {
        let mut pending = PendingRegistration::new(
            Did::new("did:key:creator").unwrap(),
            "policy",
            "books",
            "bae-1",
        )
        .with_relationships(vec![crate::DerivedRelationship {
            relation: "author".into(),
            target_resource: "authors".into(),
            target_doc_id: "bae-2".into(),
        }]);
        let decoded = PendingRegistration::decode(&pending.encode().unwrap()).unwrap();
        assert_eq!(decoded, pending);
        assert!(!pending.same_create(&pending.clone().with_relationships(Vec::new())));
        assert!(!pending.create_refused());

        let refusal = Error::CreateNotAuthorized {
            doc_id: "bae-1".into(),
            reason: "did:key:creator may not create books/bae-1 in its collection".into(),
        }
        .to_string();
        pending.park(
            OwedState::Refused {
                reason: "not a manager".into(),
            },
            "not a manager".into(),
        );
        assert!(!pending.create_refused(), "another refusal is not final");
        pending.park(
            OwedState::Refused {
                reason: refusal.clone(),
            },
            refusal.clone(),
        );
        assert!(
            !pending.create_refused(),
            "a create refusal's wording alone does not make it final"
        );
        pending.refuse_create(refusal);
        assert!(pending.create_refused());
        let decoded = PendingRegistration::decode(&pending.encode().unwrap()).unwrap();
        assert!(decoded.create_refused());
    }

    #[test]
    fn a_long_reason_is_cut_at_a_character() {
        let mut pending = PendingRegistration::new(
            Did::new("did:key:creator").unwrap(),
            "policy",
            "users",
            "bae-1",
        );
        let words = "é".repeat(MAX_REASON_BYTES);
        pending.park(
            OwedState::Refused {
                reason: words.clone(),
            },
            words,
        );
        let kept = pending.last_error.unwrap();
        assert!(kept.len() <= MAX_REASON_BYTES && !kept.is_empty());
        assert!(matches!(pending.state, OwedState::Refused { reason } if reason == kept));
    }
}
