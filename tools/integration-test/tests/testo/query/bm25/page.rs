//! `order: {_alias: {score: DESC}}` with a `limit` reads the best matches
//! instead of the collection, and answers the page the whole ranking gives.
//!
//! Every document holds four words, so the term's count alone sets its score:
//! "f" holds it three times, "c" twice, "a" and "d" once each (a tie, which
//! keeps the order they were created in), "b" and "e" not at all.

use super::simple::case;
use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, Request, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

const SDL: &str = "type Note { name: String  text: String @fulltext }";

const NOTES: [(&str, &str); 6] = [
    ("a", "apple one two three"),
    ("b", "red blue gold grey"),
    ("c", "apple apple four five"),
    ("d", "apple six seven eight"),
    ("e", "red blue gold pink"),
    ("f", "apple apple apple nine"),
];

const RANKING: [&str; 6] = ["f", "c", "a", "d", "b", "e"];

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn note((name, text): (&str, &str)) -> Actions {
    AddDoc {
        collection: "Note".into(),
        doc_map: Some(json!({ "name": name, "text": text })),
        ..Default::default()
    }
    .into()
}

fn notes() -> Vec<Actions> {
    std::iter::once(collection(SDL))
        .chain(NOTES.map(note))
        .collect()
}

fn request(request: String, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

fn ranked(arguments: &str, term: &str) -> String {
    format!(
        r#"Note(order: {{_alias: {{score: DESC}}}} {arguments}) {{
            name
            score: BM25(query: "{term}", fields: ["text"])
        }}"#
    )
}

/// The rows `names`, with the score of the ones in `unmatched` at 0.
fn rows(names: &[&str], unmatched: &[&str]) -> Value {
    names
        .iter()
        .map(|name| {
            let score = match unmatched.contains(name) {
                true => json!(0.0),
                false => m::positive(),
            };
            json!({ "name": name, "score": score })
        })
        .collect()
}

fn page(arguments: &str, term: &str, names: &[&str], unmatched: &[&str]) -> Actions {
    request(
        format!("query {{ {} }}", ranked(arguments, term)),
        json!({ "Note": rows(names, unmatched) }),
    )
}

fn explained(arguments: &str, term: &str, expected: Value) -> Actions {
    request(
        format!(
            "query @explain(type: execute) {{ {} }}",
            ranked(arguments, term)
        ),
        expected,
    )
}

/// The page's scan is asked for `pulls` rows and reads `documents` to answer.
fn reads(arguments: &str, term: &str, documents: u64, pulls: u64) -> Actions {
    explained(
        arguments,
        term,
        m::explain_target(
            "scanNode",
            false,
            0,
            json!({
                "iterations": pulls,
                "docFetches": documents,
                "fieldFetches": 2 * documents,
                "indexFetches": 0,
            }),
        ),
    )
}

/// Notes that hold the term nowhere, or once in a longer text than any note
/// above, which scores below all of them.
fn more_notes() -> Vec<Actions> {
    let notes: Vec<Value> = (0..30)
        .map(|i| {
            let term = if i % 2 == 0 { "apple" } else { "plum" };
            json!({ "name": format!("n{i}"), "text": format!("{term} {}", "filler ".repeat(20 + i)) })
        })
        .collect();
    vec![AddDoc {
        collection: "Note".into(),
        docs: Some(notes),
        ..Default::default()
    }
    .into()]
}

/// A search of `NOTES` for a term they hold.
fn apple(arguments: &str, names: &[&str]) -> Actions {
    page(arguments, "apple", names, &["b", "e"])
}

/// Without a `limit` the whole collection is read and sorted, which gives the
/// ranking every page is cut from.
#[test]
#[mantra_macros::req_test("defra.bm25.order")]
fn a_page_is_a_slice_of_the_whole_ranking() {
    let mut actions = notes();
    actions.push(apple("", &RANKING));
    for (limit, offset) in [
        (1, 0),
        (2, 0),
        (3, 0),
        (4, 0),
        (5, 0),
        (9, 0),
        (2, 1),
        (2, 3),
    ] {
        let end = (offset + limit).min(RANKING.len());
        actions.push(apple(
            &format!("limit: {limit}, offset: {offset}"),
            &RANKING[offset..end],
        ));
    }
    actions.push(apple("limit: 2, offset: 6", &[]));
    case(integration_test::scenario_id!(), actions);
}

