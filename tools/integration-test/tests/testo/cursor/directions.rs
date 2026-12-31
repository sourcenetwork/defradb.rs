use super::{aged, ages, around, capture_end, page, query, rows, USERS};
use integration_test::actions::{Actions, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::{m, test_case::TestCase};
use serde_json::json;

const INPUT: &[i64] = &[20, 50, 10, 40, 30];

fn capture_edges(request: Request) -> Actions {
    Request {
        common: Common {
            capture: captures([
                ("start", "/data/_cursor/_pageInfo/startCursor"),
                ("end", "/data/_cursor/_pageInfo/endCursor"),
            ]),
            ..Default::default()
        },
        ..request
    }
    .into()
}

fn backward(filter: &str) {
    let mut actions = aged(USERS, INPUT);
    let order = format!("order: {{age: ASC}}{filter}");
    // Bind both endpoint tokens to independent forward pages. The extra 10
    // read before the backward page must never become either endpoint.
    for (size, name) in [(2, "twenty"), (3, "thirty"), (4, "forty"), (5, "fifty")] {
        actions.push(capture_end(
            page(
                &format!("first: {size}, order: {{age: ASC}}"),
                None,
                "age",
                rows(ages(&[10, 20, 30, 40, 50][..size]), size < 5, false),
            ),
            name,
        ));
    }
    let before = |edge, expected| {
        let request = around(
            &format!("{{ _cursor {{ User(last: 2, {order}, before: \""),
            edge,
            "\") { age } _pageInfo { hasNext hasPrev startCursor endCursor } } }",
        );
        query(request, expected)
    };
    let middle = json!({ "_cursor": {
        "User": ages(&[20, 30]),
        "_pageInfo": {
            "hasPrev": true,
            "hasNext": true,
            "startCursor": m::r("twenty"),
            "endCursor": m::r("thirty"),
        },
    } });
    // Four predecessors overflow the three-row window before reaching 50.
    actions.push(
        before(
            "fifty",
            json!({ "_cursor": {
            "User": ages(&[30, 40]),
            "_pageInfo": {
                "hasPrev": true,
                "hasNext": true,
                "startCursor": m::r("thirty"),
                "endCursor": m::r("forty"),
            },
        } }),
        )
        .into(),
    );
    actions.push(capture_edges(before("forty", middle)));
    actions.push(before("start", rows(ages(&[10]), true, false)).into());
    actions.push(
        page(
            &format!("first: 2, {order}"),
            Some(Text::reference("end")),
            "age",
            rows(ages(&[40, 50]), false, true),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging", "defra.cursor.token_encoding")]
fn before_returns_the_logical_endpoints() {
    backward("");
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging", "defra.cursor.token_encoding")]
fn before_without_a_seek_returns_the_same_endpoints() {
    // InScan cannot seek; the cursor keeps a sliding window instead.
    backward(", filter: {age: {_in: [20,50,10,40,30]}}");
}

fn descending(sdl: &str) {
    let mut actions = aged(sdl, INPUT);
    let args = "first: 2, order: {age: DESC}";
    actions.extend([
        capture_end(
            page(args, None, "age", rows(ages(&[50, 40]), true, false)),
            "forty",
        ),
        capture_edges(page(
            args,
            Some(Text::reference("forty")),
            "age",
            rows(ages(&[30, 20]), true, true),
        )),
        page(
            args,
            Some(Text::reference("end")),
            "age",
            rows(ages(&[10]), false, true),
        )
        .into(),
        query(
            around(
                "{ _cursor { User(last: 2, order: {age: DESC}, before: \"",
                "start",
                "\") { age } _pageInfo { hasNext hasPrev startCursor endCursor } } }",
            ),
            rows(ages(&[50, 40]), true, false),
        )
        .into(),
        query(
            around(
                "{ _cursor { User(last: 2, order: {age: DESC}, before: \"",
                "end",
                "\") { age } _pageInfo { hasNext hasPrev startCursor endCursor } } }",
            ),
            json!({ "_cursor": {
                "User": ages(&[40, 30]),
                "_pageInfo": {
                    "hasPrev": true,
                    "hasNext": true,
                    "startCursor": m::r("forty"),
                    "endCursor": m::r("start"),
                },
            } }),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn descending_pages_on_an_ascending_index() {
    descending(USERS);
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn descending_pages_on_a_descending_index() {
    descending("type User { name: String age: Int @index(direction: DESC) }");
}
