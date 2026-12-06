use integration_test::actions::{AddDACActorRelationship, DeleteDACActorRelationship};
use integration_test::clients::CliRun;
use integration_test::m;
use integration_test::scenario::Text;
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::json;

use super::super::race_fixture::{note, owner, read_as_reader, ROUNDS};

#[test]
#[mantra_macros::req_test("defra.acp.relationship.concurrent_identical_add")]
fn concurrent_identical_adds_report_one_existing_relationship() {
    let mut test = note(integration_test::scenario_id!());
    // Go can report both concurrent adds as changes or only one, run to run,
    // so it is no reference for the race and the test runs on Rust only.
    test.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp]);
    for round in 1..=ROUNDS {
        test.actions.push(
            AddDACActorRelationship {
                collection: "Note".into(),
                doc_id: Text::reference("note"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                race: true,
                expected_data: m::unordered(json!([
                    {"existedAlready": false},
                    {"existedAlready": true}
                ])),
                common: owner(),
                ..Default::default()
            }
            .into(),
        );
        test.actions.push(
            read_as_reader(json!({"Note": [{"_docID": m::r("note"), "title": "shared note"}]}))
                .into(),
        );
        if round < ROUNDS {
            test.actions.push(
                DeleteDACActorRelationship {
                    collection: "Note".into(),
                    doc_id: Text::reference("note"),
                    relation: "reader".into(),
                    target_identity_seed: Some(2),
                    expected_data: json!({"recordFound": true}),
                    common: owner(),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    test.execute();
}

#[test]
#[should_panic(
    expected = "unsupported op: AddDACActorRelationship argument race is unsupported by the CLI client"
)]
fn cli_rejects_dac_add_race() {
    AddDACActorRelationship {
        race: true,
        ..Default::default()
    }
    .execute_cli(&mut State::default());
}
