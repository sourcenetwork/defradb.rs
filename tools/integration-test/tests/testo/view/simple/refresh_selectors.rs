use integration_test::actions::{
    AddCollection, AddDoc, AddView, GetCollections, PatchCollection, RefreshViews, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn order(total: i64) -> AddDoc {
    AddDoc {
        collection: "Orders".into(),
        doc_map: Some(json!({"total": total})),
        ..Default::default()
    }
}

fn view(name: &str) -> AddView {
    AddView {
        query: "Orders { total }".into(),
        sdl: format!("type {name} @storage(mode: Materialized) {{ total: Int }}").into(),
        ..Default::default()
    }
}

fn totals(source: &[i64], selected: &[i64]) -> Request {
    let rows = |values: &[i64]| {
        values
            .iter()
            .map(|total| json!({"total": total}))
            .collect::<Vec<_>>()
    };
    Request {
        request: "query {
            Orders(order: {total: ASC}) { total }
            FirstView(order: {total: ASC}) { total }
            SecondView(order: {total: ASC}) { total }
        }"
        .into(),
        expected_data: json!({
            "Orders": rows(source),
            "FirstView": rows(selected),
            "SecondView": [{"total": 11}],
        }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.refresh.by_id")]
fn refresh_by_collection_and_version_id_updates_only_the_patched_view() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Orders { total: Int }".into(),
                ..Default::default()
            }
            .into(),
            order(11).into(),
            view("FirstView").into(),
            view("SecondView").into(),
            order(23).into(),
            totals(&[11, 23], &[11]).into(),
            PatchCollection {
                patch: r#"[{"op":"add","path":"/FirstView/Fields/-","value":{"Name":"note","Kind":"String"}}]"#.into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("FirstView".into()),
                filtered: true,
                expected_data: json!({"collections": [m::object(json!({
                    "Name": "FirstView",
                    "IsActive": true,
                    "ViewStorage": "Materialized",
                    "CollectionID": m::unique("viewIDs"),
                    "VersionID": m::unique("viewIDs"),
                }))]}),
                common: Common {
                    capture: captures([
                        ("collection", "/collections/0/CollectionID"),
                        ("version", "/collections/0/VersionID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // A schema change can rebuild the view. Make the active version stale too.
            order(29).into(),
            // Advance the source after each refresh, before reading either view.
            RefreshViews {
                collection_id: Some(Text::reference("collection")),
                ..Default::default()
            }
            .into(),
            order(37).into(),
            totals(&[11, 23, 29, 37], &[11, 23, 29]).into(),
            RefreshViews {
                version_id: Some(Text::reference("version")),
                ..Default::default()
            }
            .into(),
            order(41).into(),
            totals(&[11, 23, 29, 37, 41], &[11, 23, 29, 37]).into(),
        ],
        ..Default::default()
    }
    .execute();
}
