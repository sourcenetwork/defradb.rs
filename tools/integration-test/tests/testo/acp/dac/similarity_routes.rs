//! A similarity query on a collection under a document policy uses its vector
//! index and still returns exactly the rows the reader may see
//! (`defra.query.simple.similarity.protected_vector`).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc,
    DeleteDACActorRelationship, DeleteDoc, NewNode, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

/// The owner, who reads everything it writes.
const ALICE: u64 = 1;
/// A reader Alice grants, who then sees only what she granted.
const BOB: u64 = 2;

/// Every query uses the dot-product direction of `[1, 0, 0]`.
const VECTOR: &str = "[1, 0, 0]";

/// The scenarios of this file cover behaviour of ours: the vector index routing
/// a protected similarity query, and its explain. Go routes none of it, so they
/// run on every client but go-http.
fn protected_case(actions: Vec<Actions>) -> TestCase {
    let mut case = TestCase::from_actions(actions);
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case
}

/// The notes under a flat (exact) index, the default shape.
fn notes() -> Vec<Actions> {
    notes_with("flat: {metric: DOT}")
}

fn as_identity(identity: u64) -> Common {
    Common {
        identity_seed: Some(identity),
        ..Default::default()
    }
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.to_owned()),
        ..Default::default()
    }
}

/// The parcel of notes: the four nearest overall Alice owns, and three further
/// ones she grants Bob. `Note` carries an exact vector index.
fn notes_with(algorithm: &str) -> Vec<Actions> {
    notes_without_vector(algorithm, None)
}

