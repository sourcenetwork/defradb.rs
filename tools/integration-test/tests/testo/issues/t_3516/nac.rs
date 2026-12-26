use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddNACActorRelationship, AddNACCollectionRelationship, Close,
    Request, Start, TxnBegin, TxnCommit,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.function.nac_scope")]
fn a_collection_reader_computes_functions_without_a_node_wide_grant() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(super::RUST_CLIENTS),
        actions: vec![
            Close { keep_data: true, ..Default::default() }.into(),
            Start { enable_nac: true, common: seed(1), ..Default::default() }.into(),
            AddLens {
                lens: Lens { lenses: Some(vec![LensModule {
                    path: "bin/lenses/copy.wasm".into(),
                    arguments: json!({"src":"name", "dst":"displayName"}),
                }]) },
                common: Common { capture: captures([("lens", "/lensID")]), ..seed(1) },
                ..Default::default()
            }.into(),
            AddNACActorRelationship {
                relation: "create-collection".into(), target_identity_seed: Some(2),
                expected_data: json!({"existedAlready":false}), common: seed(1), ..Default::default()
            }.into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Users { name: String age: Int displayName: String @function(transform: \""),
                    Text::reference("lens"), Text::from("\") }"),
                ]),
                common: seed(2), ..Default::default()
            }.into(),
            AddDoc {
                collection: "Users".into(), doc_map: Some(json!({"name":"Ada", "age":1})),
                common: Common { capture: captures([("ada", "/docID")]), ..seed(2) }, ..Default::default()
            }.into(),
            AddNACCollectionRelationship {
                collection: "Users".into(), relation: "reader".into(), target_identity_seed: Some(3),
                expected_data: json!({"existedAlready":false}), common: seed(2), ..Default::default()
            }.into(),
            Request {
                request: "{ Users(filter: {displayName: {_eq: \"Ada\"}}) { name displayName } }".into(),
                expected_data: json!({"Users":[{"name":"Ada", "displayName":"Ada"}]}),
                common: seed(3), ..Default::default()
            }.into(),
            Request {
                request: "{ COUNT(Users: {filter: {displayName: {_eq: \"Ada\"}}}) }".into(),
                expected_data: json!({"COUNT":1}), common: seed(3), ..Default::default()
            }.into(),
            Request {
                request: Text::concat([
                    Text::from("mutation { update_Users(docID: [\""), Text::reference("ada"),
                    Text::from("\"], filter: {displayName: {_eq: \"Grace\"}}, input: {age:9}) { name age displayName } }"),
                ]),
                expected_data: json!({"update_Users":[]}), common: seed(2), ..Default::default()
            }.into(),
            Request {
                request: Text::concat([
                    Text::from("mutation { update_Users(docID: [\""), Text::reference("ada"),
                    Text::from("\"], filter: {displayName: {_eq: \"Ada\"}}, input: {age:2}) { name age displayName } }"),
                ]),
                expected_data: json!({"update_Users":[{"name":"Ada", "age":2, "displayName":"Ada"}]}),
                common: seed(2), ..Default::default()
            }.into(),
            TxnBegin { common: seed(2), ..Default::default() }.into(),
            Request {
                txn: Some(0),
                request: "mutation { update_Users(filter: {displayName: {_eq: \"Ada\"}}, input: {name:\"Grace\"}) { name displayName } }".into(),
                expected_data: json!({"update_Users":[{"name":"Grace", "displayName":"Grace"}]}),
                common: seed(2), ..Default::default()
            }.into(),
            TxnCommit { txn:0, common: seed(2), ..Default::default() }.into(),
            Request {
                request: "{ Users { name age displayName } }".into(),
                expected_data: json!({"Users":[{"name":"Grace", "age":2, "displayName":"Grace"}]}),
                common: seed(3), ..Default::default()
            }.into(),
            Request {
                request: "{ Users { displayName } }".into(),
                expected_error: Some("not authorized to perform operation. Permission: get-collection".into()),
                common: seed(4), ..Default::default()
            }.into(),
        ], ..Default::default()
    }.execute();
}
