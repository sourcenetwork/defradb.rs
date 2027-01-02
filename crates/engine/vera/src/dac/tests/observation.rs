//! What one registration observation reports for each state the provider
//! holds (`defra.acp.branchable.join_existing`): an object the provider does
//! not hold is `Public` where absence is public and `Closed` where it is
//! sealed, never `Awaited`, so a join of it is refused and not retried.

use super::*;

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn an_absent_object_is_observed_public_or_closed_and_never_awaited() {
    use acp::DocumentRegistration::{Closed, Live, Public};

    let owner = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    for (registration, public, expected) in [
        (ObjectRegistration::Live(owner.into()), true, Live),
        (ObjectRegistration::Live(owner.into()), false, Live),
        (ObjectRegistration::Absent, true, Public),
        (ObjectRegistration::Absent, false, Closed),
        (ObjectRegistration::Archived, true, Closed),
        (ObjectRegistration::Archived, false, Closed),
        (ObjectRegistration::RetiredPolicy, true, Closed),
        (ObjectRegistration::RetiredPolicy, false, Closed),
    ] {
        let mut provider = MockProvider::new(vec![]);
        provider.public_unregistered = public;
        provider.registered = matches!(registration, ObjectRegistration::Live(_));
        provider.registration = Some(registration.clone());
        let acp = VeraDocumentACP::new(Arc::new(provider));

        let observed = acp
            .observe_registration("policy", "users", "doc")
            .await
            .unwrap();
        assert_eq!(
            observed.state, expected,
            "{registration:?}, public {public}"
        );
        assert_eq!(observed.home, "", "the node's own provider answered");
        assert_eq!(
            observed.owner.is_some(),
            expected == Live,
            "only a live object has an owner: {registration:?}"
        );
        // Whatever is not live under the owner is the uniform refusal.
        let expected_owner = acp.canonical_actor(&Did::new(owner).unwrap());
        let decided = acp::decide_join(&expected_owner, &observed);
        match expected {
            Live => assert_eq!(decided, Ok(())),
            _ => assert_eq!(decided, Err(acp::JoinRefusal::NotVerified)),
        }
    }
}

/// A wildcard or malformed owner of a live object is reported as no owner,
/// which no join accepts.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn a_live_object_without_one_owner_verifies_nothing() {
    for owner in ["*", "not a did"] {
        let mut provider = MockProvider::new(vec![]);
        provider.registered = true;
        provider.registration = Some(ObjectRegistration::Live(owner.into()));
        let acp = VeraDocumentACP::new(Arc::new(provider));
        let observed = acp
            .observe_registration("policy", "users", "doc")
            .await
            .unwrap();
        assert_eq!(observed.state, acp::DocumentRegistration::Live);
        assert_eq!(observed.owner, None, "{owner}");
    }
}

#[test]
fn an_unavailable_policy_read_stays_unavailable() {
    let away = remote_policy_err(ProviderError::Unavailable("the provider is away".into()));
    assert!(
        matches!(away, acp::Error::ProviderUnavailable(_)),
        "{away:?}"
    );
    assert_eq!(
        away.to_string(),
        "ACP provider unavailable: the provider is away"
    );
    let failed = remote_policy_err(ProviderError::Query("a bad answer".into()));
    assert!(matches!(failed, acp::Error::RemotePolicy(_)), "{failed:?}");
}