/// The same parcel, with one extra note that has no vector, so the index never
/// holds it and only the collection read can return it.
fn notes_without_vector(algorithm: &str, absent: Option<&str>) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(ALICE),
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
                Text::from(format!(
                    r#"", resource: "users") {{
                        title: String
                        vec: [Float32!] @index(vector: {{dimensions: 3, {algorithm}}})
                    }}"#
                )),
            ]),
            ..Default::default()
        }
        .into(),
    ];
    // The first four are nearest to the query vector and stay Alice's; the last
    // three are farther and Bob may read them.
    let mut notes = vec![
        ("a0", 10.0),
        ("a1", 9.0),
        ("a2", 8.0),
        ("a3", 7.0),
        ("b4", 4.0),
        ("b5", 3.0),
        ("b6", 2.0),
    ];
    if let Some(title) = absent {
        notes.push((title, f64::NAN));
    }
    for (title, x) in notes {
        let doc_map = if x.is_nan() {
            json!({ "title": title })
        } else {
            json!({ "title": title, "vec": [x, 0, 0] })
        };
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(doc_map),
                common: Common {
                    identity_seed: Some(ALICE),
                    capture: captures([(title, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

/// Alice grants Bob `reader` on each of the three further notes.
fn grant_bob() -> Vec<Actions> {
    ["b4", "b5", "b6"]
        .into_iter()
        .map(|title| {
            AddDACActorRelationship {
                collection: "Note".into(),
                doc_id: Text::reference(title),
                relation: "reader".into(),
                target_identity_seed: Some(BOB),
                expected_data: json!({ "existedAlready": false }),
                common: as_identity(ALICE),
                ..Default::default()
            }
            .into()
        })
        .collect()
}

/// The page of notes a reader sees, best first, with their dot-product scores.
fn page(titles: &[&str], scores: &[f64]) -> Value {
    json!(titles
        .iter()
        .zip(scores)
        .map(|(title, score)| json!({
            "title": title,
            "sim": m::similarity_score("DOT", json!([score, 0, 0]), json!([1, 0, 0])),
        }))
        .collect::<Vec<_>>())
}

/// No `VECTOR_INDEX_UNUSED` warning: the response carries no `extensions`, or
/// an empty object, but never a `warnings` list.
fn routed() -> Value {
    m::any_of(json!([null, {}]))
}

fn similarity(limit: u64, identity: Option<u64>) -> Request {
    similarity_page(limit, 0, identity)
}

/// The same query after skipping `offset` rows.
fn similarity_page(limit: u64, offset: u64, identity: Option<u64>) -> Request {
    Request {
        request: format!(
            "query {{ Note(limit: {limit}, offset: {offset}, order: {{_alias: {{sim: DESC}}}}) {{
                title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
            }} }}"
        )
        .into(),
        expected_extensions: routed(),
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The same query under execute explain, whose scan must name the index and
/// report what the page protocol read to fill it.
fn explained(limit: u64, identity: u64, scan: Value) -> Request {
    Request {
        request: format!(
            "query @explain(type: execute) {{ Note(limit: {limit}, order: {{_alias: {{sim: DESC}}}}) {{
                title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
            }} }}"
        )
        .into(),
        expected_data: m::explain_target("scanNode", false, 0, scan),
        common: as_identity(identity),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_protected_page_is_the_readers_nearest_notes() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        // Alice reads everything she wrote: the four nearest overall.
        Request {
            expected_data: json!({ "Note": page(&["a0", "a1"], &[10.0, 9.0]) }),
            ..similarity(2, Some(ALICE))
        }
        .into(),
        // Bob reads only the three she granted, so the nearest overall are his
        // only after the search widened past the four hidden ones.
        Request {
            expected_data: json!({ "Note": page(&["b4", "b5"], &[4.0, 3.0]) }),
            ..similarity(2, Some(BOB))
        }
        .into(),
        // Anonymous reads nothing: an empty page, not an error.
        Request {
            expected_data: json!({ "Note": [] }),
            ..similarity(2, None)
        }
        .into(),
        // Alice's page fills from the first batch: two candidates, both hers.
        // A Flat search reads every indexed vector, so even with nothing hidden
        // the routed explain reports only the entries for her two rows.
        explained(
            2,
            ALICE,
            json!({
                "iterations": 3,
                "docFetches": 2,
                "fieldFetches": 4,
                "indexFetches": 2,
                "vectorIndex": "Note_vec_ASC",
            }),
        )
        .into(),
        // Bob's four nearest candidates are hidden, so the scan widens past
        // them, and stops at his second readable row: the rest of the widened
        // batch (his third note) is never read. Every count below is the rows
        // that survived the read check, so Bob's explain is the same as Alice's
        // and shows nothing of the hidden candidates or the unread tail.
        //
        // `indexFetches` is redacted the same way. The index really read 2, then
        // 4, then 8 entries as it widened, plus 7 metadata lookups; a routed
        // scan reports only the entries for the rows that survived, which is
        // what an unprotected routed page reports too.
        explained(
            2,
            BOB,
            json!({
                "iterations": 3,
                "docFetches": 2,
                "fieldFetches": 4,
                "indexFetches": 2,
                "vectorIndex": "Note_vec_ASC",
            }),
        )
        .into(),
    ]);
    protected_case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_revoked_grant_leaves_the_page_at_the_next_query() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        Request {
            expected_data: json!({ "Note": page(&["b4", "b5"], &[4.0, 3.0]) }),
            ..similarity(2, Some(BOB))
        }
        .into(),
        DeleteDACActorRelationship {
            collection: "Note".into(),
            doc_id: Text::reference("b4"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "recordFound": true }),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
        // The next query decides at its own snapshot, so Bob's page moves down.
        Request {
            expected_data: json!({ "Note": page(&["b5", "b6"], &[3.0, 2.0]) }),
            ..similarity(2, Some(BOB))
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_protected_page_after_an_offset_is_the_readers_next_rows() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        // Bob skips his nearest readable note and gets the two after it.
        Request {
            expected_data: json!({ "Note": page(&["b5", "b6"], &[3.0, 2.0]) }),
            ..similarity_page(2, 1, Some(BOB))
        }
        .into(),
        // Alice skips her nearest: the page starts at her second.
        Request {
            expected_data: json!({ "Note": page(&["a1", "a2"], &[9.0, 8.0]) }),
            ..similarity_page(2, 1, Some(ALICE))
        }
        .into(),
        // The offset is part of the page, so Bob's page is two past the four
        // hidden notes he may not read.
        Request {
            expected_data: json!({ "Note": page(&["b4", "b5"], &[4.0, 3.0]) }),
            ..similarity_page(2, 0, Some(BOB))
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_page_wider_than_the_readers_rows_comes_from_the_collection_read() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        // Bob may read three notes. Asking for four empties the index (its six
        // candidates are hidden from him), so the collection read supplies the
        // three, in similarity order, with no duplicate of anything the routed
        // phase already returned.
        Request {
            expected_data: json!({ "Note": page(&["b4", "b5", "b6"], &[4.0, 3.0, 2.0]) }),
            ..similarity(4, Some(BOB))
        }
        .into(),
        // Alice owns everything, so the same width is answered by the index.
        Request {
            expected_data: json!({ "Note": page(&["a0", "a1", "a2", "a3"], &[10.0, 9.0, 8.0, 7.0]) }),
            ..similarity(4, Some(ALICE))
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

/// A note with no vector is never in the index, so only the collection read
/// can return it. Bob may read it, so when the index cannot fill his page the
/// fallback hands it over, after the notes the routed phase already produced.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_protected_fallback_returns_a_readable_note_the_index_never_held() {
    let mut actions = notes_without_vector("flat: {metric: DOT}", Some("nv"));
    actions.extend(grant_bob());
    actions.push(
        AddDACActorRelationship {
            collection: "Note".into(),
            doc_id: Text::reference("nv"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "existedAlready": false }),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            expected_data: json!({ "Note": [
                {
                    "title": "b4",
                    "sim": m::similarity_score("DOT", json!([4.0, 0, 0]), json!([1, 0, 0])),
                },
                {
                    "title": "b5",
                    "sim": m::similarity_score("DOT", json!([3.0, 0, 0]), json!([1, 0, 0])),
                },
                {
                    "title": "b6",
                    "sim": m::similarity_score("DOT", json!([2.0, 0, 0]), json!([1, 0, 0])),
                },
                { "title": "nv", "sim": null },
            ] }),
            ..similarity(4, Some(BOB))
        }
        .into(),
    );
    protected_case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn an_hnsw_index_returns_the_same_page_as_the_exhaustive_scan() {
    let mut actions = notes_with("hnsw: {metric: DOT}");
    actions.extend(grant_bob());
    actions.extend([
        // Seven documents with well separated vectors: the graph search cannot
        // lose one, so the routed page is the exact page, for each reader.
        Request {
            expected_data: json!({ "Note": page(&["a0", "a1"], &[10.0, 9.0]) }),
            ..similarity(2, Some(ALICE))
        }
        .into(),
        Request {
            expected_data: json!({ "Note": page(&["b4", "b5"], &[4.0, 3.0]) }),
            ..similarity(2, Some(BOB))
        }
        .into(),
        Request {
            expected_data: json!({ "Note": [] }),
            ..similarity(2, None)
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn an_anonymous_explain_reveals_nothing_about_hidden_documents() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        // Anonymous reads nothing. Its explain must read every document (the
        // scan falls back) yet name no vector index and show no index entries,
        // so it learns neither which documents exist nor how many are near.
        Request {
            request: format!(
                "query @explain(type: execute) {{ Note(limit: 2, order: {{_alias: {{sim: DESC}}}}) {{
                    title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                }} }}"
            )
            .into(),
            // Anonymous reads nothing, so the scan's counts are redacted to
            // nothing: the explain cannot say how many documents exist, which
            // are near, or that a vector index was consulted at all.
            expected_data: json!(m::explain_target(
                "scanNode",
                false,
                0,
                json!({
                    "iterations": 1,
                    "docFetches": 0,
                    "fieldFetches": 0,
                    "indexFetches": 0,
                }),
            )),
            common: Common::default(),
            ..Default::default()
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

/// The app read validator half of the requirement: a node whose validator
/// refuses every read of `Note` still routes the query, returns an empty page,
/// carries no `VECTOR_INDEX_UNUSED` warning, and redacts its explain to zero
/// reads.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn an_app_read_validator_refuses_every_row_without_a_warning() {
    let node = "refused";
    let mut actions: Vec<Actions> = vec![
        NewNode {
            refuse_reads: Some("Note".to_owned()),
            common: on(node),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Note {
                title: String
                vec: [Float32!] @index(vector: {dimensions: 3, flat: {metric: DOT}})
            }"#
            .into(),
            common: on(node),
            ..Default::default()
        }
        .into(),
    ];
    for (title, x) in [("near", 10.0), ("far", 1.0)] {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "title": title, "vec": [x, 0, 0] })),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    let mut query = similarity(1, None);
    query.expected_data = json!({ "Note": [] });
    query.common = on(node);
    actions.push(query.into());
    actions.push(
        Request {
            request: format!(
                "query @explain(type: execute) {{ Note(limit: 1, order: {{_alias: {{sim: DESC}}}}) {{
                    title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                }} }}"
            )
            .into(),
            expected_data: json!(m::explain_target(
                "scanNode",
                false,
                0,
                json!({
                    "iterations": 1,
                    "docFetches": 0,
                    "fieldFetches": 0,
                    "indexFetches": 0,
                }),
            )),
            common: on(node),
            ..Default::default()
        }
        .into(),
    );
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.client_types = Some(&[integration_test::ClientType::InProcess]);
    case.execute();
}