/// The page costs its own rows, and the same after the collection has grown by
/// documents that match and documents that do not.
#[test]
#[mantra_macros::req_test("defra.bm25.page_cost")]
fn a_page_reads_only_its_own_documents() {
    let mut actions = notes();
    actions.push(reads("limit: 2", "apple", 2, 2));
    actions.push(reads("limit: 2, offset: 1", "apple", 3, 3));
    // Four notes match. The fifth row is "b", the first that does not, and "a"
    // is stored before it.
    actions.push(reads("limit: 5", "apple", 6, 5));
    actions.extend(more_notes());
    actions.push(reads("limit: 2", "apple", 2, 2));
    actions.push(explained(
        "limit: 2",
        "apple",
        m::explain_target(
            "bm25Node",
            false,
            0,
            json!({ "iterations": 2, "query": "apple", "docsScored": 19 }),
        ),
    ));
    actions.push(apple("limit: 2", &["f", "c"]));
    case(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.page_cost")]
fn a_score_floor_reads_no_document_below_it() {
    let above = "filter: {_alias: {score: {_gt: 0}}}, limit: 6";
    let from = "filter: {_alias: {score: {_geq: 0}}}, limit: 6";
    let above_alias = "filter: {_alias: {score: {_gte: 0.01}}}, limit: 6";
    let high = "filter: {_alias: {score: {_gt: 100}}}, limit: 6";
    let mut actions = notes();
    actions.push(apple(above, &RANKING[..4]));
    actions.push(reads(above, "apple", 4, 5));
    actions.push(reads(above_alias, "apple", 4, 5));
    actions.push(apple(from, &RANKING));
    actions.push(apple(high, &[]));
    actions.push(reads(high, "apple", 0, 1));
    case(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.page_cost")]
fn a_term_nothing_holds_reads_only_the_page() {
    let mut actions = notes();
    actions.push(page("limit: 2", "cherry", &["a", "b"], &["a", "b"]));
    actions.push(reads("limit: 2", "cherry", 2, 2));
    case(integration_test::scenario_id!(), actions);
}

/// The best matches are Alice's alone. Bob's page is filled from the ones
/// after them, and then from his readable note that does not match.
#[test]
#[mantra_macros::req_test("defra.bm25.order")]
fn a_page_holds_only_documents_the_reader_can_read() {
    let owned = |note: (&str, &str), owner: Option<u64>| -> Actions {
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "name": note.0, "text": note.1 })),
            common: Common {
                identity_seed: owner,
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let read = |seed: u64, limit: u64, names: &[&str]| -> Actions {
        Request {
            request: format!(
                "query {{ {} }}",
                ranked(&format!("limit: {limit}"), "apple")
            )
            .into(),
            expected_data: json!({ "Note": rows(names, &["b", "e"]) }),
            common: Common {
                identity_seed: Some(seed),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Note @policy(id: ""#),
                Text::reference("policy"),
                Text::from(
                    r#"", resource: "users") { name: String  text: String @fulltext }"#.to_owned(),
                ),
            ]),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(NOTES.map(|note| {
        let hidden = ["f", "c", "e"].contains(&note.0);
        owned(note, hidden.then_some(1))
    }));
    actions.push(read(1, 6, &RANKING));
    actions.push(read(2, 1, &["a"]));
    actions.push(read(2, 2, &["a", "d"]));
    actions.push(read(2, 6, &["a", "d", "b"]));
    case(integration_test::scenario_id!(), actions);
}

/// The transaction's page ranks the note it created and the one it changed,
/// and leaves out the one it deleted. Nobody else sees that before the commit.
#[test]
#[mantra_macros::req_test("defra.bm25.order")]
fn a_page_in_a_transaction_ranks_its_own_writes() {
    let within = |request: String, expected: Value| -> Actions {
        Request {
            txn: Some(0),
            request: request.into(),
            expected_data: expected,
            ..Default::default()
        }
        .into()
    };
    let written = |mutation: &str, call: &str| {
        within(
            format!("mutation {{ {mutation}{call} {{ _docID }} }}"),
            json!({ mutation: [{ "_docID": m::doc_id() }] }),
        )
    };
    let mut actions = notes();
    actions.extend([
        TxnBegin::default().into(),
        written(
            "create_Note",
            r#"(input: {name: "g", text: "apple apple apple apple"})"#,
        ),
        written(
            "update_Note",
            r#"(filter: {name: {_eq: "b"}}, input: {text: "apple apple apple ten"})"#,
        ),
        written("delete_Note", r#"(filter: {name: {_eq: "c"}})"#),
        within(
            format!("query {{ {} }}", ranked("limit: 4", "apple")),
            json!({ "Note": rows(&["g", "b", "f", "a"], &[]) }),
        ),
        apple("limit: 4", &RANKING[..4]),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        page("limit: 4", "apple", &["g", "b", "f", "a"], &[]),
    ]);
    case(integration_test::scenario_id!(), actions);
}

/// Only the search that orders the page is read best first. Another search and
/// a relation selected beside it answer for the page's rows as they do alone.
#[test]
#[mantra_macros::req_test("defra.bm25.order")]
fn a_page_keeps_the_other_scores_and_relations_of_its_rows() {
    let sdl = "type Book { title: String  notes: [Note] }
        type Note { name: String  text: String @fulltext  book: Book @primary }";
    let mut actions = vec![
        collection(sdl),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Fruit" })),
            common: Common {
                capture: captures([("book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(NOTES.map(|(name, text)| {
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "name": name, "text": text, "book": m::r("book") })),
            ..Default::default()
        }
        .into()
    }));
    let row = |name: &str, four: Value| {
        json!({
            "name": name,
            "score": m::positive(),
            "four": four,
            "book": { "title": "Fruit", "notes": m::length(6) },
        })
    };
    actions.push(request(
        r#"query {
            Note(order: {_alias: {score: DESC}}, limit: 2) {
                name
                score: BM25(query: "apple", fields: ["text"])
                four: BM25(query: "four", fields: ["text"])
                book { title notes { name } }
            }
        }"#
        .to_owned(),
        json!({ "Note": [row("f", json!(0.0)), row("c", m::positive())] }),
    ));
    case(integration_test::scenario_id!(), actions);
}

/// A page's scores are the ones the whole ranking gives the same documents,
/// each the sum of what its two fields score.
#[test]
#[mantra_macros::req_test("defra.bm25.order")]
fn a_page_over_two_fields_adds_their_scores() {
    let ranked = |arguments: &str| {
        format!(
            r#"query {{ Note(order: {{_alias: {{score: DESC}}}} {arguments}) {{
                name
                score: BM25(query: "apple", fields: ["title", "text"])
            }} }}"#
        )
    };
    let mut actions = vec![collection(
        "type Note { name: String  title: String @fulltext  text: String @fulltext }",
    )];
    for (name, title, text) in [
        ("one field", "red", "apple two three"),
        ("both", "apple", "apple two three"),
        ("neither", "blue", "one two three"),
    ] {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "name": name, "title": title, "text": text })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: ranked("").into(),
            expected_data: json!({ "Note": rows(&["both", "one field", "neither"], &["neither"]) }),
            common: Common {
                capture: captures([
                    ("both", "/data/Note/0/score"),
                    ("one", "/data/Note/1/score"),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(request(
        ranked("limit: 2"),
        json!({ "Note": [
            { "name": "both", "score": m::r("both") },
            { "name": "one field", "score": m::r("one") },
        ] }),
    ));
    case(integration_test::scenario_id!(), actions);
}

/// The plan an explain describes is the one the page runs: the scan is
/// ordered already, so nothing sorts it.
#[test]
#[mantra_macros::req_test("defra.bm25.page_cost")]
fn a_page_explains_the_read_it_makes() {
    let mut actions = notes();
    actions.push(request(
        format!("query @explain {{ {} }}", ranked("limit: 2", "apple")),
        json!({ "explain": { "operationNode": [{ "selectTopNode": { "limitNode": {
            "limit": 2,
            "offset": 0,
            "bm25Node": { "selectNode": {
                "docID": null,
                "filter": null,
                "scanNode": {
                    "collectionID": m::nonempty_string(),
                    "collectionName": "Note",
                    "filter": null,
                    "prefixes": ["/1"],
                },
            } },
        } } }] } }),
    ));
    case(integration_test::scenario_id!(), actions);
}
