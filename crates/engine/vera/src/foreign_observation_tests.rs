//! A registration observation names the home whose provider gave it
//! (`defra.acp.branchable.join_existing`): the home and the provider come
//! from one read of the route, so an answer is never labelled with another
//! home's name, wherever the policy is routed before or after.

use acp::DocumentACP as _;
use identity::Did;

use super::tests::{acp_over, route, route_at, Answers, OWN, SHARED};

const OWNER_HERE: &str = "did:key:z6Mkowner";
const OWNER_AT_HOME: &str = "did:key:z6Mkhome";
const OWNER_AT_MOVED: &str = "did:key:z6Mkmoved";

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn an_observation_names_the_home_whose_provider_answered() {
    let node = acp_over(Answers::new(Some(true), OWNER_HERE));
    route(
        &node,
        SHARED,
        acp_over(Answers::new(Some(true), OWNER_AT_HOME)),
    )
    .await;
    let owner = |did: &str| Some(node.canonical_actor(&Did::new(did).expect("DID")));
    let observe = |policy: &'static str| {
        let node = node.clone();
        async move {
            node.observe_registration(policy, "users", "doc")
                .await
                .expect("observation")
        }
    };

    let routed = observe(SHARED).await;
    assert_eq!(routed.state, acp::DocumentRegistration::Live);
    assert_eq!(routed.home, "home@http://home");
    assert_eq!(routed.home, node.policy_home(SHARED));
    assert_eq!(routed.owner, owner(OWNER_AT_HOME));

    // The node's own policy is answered by its own provider, under no home.
    let here = observe(OWN).await;
    assert_eq!(here.home, "");
    assert_eq!(here.owner, owner(OWNER_HERE));

    // Reached at another address: the answer and its label move together.
    route_at(
        &node,
        SHARED,
        "home",
        "http://moved",
        acp_over(Answers::new(Some(true), OWNER_AT_MOVED)),
    )
    .await
    .expect("route");
    let moved = observe(SHARED).await;
    assert_eq!(moved.home, "home@http://moved");
    assert_eq!(moved.owner, owner(OWNER_AT_MOVED));

    // No longer routed: the node's own provider answers, under no home.
    assert!(node.foreign_policies().remove(SHARED));
    let back = observe(SHARED).await;
    assert_eq!(back.home, "");
    assert_eq!(back.owner, owner(OWNER_HERE));
}

/// A home that is away fails the observation as unavailable: it is never
/// answered by the node's own provider in the home's name.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn an_unreachable_home_is_never_answered_for_by_the_node() {
    let node = acp_over(Answers::new(Some(true), OWNER_HERE));
    route(&node, SHARED, acp_over(Answers::new(None, ""))).await;
    let observed = node.observe_registration(SHARED, "users", "doc").await;
    assert!(
        matches!(observed, Err(acp::Error::ProviderUnavailable(_))),
        "{observed:?}"
    );
}