/// A protected root that is joined to an indexed child through a one-to-many
/// join is drained for parent IDs before the permission filter above the join
/// runs. The drain must not make the routed parent scan widen waiting for
/// accepted rows; the query still returns the reader's nearest root page.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_protected_root_join_drains_without_waiting_on_a_hidden_page() {
    let mut actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(ALICE),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Author @policy(id: ""#),
                Text::reference("policy"),
                Text::from(
                    r#"", resource: "users") {
                        name: String
                        vec: [Float32!] @index(vector: {dimensions: 3, flat: {metric: DOT}})
                        notes: [Note]
                    }
                    type Note {
                        title: String
                        author: Author @index
                    }"#,
                ),
            ]),
            ..Default::default()
        }
        .into(),
    ];
    for (name, x) in [("a0", 10.0), ("a1", 9.0), ("a2", 8.0)] {
        actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": name, "vec": [x, 0, 0] })),
                common: Common {
                    identity_seed: Some(ALICE),
                    capture: captures([(name, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "n0", "_authorID": m::r("a0") })),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: format!(
                "query {{ Author(limit: 2, order: {{_alias: {{sim: DESC}}}}) {{
                    name notes {{ title }}
                    sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                }} }}"
            )
            .into(),
            expected_extensions: routed(),
            expected_data: json!({ "Author": [
                {
                    "name": "a0",
                    "notes": [{ "title": "n0" }],
                    "sim": m::similarity_score("DOT", json!([10.0, 0, 0]), json!([1, 0, 0])),
                },
                {
                    "name": "a1",
                    "notes": [],
                    "sim": m::similarity_score("DOT", json!([9.0, 0, 0]), json!([1, 0, 0])),
                },
            ] }),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
    );
    // Alice grants Bob only her third author, whose note joins in. Bob's page
    // is the one author he may read, found after the join's drain read the
    // hidden two: the drain does not widen waiting on his read check, and the
    // read check above the join still hides the others.
    actions.push(
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "n2", "_authorID": m::r("a2") })),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDACActorRelationship {
            collection: "Author".into(),
            doc_id: Text::reference("a2"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "existedAlready": false }),
            common: as_identity(ALICE),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: format!(
                "query {{ Author(limit: 2, order: {{_alias: {{sim: DESC}}}}) {{
                    name notes {{ title }}
                    sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                }} }}"
            )
            .into(),
            expected_extensions: routed(),
            expected_data: json!({ "Author": [
                {
                    "name": "a2",
                    "notes": [{ "title": "n2" }],
                    "sim": m::similarity_score("DOT", json!([8.0, 0, 0]), json!([1, 0, 0])),
                },
            ] }),
            common: as_identity(BOB),
            ..Default::default()
        }
        .into(),
    );
    protected_case(actions).execute();
}

