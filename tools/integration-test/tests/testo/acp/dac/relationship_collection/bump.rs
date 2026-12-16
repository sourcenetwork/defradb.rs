//! The owner of a collection moves it to a later revision of its policy, and
//! each collection is judged under the revision in force for it.

use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::common::{
    add, bump, grant, note, notes, publish, reads, sdl, signing_node, with_viewers, Action, POLICY,
};
use integration_test::actions::{AddCollection, AddDoc, GetDACPolicyRevisions, Request};
use integration_test::scenario::{captures, Common, Text};

fn run(actions: Vec<Action>, clients: &'static [ClientType]) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}

/// A signing node in process, where the caller signs; over HTTP the node
/// signs for its caller. Either way the collection is its caller's.
fn start(signing: bool) -> Vec<Action> {
    let mut actions = Vec::new();
    if signing {
        actions.push(signing_node());
    }
    actions.extend(add(POLICY, "p", 1));
    actions.extend([notes("p", 1), note(1, "first", "n")]);
    actions
}

fn bumped(revision: &str) -> serde_json::Value {
    json!({
        "Collection": "Notes",
        "Version": m::cid(),
        "Revision": m::r(revision),
        "Operation": m::cid(),
    })
}

fn bumps_to_a_later_revision(signing: bool, clients: &'static [ClientType]) {
    let mut actions = start(signing);
    actions.extend([
        grant(
            1,
            "n",
            "viewer",
            2,
            Err("relation 'viewer' not found in policy resource 'note'"),
        ),
        publish("p", None, &with_viewers(), 1, Ok(m::nonempty()), Some("r2")),
        grant(
            1,
            "n",
            "viewer",
            2,
            Err("relation 'viewer' not found in policy resource 'note'"),
        ),
        bump(1, Some("r2"), Ok(bumped("r2"))),
        grant(1, "n", "viewer", 2, Ok(false)),
        reads(2, &["first"]),
        bump(
            1,
            None,
            Err("and a bump moves a collection only to a later revision"),
        ),
    ]);
    run(actions, clients);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.bump")]
#[mantra_macros::req_test("defra.acp.relationship_collection.revision_in_force")]
fn the_owner_bumps_a_collection_to_a_later_revision() {
    bumps_to_a_later_revision(true, &[ClientType::InProcess]);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.bump")]
#[mantra_macros::req_test("defra.acp.policy_store.owner")]
fn a_bump_the_node_signs_for_the_owner_moves_its_collection() {
    bumps_to_a_later_revision(false, &[ClientType::RustHttp]);
}

/// Through `defra client`: a revision published and the collection bumped
/// to it, as over HTTP.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.bump")]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
fn the_cli_publishes_a_revision_and_bumps_a_collection() {
    bumps_to_a_later_revision(false, &[ClientType::Cli]);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.bump")]
fn only_the_owner_bumps_a_collection() {
    let mut actions = start(true);
    actions.extend([
        publish("p", None, &with_viewers(), 1, Ok(m::nonempty()), None),
        bump(
            2,
            None,
            Err(&format!(
                "only the owner of collection Notes bumps it: the owner is {}, but this bump is made by {}",
                integration_test::scenario::identity::did(1),
                integration_test::scenario::identity::did(2)
            )),
        ),
    ]);
    run(actions, &[ClientType::InProcess, ClientType::RustHttp]);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.bump")]
fn a_bump_to_a_revision_not_held_or_lost_in_a_fork_is_refused() {
    let mut actions = start(true);
    actions.extend(add(&POLICY.replace("name: notes", "name: other"), "q", 1));
    actions.extend([
        bump(1, Some("q_genesis"), Err("is not held")),
        bump(
            1,
            Some("p_genesis"),
            Err("and a bump moves a collection only to a later revision"),
        ),
        publish(
            "p",
            Some("p_genesis"),
            &with_viewers(),
            1,
            Ok(m::nonempty()),
            Some("a"),
        ),
        publish(
            "p",
            Some("p_genesis"),
            &format!("{}description: the other side\n", with_viewers()),
            1,
            Ok(m::nonempty()),
            Some("b"),
        ),
        GetDACPolicyRevisions {
            policy_id: Text::reference("p"),
            expected_data: json!({ "revisions": m::length(3) }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("won", "/revisions/1/CID"), ("lost", "/revisions/2/CID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        bump(1, Some("lost"), Err("which lost a fork")),
        bump(1, Some("won"), Ok(bumped("won"))),
    ]);
    run(actions, &[ClientType::InProcess]);
}

/// A collection may start on a revision other than the one another
/// collection of its policy is on; each is judged under its own.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.revision_in_force")]
fn collections_of_one_policy_are_on_their_own_revisions() {
    let mut actions = start(true);
    actions.extend([
        publish("p", None, &with_viewers(), 1, Ok(m::nonempty()), Some("r2")),
        AddCollection {
            sdl: sdl(
                r#"type Later @policy(id: "{p}", resource: "note") { text: String }"#,
                &["p"],
            ),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Later".into(),
            doc_map: Some(json!({ "text": "later" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("l", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        integration_test::actions::AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Later".into(),
            doc_id: Text::reference("l"),
            relation: "viewer".into(),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Later { text } }".into(),
            expected_data: json!({ "Later": [{ "text": "later" }] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        grant(
            1,
            "n",
            "viewer",
            2,
            Err("relation 'viewer' not found in policy resource 'note'"),
        ),
        reads(2, &[]),
    ]);
    run(actions, &[ClientType::InProcess]);
}
