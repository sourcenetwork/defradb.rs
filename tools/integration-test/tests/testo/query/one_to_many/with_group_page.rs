use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn group(rating: f64, names: &[&str]) -> Value {
    let members: Vec<_> = names.iter().map(|name| json!({"name":name})).collect();
    json!({"rating":rating,"GROUP":m::unordered(json!(members))})
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.group.page")]
fn each_parent_pages_complete_groups() {
    let mut case = TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddCollection {
            sdl: "type Book { name: String rating: Float author: Author } type Author { name: String published: [Book] }".into(),
            ..Default::default()
        }.into()],
        ..Default::default()
    };
    for name in ["Ana", "Bo"] {
        case.actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name":name})),
                common: Common {
                    capture: captures([(name, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    let books = |docs| AddDoc {
        collection: "Book".into(),
        docs: Some(docs),
        ..Default::default()
    };
    case.actions.push(
        books(vec![
            json!({"name":"a1","rating":4.5,"_authorID":m::r("Ana")}),
            json!({"name":"a2","rating":4.5,"_authorID":m::r("Ana")}),
            json!({"name":"b1","rating":4.5,"_authorID":m::r("Bo")}),
            json!({"name":"b2","rating":4.5,"_authorID":m::r("Bo")}),
        ])
        .into(),
    );
    let page = |window: &str, ana: Vec<Value>, bo: Vec<Value>| {
        Request {
        request: format!("{{ Author(order: {{name: ASC}}) {{ name published(groupBy: [rating]{window}) {{ rating GROUP {{ name }} }} }} }}").into(),
        expected_data: json!({"Author":[{"name":"Ana","published":ana},{"name":"Bo","published":bo}]}),
        ..Default::default()
    }
    };
    let a = group(4.5, &["a1", "a2"]);
    let b = group(4.5, &["b1", "b2"]);
    let c = group(5.0, &["a3", "a4"]);
    case.actions
        .push(page(", limit: 1", vec![a.clone()], vec![b.clone()]).into());
    case.actions.push(
        books(vec![
            json!({"name":"a3","rating":5.0,"_authorID":m::r("Ana")}),
            json!({"name":"a4","rating":5.0,"_authorID":m::r("Ana")}),
        ])
        .into(),
    );
    case.actions.extend([
        page(", order: {rating: ASC}",vec![a.clone(), c.clone()],vec![b.clone()]).into(),
        page(", order: {rating: ASC}, limit: 1",vec![a],vec![b]).into(),
        page(", order: {rating: ASC}, limit: 1, offset: 1",vec![c],vec![]).into(),
        Request {
            request: "{ Author(order: {name: ASC}) { published(order: {name: ASC}, limit: 1) { name } } }".into(),
            expected_data: json!({"Author":[{"published":[{"name":"a1"}]},{"published":[{"name":"b1"}]}]}),
            ..Default::default()
        }.into(),
    ]);
    case.execute();
}