/// A `_join` selection reads the protected root through a general join, which
/// sits between the select and the scan in the execute explain. Every counter
/// on that path counts the rows the read check saw, hidden ones included, so
/// all of them are redacted to the rows the reader may read: Bob's explain is
/// the one-row page he sees, not the four hidden candidates ahead of it.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_joined_explain_counts_only_the_rows_the_reader_may_read() {
    let mut actions = notes();
    actions.extend(grant_bob());
    actions.extend([
        AddCollection {
            sdl: Text::from("type Target { key: String }"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Target".into(),
            doc_map: Some(json!({ "key": "b4" })),
            ..Default::default()
        }
        .into(),
    ]);
    let query = format!(
        "Note(limit: 1, order: {{_alias: {{sim: DESC}}}}) {{
            title
            sim: SIMILARITY(vec: {{vector: {VECTOR}}})
            j: _join(collection: \"Target\", on: {{title: \"key\"}}) {{ key }}
        }}"
    );
    actions.extend([
        Request {
            request: format!("query {{ {query} }}").into(),
            expected_extensions: routed(),
            expected_data: json!({ "Note": [{
                "title": "b4",
                "sim": m::similarity_score("DOT", json!([4.0, 0, 0]), json!([1, 0, 0])),
                "j": [{ "key": "b4" }],
            }] }),
            common: as_identity(BOB),
            ..Default::default()
        }
        .into(),
        // Four hidden candidates come before b4, and the select reads them
        // all. Its counters, the join's and the scan's report only b4.
        Request {
            request: format!("query @explain(type: execute) {{ {query} }}").into(),
            expected_data: m::explain_target(
                "selectNode",
                true, // Compare the whole subtree, the join and its scan included.
                0,
                json!({
                    "iterations": 2,
                    "filterMatches": 1,
                    "generalJoin": {
                        "scanNode": {
                            "iterations": 2,
                            "docFetches": 1,
                            "fieldFetches": 2,
                            "indexFetches": 1,
                            "vectorIndex": "Note_vec_ASC",
                        },
                    },
                }),
            ),
            common: as_identity(BOB),
            ..Default::default()
        }
        .into(),
    ]);
    protected_case(actions).execute();
}

