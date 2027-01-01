//! How a branchable collection's object is treated when the collection is
//! added: registered to the caller, or joined under the owner it already has.
//!
//! The decision is a pure function of the request's mode and one observation
//! of the provider. `proofs/lean/BranchableCollectionRegistration.lean`
//! proves it (`decideRegister`, `decideJoin`).

use identity::Did;

use crate::dac::DocumentRegistration;

/// What a provider holds for one object, read once: its registration state,
/// the owner a live object has, and the home that answered.
///
/// The owner is in the provider's one spelling
/// ([`crate::DocumentACP::canonical_actor`]); a wildcard is never an owner.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegistrationObservation {
    pub state: DocumentRegistration,
    pub owner: Option<Did>,
    /// The deployment that answered for the policy
    /// ([`crate::DocumentACP::policy_home`]).
    pub home: String,
}

impl RegistrationObservation {
    /// The owner of a live object, when the provider names one actor.
    fn live_owner(&self) -> Option<&Did> {
        match self.state {
            DocumentRegistration::Live => self.owner.as_ref().filter(|owner| !owner.is_wildcard()),
            _ => None,
        }
    }
}

/// What the default mode does with one collection object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterDecision {
    /// The caller already owns the object: nothing is written.
    AcceptExisting,
    /// Nobody holds the object: it is registered to the caller.
    RegisterObject,
    /// Somebody else holds it, or nobody the provider names.
    DifferentOwner(Option<Did>),
    /// The policy is another deployment's, and the caller does not own the
    /// object there: nothing is registered from here.
    ForeignPolicy,
}

/// Why a join is refused once the provider answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinRefusal {
    /// No live object under the expected owner: never registered, archived,
    /// retired, owned by nobody the provider names, or by somebody else.
    NotVerified,
    /// The owner's registration may still be on its way.
    RetryLater,
}

/// The default mode: `caller` means to own the object. Both identities are
/// in the provider's one spelling.
pub fn decide_register(
    caller: &Did,
    foreign_policy: bool,
    observation: &RegistrationObservation,
) -> RegisterDecision {
    match (observation.state, observation.live_owner()) {
        (DocumentRegistration::Live, Some(owner)) if owner == caller => {
            RegisterDecision::AcceptExisting
        }
        _ if foreign_policy => RegisterDecision::ForeignPolicy,
        (DocumentRegistration::Live, owner) => RegisterDecision::DifferentOwner(owner.cloned()),
        _ => RegisterDecision::RegisterObject,
    }
}

/// The join: the object must be live under `expected_owner`. Nothing is ever
/// registered. Both identities are in the provider's one spelling.
pub fn decide_join(
    expected_owner: &Did,
    observation: &RegistrationObservation,
) -> Result<(), JoinRefusal> {
    match observation.state {
        DocumentRegistration::Awaited => Err(JoinRefusal::RetryLater),
        DocumentRegistration::Live if observation.live_owner() == Some(expected_owner) => Ok(()),
        DocumentRegistration::Live
        | DocumentRegistration::Public
        | DocumentRegistration::Closed => Err(JoinRefusal::NotVerified),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const BOB: &str = "did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG";

    fn did(raw: &str) -> Did {
        Did::new(raw).unwrap()
    }

    fn observed(state: DocumentRegistration, owner: Option<&str>) -> RegistrationObservation {
        RegistrationObservation {
            state,
            owner: owner.map(|owner| Did::new_unchecked(owner.to_owned())),
            home: String::new(),
        }
    }

    #[test]
    fn register_never_adopts_foreign_owner() {
        let (alice, bob) = (did(ALICE), did(BOB));
        let live = |owner| observed(DocumentRegistration::Live, owner);
        for foreign in [false, true] {
            assert_eq!(
                decide_register(&alice, foreign, &live(Some(ALICE))),
                RegisterDecision::AcceptExisting
            );
        }
        assert_eq!(
            decide_register(&alice, false, &live(Some(BOB))),
            RegisterDecision::DifferentOwner(Some(bob))
        );
        assert_eq!(
            decide_register(&alice, false, &live(None)),
            RegisterDecision::DifferentOwner(None)
        );
        assert_eq!(
            decide_register(&alice, false, &live(Some("*"))),
            RegisterDecision::DifferentOwner(None)
        );
    }

    #[test]
    fn foreign_policy_never_registers() {
        let alice = did(ALICE);
        for (state, owner) in [
            (DocumentRegistration::Live, Some(BOB)),
            (DocumentRegistration::Live, None),
            (DocumentRegistration::Public, None),
            (DocumentRegistration::Awaited, None),
            (DocumentRegistration::Closed, None),
        ] {
            assert_eq!(
                decide_register(&alice, true, &observed(state, owner)),
                RegisterDecision::ForeignPolicy
            );
        }
    }

    #[test]
    fn register_registers_what_nobody_holds() {
        let alice = did(ALICE);
        for state in [
            DocumentRegistration::Public,
            DocumentRegistration::Awaited,
            DocumentRegistration::Closed,
        ] {
            assert_eq!(
                decide_register(&alice, false, &observed(state, None)),
                RegisterDecision::RegisterObject
            );
        }
    }

    #[test]
    fn join_succeeds_iff_live_and_owner_matched() {
        let alice = did(ALICE);
        assert_eq!(
            decide_join(&alice, &observed(DocumentRegistration::Live, Some(ALICE))),
            Ok(())
        );
        for (state, owner) in [
            (DocumentRegistration::Live, Some(BOB)),
            (DocumentRegistration::Live, Some("*")),
            (DocumentRegistration::Live, None),
            (DocumentRegistration::Public, None),
            (DocumentRegistration::Public, Some(ALICE)),
            (DocumentRegistration::Closed, None),
            (DocumentRegistration::Closed, Some(ALICE)),
        ] {
            assert_eq!(
                decide_join(&alice, &observed(state, owner)),
                Err(JoinRefusal::NotVerified),
                "{state:?} {owner:?}"
            );
        }
        assert_eq!(
            decide_join(&alice, &observed(DocumentRegistration::Awaited, None)),
            Err(JoinRefusal::RetryLater)
        );
    }
}
