//! Two revisions following one: the lowest CID wins, both are kept and
//! marked as forked.

use integration_test::actions::GetDACPolicyRevisions;
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{add, grown, publish, revisions, CLIENTS, FIRST};

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.fork_rule")]
fn a_fork_keeps_both_sides_and_one_is_void() {
    let mut actions = add(FIRST, "p", 1);
    let other = grown()
        .replace("name: reader", "name: viewer")
        .replace("+ reader", "+ viewer");
    let cid = || m::any_of(json!([m::r("a"), m::r("b")]));
    actions.extend([
        publish(
            "p",
            Some("p_genesis"),
            &grown(),
            1,
            Ok(m::object(json!({ "Follows": m::r("p_genesis") }))),
            Some("a"),
        ),
        publish(
            "p",
            Some("p_genesis"),
            &other,
            1,
            Ok(m::object(json!({ "Follows": m::r("p_genesis") }))),
            Some("b"),
        ),
        revisions(
            "p",
            json!([
                m::object(json!({ "CID": m::r("p_genesis"), "State": "inForce" })),
                m::object(json!({ "CID": cid(), "State": "current", "Forked": true })),
                m::object(json!({ "CID": cid(), "State": "void", "Forked": true })),
            ]),
        ),
        GetDACPolicyRevisions {
            policy_id: Text::reference("p"),
            expected_data: m::nonempty(),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("void", "/revisions/2/CID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        publish(
            "p",
            Some("void"),
            &grown(),
            1,
            Err("lost a fork, and no revision may follow it"),
            None,
        ),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