/// What a reader's execute explain reports for a routed similarity query whose
/// index holds only `hidden` documents the reader may not read, while `public`
/// vectorless documents are readable. The index cannot fill the page, so the
/// scan falls back to reading the collection.
fn fallen_back_explain(hidden: usize, public: usize) -> TestCase {
    let mut actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(ALICE),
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
                    r#"", resource: "users") {
                        title: String
                        vec: [Float32!] @index(vector: {dimensions: 3, flat: {metric: DOT}})
                    }"#,
                ),
            ]),
            ..Default::default()
        }
        .into(),
    ];
    for n in 0..hidden {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(
                    json!({ "title": format!("hidden{n}"), "vec": [10.0 - n as f64, 0, 0] }),
                ),
                common: as_identity(ALICE),
                ..Default::default()
            }
            .into(),
        );
    }
    // Created with no identity, so every reader may read them.
    for n in 0..public {
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "title": format!("public{n}") })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: format!(
                "query @explain(type: execute) {{ Note(limit: {}, order: {{_alias: {{sim: DESC}}}}) {{
                    title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                }} }}",
                public + 1
            )
            .into(),
            // The scan read the collection, so no index entry is reported: the
            // count must not depend on how many hidden documents the index held.
            expected_data: m::explain_target(
                "scanNode",
                false,
                0,
                json!({
                    "iterations": public + 1,
                    "docFetches": public,
                    "fieldFetches": public,
                    "indexFetches": 0,
                }),
            ),
            common: as_identity(BOB),
            ..Default::default()
        }
        .into(),
    );
    protected_case(actions)
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_fallen_back_explain_does_not_count_the_hidden_index_entries() {
    // The same query against an index holding one hidden document and then two:
    // the readable rows are the same, so the explains must be identical.
    fallen_back_explain(1, 30).execute();
    fallen_back_explain(2, 30).execute();
}

/// What a reader's execute explain reports for a single-document similarity
/// query (`docID` narrows the scan to a point read) on a protected collection
/// whose Flat index also holds `hidden` deleted documents of another owner.
fn point_read_explain(hidden: usize) -> TestCase {
    let mut actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(ALICE),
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
                    r#"", resource: "users") {
                        title: String
                        vec: [Float32!] @index(vector: {dimensions: 3, flat: {metric: DOT}})
                    }"#,
                ),
            ]),
            ..Default::default()
        }
        .into(),
        // Created with no identity, so every reader may read it.
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "pub" })),
            common: Common {
                capture: captures([("pub", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for n in 0..hidden {
        let name = format!("hidden{n}");
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "title": name, "vec": [10.0 - n as f64, 0, 0] })),
                common: Common {
                    identity_seed: Some(ALICE),
                    capture: captures([(name.as_str(), "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            DeleteDoc {
                collection: "Note".into(),
                doc_id: Text::reference(&name),
                common: as_identity(ALICE),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query @explain(type: execute) { Note(docID: ""#),
                Text::reference("pub"),
                Text::from(format!(
                    r#"", limit: 1, order: {{_alias: {{sim: DESC}}}}) {{
                        title sim: SIMILARITY(vec: {{vector: {VECTOR}}})
                    }} }}"#
                )),
            ]),
            // The scan read one document and no index entry is reported: the
            // count must not depend on the documents the index held.
            expected_data: m::explain_target(
                "scanNode",
                false,
                0,
                json!({
                    "iterations": 2,
                    "docFetches": 1,
                    "fieldFetches": 1,
                    "indexFetches": 0,
                }),
            ),
            common: as_identity(BOB),
            ..Default::default()
        }
        .into(),
    );
    protected_case(actions)
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.protected_vector")]
fn a_point_read_explain_does_not_count_a_hidden_index_entry() {
    point_read_explain(0).execute();
    point_read_explain(1).execute();
}
