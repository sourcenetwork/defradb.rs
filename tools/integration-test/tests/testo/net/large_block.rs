//! CAR replies above the old 16 MiB collector bound replicate intact (#1997).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, NewNode, Request, WaitForPeersEvents,
};
use integration_test::multiplier::SecondaryIndex;
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Map, Value};

const OLD_CAR_BUDGET: usize = 16 * 1024 * 1024;
const CAR_REPLY_BUDGET: usize = 60 * 1024 * 1024;
const FIELD: usize = 9 * 1024 * 1024;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn pair(sdl: &str) -> Vec<Actions> {
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: sdl.into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions
}

fn expected(first: &str, second: &str) -> Value {
    let mut row = Map::new();
    row.insert("first".into(), json!(first));
    row.insert("second".into(), json!(second));
    json!({ "Large": [Value::Object(row)] })
}

fn receiver_has(first: String, second: String) -> Actions {
    Request {
        request: "query { Large { first second } }".into(),
        expected_data: expected(&first, &second),
        common: Common {
            node: Some("db1".into()),
            eventually: Some(Eventually {
                timeout_millis: Some(180_000),
                interval_millis: Some(500),
            }),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add(first: String, second: String) -> Actions {
    AddDoc {
        collection: "Large".into(),
        doc_map: Some(json!({ "first": first, "second": second })),
        common: Common {
            node: Some("db0".into()),
            retry: true,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.transfer.large_car")]
fn two_values_larger_than_the_old_reply_budget_replicate() {
    let first = "a".repeat(FIELD);
    let second = "b".repeat(FIELD);
    assert!(first.len() + second.len() > OLD_CAR_BUDGET);
    let mut actions = pair("type Large { first: String second: String }");
    actions.push(add(first.clone(), second.clone()));
    actions.push(receiver_has(first, second));
    execute(actions);
}

#[test]
#[mantra_macros::req_test("defra.net.transfer.large_car")]
fn two_immutable_values_larger_than_the_old_reply_budget_replicate() {
    let first = "d".repeat(FIELD);
    let second = "e".repeat(FIELD);
    assert!(first.len() + second.len() > OLD_CAR_BUDGET);
    let mut actions = pair("type Large { first: String @immutable second: String @immutable }");
    actions.push(add(first.clone(), second.clone()));
    actions.push(receiver_has(first, second));
    execute(actions);
}

#[test]
#[mantra_macros::req_test("defra.net.transfer.large_car")]
fn one_value_larger_than_the_old_reply_budget_replicates() {
    let first = "c".repeat(OLD_CAR_BUDGET + 1);
    let second = "small".to_owned();
    let mut actions = pair("type Large { first: String second: String }");
    actions.push(add(first.clone(), second.clone()));
    actions.push(receiver_has(first, second));
    execute(actions);
}

#[test]
#[mantra_macros::req_test("defra.net.transfer.large_car_continuation")]
fn values_above_the_reply_budget_replicate_across_car_pages() {
    let values: Vec<String> = (0..7)
        .map(|index| index.to_string().repeat(FIELD))
        .collect();
    assert!(values.iter().map(String::len).sum::<usize>() > CAR_REPLY_BUDGET);

    let mut actions = pair(
        "type AboveBudget { one: String two: String three: String four: String five: String six: String seven: String }",
    );
    actions.push(
        AddDoc {
            collection: "AboveBudget".into(),
            doc_map: Some(json!({
                "one": values[0],
                "two": values[1],
                "three": values[2],
                "four": values[3],
                "five": values[4],
                "six": values[5],
                "seven": values[6],
            })),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { AboveBudget { one two three four five six seven } }".into(),
            expected_data: json!({
                "AboveBudget": [{
                    "one": values[0],
                    "two": values[1],
                    "three": values[2],
                    "four": values[3],
                    "five": values[4],
                    "six": values[5],
                    "seven": values[6],
                }]
            }),
            common: Common {
                node: Some("db1".into()),
                eventually: Some(Eventually {
                    timeout_millis: Some(300_000),
                    interval_millis: Some(500),
                }),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    execute(actions);
}

fn execute(actions: Vec<Actions>) {
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    // The CLI uses argv for JSON, and the Go harness cannot observe peer events.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp]);
    // Ordered index keys cannot hold these values.
    case.multiplier_excludes = &[SecondaryIndex::NAME];
    case.execute();
}
