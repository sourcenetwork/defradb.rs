use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn library() -> Vec<Actions> {
    let mut actions = vec![
        AddCollection {
            sdl: "type Author { name: String books: [Book] }
              type Book { title: String author: Author chapters: [Chapter] }
              type Chapter { title: String book: Book }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"name":"Ada"})),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (book, chapters) in [("One", ["C", "A", "B"]), ("Two", ["E", "F", "D"])] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":book,"_authorID":m::r("ada")})),
                common: Common {
                    capture: captures([(book, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        for title in chapters {
            actions.push(
                AddDoc {
                    collection: "Chapter".into(),
                    doc_map: Some(json!({"title":title,"_bookID":m::r(book)})),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    actions
}

fn read(request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn each_book_pages_its_own_chapters() {
    let mut actions = library();
    actions.extend([
        read("{ Book(order:{title:ASC}) { chapters(order:{title:ASC},offset:1){title} } }",
            json!({"Book":[{"chapters":[{"title":"B"},{"title":"C"}]},{"chapters":[{"title":"E"},{"title":"F"}]}]})),
        read("{ Author { books(order:{title:ASC}) { chapters(order:{title:ASC},offset:1){title} } } }",
            json!({"Author":[{"books":[{"chapters":[{"title":"B"},{"title":"C"}]},{"chapters":[{"title":"E"},{"title":"F"}]}]}]})),
        read("{ Author { books(order:{title:ASC}) { chapters(order:{title:ASC},offset:1,limit:1){title} } } }",
            json!({"Author":[{"books":[{"chapters":[{"title":"B"}]},{"chapters":[{"title":"E"}]}]}]})),
        read("{ Author { books { chapters(order:{title:ASC},offset:3){title} } } }",
            json!({"Author":[{"books":[{"chapters":[]},{"chapters":[]}]}]})),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn a_book_page_does_not_change_the_count_or_the_chapter_page() {
    let mut actions = library();
    actions.push(read("{ Author { COUNT(books:{}) shelf:books(order:{title:ASC},offset:1,limit:1) { title middle:chapters(order:{title:ASC},offset:1,limit:1){title} } } }",
        json!({"Author":[{"COUNT":2,"shelf":[{"title":"Two","middle":[{"title":"E"}]}]}]})));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn a_zero_limit_keeps_all_matches_for_the_deferred_page() {
    let mut actions = library();
    actions.push(read(
        "{ Author { COUNT(books:{}) books(order:{title:ASC},offset:1,limit:0){title} } }",
        json!({"Author":[{"COUNT":2,"books":[{"title":"Two"}]}]}),
    ));
    actions.push(read(
        r#"{ Author {
            COUNT(books:{})
            books(filter:{title:{_eq:"One"}}){title}
            all:books(order:{title:ASC},limit:0){title}
        } }"#,
        json!({"Author":[{
            "COUNT":2,
            "books":[{"title":"One"}],
            "all":[{"title":"One"},{"title":"Two"}]
        }]}),
    ));
    actions.push(
        Request {
            request: "{ Author { books(order:{title:ASC}) { chapters(limit:0){title} } } }".into(),
            expected_data: json!({"Author":[{"books":[
                {"chapters":[{"title":"A"},{"title":"B"},{"title":"C"}]},
                {"chapters":[{"title":"D"},{"title":"E"},{"title":"F"}]}
            ]}]}),
            common: Common {
                compare: Some(true),
                unordered: vec![
                    "/data/Author/0/books/0/chapters".into(),
                    "/data/Author/0/books/1/chapters".into(),
                ],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(read(
        "{ Author { books(order:{title:ASC}) { chapters(order:{title:ASC},offset:1,limit:0){title} } } }",
        json!({"Author":[{"books":[
            {"chapters":[{"title":"B"},{"title":"C"}]},
            {"chapters":[{"title":"E"},{"title":"F"}]}
        ]}]}),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn repeated_pages_share_their_child_projection() {
    let mut actions = library();
    actions.push(read(
        r#"query {
            Author {
                books(order:{title:ASC}) { title page:chapters(order:{title:ASC},offset:1,limit:1){title} }
                books(order:{title:ASC}) { ...Owners }
            }
        }
        fragment Owners on Book { page:chapters(limit:1,offset:1,order:{title:ASC}){_bookID} }"#,
        json!({"Author":[{"books":[
            {"title":"One","page":[{"title":"B","_bookID":m::r("One")}]},
            {"title":"Two","page":[{"title":"E","_bookID":m::r("Two")}]}
        ]}]}),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn an_exact_repeat_under_a_single_parent_takes_one_page() {
    let mut actions = library();
    actions.push(read(
        r#"{ Chapter(filter:{title:{_eq:"A"}}) { book {
            chapters(order:{title:ASC},offset:1,limit:1){title}
            chapters(order:{title:ASC},offset:1,limit:1){title}
            first:chapters(order:{title:ASC},limit:1){title}
        } } }"#,
        json!({"Chapter":[{"book":{"chapters":[{"title":"B"}],"first":[{"title":"A"}]}}]}),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn conflicting_pages_require_distinct_response_keys() {
    let mut actions = library();
    for (request, error) in [
        (
            "{ Author { books { page:chapters(offset:1){title} page:chapters(offset:2){title} } } }",
            r#"Fields "page" conflict because they have differing arguments"#,
        ),
        (
            "{ Author { books { page:chapters(limit:1){title} page:author{name} } } }",
            r#"Fields "page" conflict because chapters and author are different fields"#,
        ),
        (
            "{ Author { books { title } books } }",
            r#"Fields "books" conflict because only one has a sub selection."#,
        ),
    ] {
        actions.push(
            Request {
                request: request.into(),
                expected_error: Some(error.into()),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.nested_list_page")]
fn a_single_parent_can_also_hold_a_paged_list() {
    let mut actions = library();
    actions.push(read(r#"{ Chapter(filter:{title:{_eq:"A"}}) { book { chapters(order:{title:DESC},offset:2){title} } } }"#,
        json!({"Chapter":[{"book":{"chapters":[{"title":"A"}]}}]})));
    TestCase::from_actions(actions).execute();
}
