//! The view sync steps: their refusal texts, how they read a view listing and
//! an action list, their corpus ops, and the steps today's node can run.

use std::collections::BTreeMap;

use integration_test::actions::{
    eligible_sync, view_status_field as field, Actions, AddCollection, AddView, AddViewToSync,
    ConnectPeers, ExpectViewPushRefused, ExpectViewStatus, GetCollections, NewNode, ReceiveView,
    SyncView, ViewBuildStatus, ViewGrouping, ViewPushRefusal, ViewSyncRefusal, WaitForViewBuild,
};
use integration_test::export::{check_typed, describe};
use integration_test::m;
use integration_test::scenario::{captures, Bindings, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const VIEW_CID: &str = "bafyreihqzhiz3iwro4jozp6kphq4sosg6ccoqcbiaf7rg5dmvea7aux55a";

#[test]
fn refusal_texts_are_the_requirements_words() {
    assert_eq!(
        ViewSyncRefusal::Policy {
            collection: "User".into()
        }
        .text("UserView"),
        "view UserView cannot be synced yet: it reads User, which has a policy; syncing views \
         over sources under a policy needs #3856"
    );
    assert_eq!(
        ViewSyncRefusal::Scope {
            grouping: ViewGrouping::RootDocument
        }
        .text("UserView"),
        "view UserView cannot be synced yet: its outputs are grouped by their root document; \
         only views whose every output comes from one source document sync so far (#3647)"
    );
    assert_eq!(
        ViewSyncRefusal::ViewSource {
            source: "UserView".into()
        }
        .text("OuterView"),
        "view OuterView does not sync: it reads the view UserView"
    );
    assert_eq!(
        ViewSyncRefusal::DaglessSource {
            collection: "User".into()
        }
        .text("V"),
        "view V does not sync: it reads User, which is @dagless"
    );
    assert_eq!(
        ViewSyncRefusal::NotMaterialized {
            storage: "OnDemand".into(),
        }
        .text("V"),
        "view V does not sync: its ViewStorage is OnDemand; set it to Materialized, with \
         @storage(mode: Materialized) or a patch"
    );
    assert_eq!(
        ViewSyncRefusal::SyncedWhole.text("V"),
        "view V is synced whole: SyncDocuments takes no docIDs for a view"
    );
    assert_eq!(
        ViewSyncRefusal::Truncated.listing_sync("V"),
        json!({
            "Eligible": false,
            "Reason": "view V is truncated; it syncs again once a refresh or an activation completes",
        })
    );
    assert_eq!(ViewPushRefusal::ViewBlockInvalid.name(), "ViewBlockInvalid");
}

fn listing_entry() -> Value {
    json!({
        "Collection": {"Name": "UserView"},
        "Execution": {"CollectionID": "c1", "Action": 2, "Subject": VIEW_CID, "Status": 3, "Reason": ""},
        "Status": {
            "ServingDefinition": VIEW_CID,
            "Root": "00ff",
            "Truncated": false,
            "Sync": {"Eligible": true, "Reason": ""},
            "SplitGroups": 0,
            "Staged": 0,
            "Generation": 3,
        },
    })
}

fn status_step(status: &[(&str, Value)], execution: Value) -> ExpectViewStatus {
    ExpectViewStatus {
        view: "UserView".into(),
        status: status
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
        execution,
        ..Default::default()
    }
}

fn status_matches(step: &ExpectViewStatus) -> bool {
    step.matches(&listing_entry(), &mut Bindings::default())
        .expect("a valid expectation")
}

#[test]
fn a_status_wait_checks_only_the_fields_it_names() {
    assert!(status_matches(&status_step(
        &[
            (field::SERVING_DEFINITION, m::cid()),
            (field::SYNC, eligible_sync())
        ],
        Value::Null,
    )));
    assert!(status_matches(&status_step(
        &[(field::STAGED, json!(0))],
        m::object(json!({"Status": 3})),
    )));
    assert!(!status_matches(&status_step(
        &[(field::TRUNCATED, json!(true))],
        Value::Null
    )));
    assert!(!status_matches(&status_step(
        &[(
            field::SYNC,
            ViewSyncRefusal::NotMaterialized {
                storage: "OnDemand".into(),
            }
            .listing_sync("UserView")
        )],
        Value::Null,
    )));
    assert!(!status_matches(&status_step(
        &[("NoSuchField", json!(0))],
        Value::Null
    )));
    assert!(!status_matches(&status_step(
        &[],
        m::object(json!({"Status": 1}))
    )));
}

fn build_wait(status: ViewBuildStatus) -> WaitForViewBuild {
    WaitForViewBuild {
        collection_id: "c1".into(),
        status,
        ..Default::default()
    }
}

#[test]
fn a_build_wait_reads_the_views_build_from_the_action_list() {
    let switching = json!([
        {"CollectionID": "c2", "Action": 2, "Subject": VIEW_CID, "Status": 2, "Reason": "other"},
        {"CollectionID": "c1", "Action": 1, "Subject": "", "Status": 1, "Reason": ""},
        {
            "CollectionID": "c1", "Action": 2, "Subject": VIEW_CID, "Status": 1,
            "Reason": format!("switching to definition {VIEW_CID}: 1 of 3 versions admitted"),
            "Pending": 2,
        },
    ]);
    let running = build_wait(ViewBuildStatus::InProgress);
    assert_eq!(running.reached(&switching), Some(switching[2].clone()));
    let with_progress = WaitForViewBuild {
        subject: Some(VIEW_CID.into()),
        reason: Some("1 of 3 versions admitted".into()),
        pending: Some(2),
        ..running.clone()
    };
    assert!(with_progress.reached(&switching).is_some());
    let other_pending = WaitForViewBuild {
        pending: Some(0),
        ..running.clone()
    };
    assert!(other_pending.reached(&switching).is_none());
    let other_subject = WaitForViewBuild {
        subject: Some("bafyother".into()),
        ..running
    };
    assert!(other_subject.reached(&switching).is_none());
    assert!(build_wait(ViewBuildStatus::Errored)
        .reached(&switching)
        .is_none());
    assert!(build_wait(ViewBuildStatus::NotListed)
        .reached(&switching)
        .is_none());
    assert_eq!(
        build_wait(ViewBuildStatus::NotListed).reached(&json!([switching[0], switching[1]])),
        Some(json!({}))
    );
}

#[test]
fn view_sync_steps_export_and_read_back() {
    let steps: Vec<Actions> = vec![
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            ..Default::default()
        }
        .into(),
        AddViewToSync {
            view: "UserView".into(),
            replicator: Some("db1".into()),
            expected_refusal: Some(ViewSyncRefusal::Scope {
                grouping: ViewGrouping::All,
            }),
            ..Default::default()
        }
        .into(),
        SyncView {
            view: "UserView".into(),
            doc_ids: vec![Text::reference("doc")],
            expected_refusal: Some(ViewSyncRefusal::SyncedWhole),
            ..Default::default()
        }
        .into(),
        status_step(
            &[(field::SYNC, eligible_sync())],
            m::object(json!({"Status": 3})),
        )
        .into(),
        WaitForViewBuild {
            collection_id: Text::reference("collection"),
            status: ViewBuildStatus::Errored,
            reason: Some("failed".into()),
            ..Default::default()
        }
        .into(),
        ExpectViewPushRefused {
            view: "UserView".into(),
            receiver: "db1".into(),
            reason: ViewPushRefusal::ViewMaintainedHere,
            count: 1,
            ..Default::default()
        }
        .into(),
    ];
    let ops = [
        ("viewSync.receiveView", "ReceiveView"),
        ("viewSync.addView", "AddViewToSync"),
        ("viewSync.syncView", "SyncView"),
        ("viewSync.awaitStatus", "ExpectViewStatus"),
        ("viewSync.awaitBuild", "WaitForViewBuild"),
        ("viewSync.expectPushRefused", "ExpectViewPushRefused"),
    ];
    for (step, (op, type_name)) in steps.iter().zip(ops) {
        let wires = step.wires();
        assert_eq!(wires.len(), 1, "{type_name} exports as one step");
        assert_eq!(wires[0].op, op);
        check_typed(&wires[0]).expect("the step reads back as the same action");
        assert_eq!(describe(op).map(|d| d.type_name), Some(type_name));
    }
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Two connected nodes: `db0` holds `Users` and the view `UserView` over it.
fn producer_and_peer() -> Vec<Actions> {
    vec![
        NewNode {
            network: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// A view-only peer holds the view's definition, active, and none of its
/// sources; a view can be added to the P2P and a replicator's collections,
/// and its build, which `AddView` ran to completion, is no longer listed.
#[test]
fn a_view_only_peer_receives_the_view_and_the_view_is_added_to_sync() {
    let mut actions = producer_and_peer();
    actions.extend([
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            expected_data: json!({"versionID": m::cid()}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            filtered: true,
            expected_data: json!({"collections": [m::object(json!({
                "Name": "UserView",
                "IsActive": true,
            }))]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddViewToSync {
            view: "UserView".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddViewToSync {
            view: "UserView".into(),
            replicator: Some("db1".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("UserView".into()),
            filtered: true,
            common: Common {
                capture: captures([("view", "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForViewBuild {
            collection_id: Text::reference("view"),
            status: ViewBuildStatus::NotListed,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A status wait reads the view listing: db0's `UserView`, which `AddView`
/// built, serves a definition and has nothing staged.
#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
fn a_status_wait_reads_the_view_listing() {
    let mut actions = producer_and_peer();
    actions.push(
        ExpectViewStatus {
            common: on("db0"),
            ..status_step(
                &[
                    (field::SERVING_DEFINITION, m::cid()),
                    (field::STAGED, json!(0)),
                ],
                m::object(json!({"Status": 3})),
            )
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
