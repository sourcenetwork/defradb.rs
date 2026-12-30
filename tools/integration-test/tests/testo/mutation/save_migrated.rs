//! Saving by ID applies the current version's lens before the supplied patch.
use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, ConfigureMigration, PatchCollection, Request, SaveDocs, TxnBegin,
    TxnCommit, TxnDiscard,
};
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[derive(Clone, Copy)]
enum Finish {
    Auto,
    Commit,
    Discard,
}

fn save(id: &'static str, finish: Finish, supplied: Option<bool>) {
    let mut actions = vec![
        AddCollection {
            sdl: "type Users { name: String }".into(),
            ..Default::default()
        }.into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "John"})),
            common: Common {
                capture: captures([("john", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }.into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"verified","Kind":"Boolean"}}]"#.into(),
            ..Default::default()
        }.into(),
        ConfigureMigration {
            source_version_id: "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu".into(),
            destination_version_id: "bafyreigqfjat435ghyt66tdaucp7oi2mke5jafx3jw3rozanopihr2vf44".into(),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({"dst": "verified", "value": true}),
                    path: "bin/lenses/set-default.wasm".into()
                }])
            },
            ..Default::default()
        }.into(),
    ];
    let txn = match finish {
        Finish::Auto => None,
        Finish::Commit | Finish::Discard => {
            actions.push(TxnBegin::default().into());
            Some(0)
        }
    };
    let mut patch = json!({"_docID":{"$ref":"john"},"name":"Jane"});
    if let Some(value) = supplied {
        patch["verified"] = json!(value);
    }
    actions.push(
        SaveDocs {
            collection: "Users".into(),
            docs: vec![patch],
            txn,
            expected_data: json!({"docIDs":[{"$ref":"john"}]}),
            ..Default::default()
        }
        .into(),
    );
    let read = |txn, name: &str, verified: bool| Request {
        txn,
        request: "{ Users { _docID name verified } }".into(),
        expected_data: json!({"Users":[{"_docID":{"$ref":"john"},"name":name,"verified":verified}]}),
        ..Default::default()
    };
    let expected = supplied.unwrap_or(true);
    if txn.is_some() {
        actions.push(read(txn, "Jane", expected).into());
    }
    match finish {
        Finish::Auto => {}
        Finish::Commit => actions.push(TxnCommit::default().into()),
        Finish::Discard => actions.push(TxnDiscard::default().into()),
    }
    actions.push(match finish {
        Finish::Discard => read(None, "John", true).into(),
        _ => read(None, "Jane", expected).into(),
    });
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.save_many.migration")]
fn a_named_save_keeps_an_omitted_lens_value() {
    save(integration_test::scenario_id!(), Finish::Auto, None);
}

#[test]
#[mantra_macros::req_test("defra.save_many.migration")]
fn a_committed_named_save_keeps_an_omitted_lens_value() {
    save(integration_test::scenario_id!(), Finish::Commit, None);
}

#[test]
#[mantra_macros::req_test("defra.save_many.migration")]
fn a_supplied_false_wins_over_the_lens() {
    save(integration_test::scenario_id!(), Finish::Auto, Some(false));
}

#[test]
#[mantra_macros::req_test("defra.save_many.migration")]
fn a_committed_false_wins_over_the_lens() {
    save(
        integration_test::scenario_id!(),
        Finish::Commit,
        Some(false),
    );
}

#[test]
#[mantra_macros::req_test("defra.save_many.migration")]
fn discarding_a_named_save_keeps_the_original_document() {
    save(
        integration_test::scenario_id!(),
        Finish::Discard,
        Some(false),
    );
}
