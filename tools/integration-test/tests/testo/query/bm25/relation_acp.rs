//! A `BM25` search over a relation path scores a root only from the related
//! documents the reader may read (#4337). The leaf's scores are lifted onto the
//! root, so a score that came from a document the reader cannot read would tell
//! them that the document matches the query.
//!
//! `File` has no policy and `Function` is under the user policy. Alice owns
//! `handle a` and `handle b`, and `zeta c` is public; all three belong to
//! `auth.rs`. `main.rs` has no functions. Bob reads only `zeta c`.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddNACActorRelationship, Close, NewNode, Request,
    Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const ALICE: u64 = 1;
const BOB: u64 = 2;

fn who(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn policy() -> Actions {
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
    .into()
}

/// `sdl` with each `{policy}` replaced by the policy the test registered.
fn collections(sdl: &str) -> Actions {
    let mut parts = sdl.split("{policy}");
    let mut text = vec![Text::from(parts.next().unwrap_or_default())];
    for part in parts {
        text.push(Text::reference("policy"));
        text.push(Text::from(part));
    }
    AddCollection {
        sdl: Text::concat(text),
        ..Default::default()
    }
    .into()
}

/// A document of `collection`, created by `common`'s identity, or public with
/// none. `capture` names its ID for later documents to link to.
fn doc(
    collection: &str,
    fields: Value,
    common: Common,
    capture: Option<&str>,
    txn: Option<usize>,
) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        txn,
        common: Common {
            capture: capture.map_or_else(Default::default, |name| captures([(name, "/docID")])),
            ..common
        },
        ..Default::default()
    }
    .into()
}

fn ask(seed: Option<u64>, txn: Option<usize>, request: &str, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        txn,
        common: seed.map(who).unwrap_or_default(),
        ..Default::default()
    }
    .into()
}

fn begin(seed: u64) -> Actions {
    TxnBegin {
        common: who(seed),
        ..Default::default()
    }
    .into()
}

fn commit(txn: usize, seed: u64) -> Actions {
    TxnCommit {
        txn,
        common: who(seed),
        ..Default::default()
    }
    .into()
}

fn discard(txn: usize, seed: u64) -> Actions {
    TxnDiscard {
        txn,
        common: who(seed),
        ..Default::default()
    }
    .into()
}

const FILES_AND_FUNCTIONS: &str = r#"
    type File { name: String @fulltext functions: [Function] }
    type Function @policy(id: "{policy}", resource: "users") {
        name: String @fulltext
        file: File @primary
    }"#;

fn files_with_secret_functions() -> Vec<Actions> {
    let function = |name: &str, common: Common| {
        doc(
            "Function",
            json!({ "name": name, "_fileID": m::r("file") }),
            common,
            None,
            None,
        )
    };
    vec![
        policy(),
        collections(FILES_AND_FUNCTIONS),
        doc(
            "File",
            json!({ "name": "auth.rs" }),
            Common::default(),
            Some("file"),
            None,
        ),
        doc(
            "File",
            json!({ "name": "main.rs" }),
            Common::default(),
            None,
            None,
        ),
        function("handle a", who(ALICE)),
        function("handle b", who(ALICE)),
        function("zeta c", Common::default()),
    ]
}

fn files(term: &str) -> String {
    format!(
        r#"query {{ File(order: {{name: ASC}}) {{ name score: BM25(query: "{term}", fields: ["name", "functions.name"]) }} }}"#
    )
}

fn explain_main(seed: u64, txn: Option<usize>, term: &str, scored: u64) -> Actions {
    ask(
        Some(seed),
        txn,
        &format!(
            r#"query @explain(type: execute) {{ File(filter: {{name: {{_eq: "main.rs"}}}}) {{ name score: BM25(query: "{term}", fields: ["name", "functions.name"]) }} }}"#
        ),
        m::explain_target(
            "bm25Node",
            false,
            0,
            json!({ "docsScored": scored, "iterations": 2, "query": term }),
        ),
    )
}

/// The score lifted onto `auth.rs` comes from `handle a` and `handle b`, which
/// Bob cannot read, so for him it is zero, as `main.rs`'s is. `zeta c` is
/// public: a term only it holds still scores `auth.rs` for Bob, and by the same
/// amount as for Alice, because the corpus statistics stay collection-wide.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_relation_path_scores_only_from_documents_the_reader_can_read() {
    let mut actions = files_with_secret_functions();
    actions.extend([
        ask(
            Some(BOB),
            None,
            &files("handle"),
            json!({ "File": [{ "name": "auth.rs", "score": 0.0 }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        ask(
            Some(ALICE),
            None,
            &files("handle"),
            json!({ "File": [{ "name": "auth.rs", "score": m::positive() }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        ask(
            Some(BOB),
            None,
            &files("zeta"),
            json!({ "File": [{ "name": "auth.rs", "score": m::same("zeta") }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        ask(
            Some(ALICE),
            None,
            &files("zeta"),
            json!({ "File": [{ "name": "auth.rs", "score": m::same("zeta") }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        // A root with a readable match (`zeta c`) and unreadable ones
        // (`handle a`, `handle b`) scores for Bob by the readable one alone.
        ask(
            Some(BOB),
            None,
            &files("handle zeta"),
            json!({ "File": [{ "name": "auth.rs", "score": m::same("zeta") }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        // The score filter and the order see the same zero.
        ask(
            Some(BOB),
            None,
            r#"query { File(filter: {_alias: {score: {_gt: 0}}}) { name score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#,
            json!({ "File": [] }),
        ),
    ]);
    run(actions);
}

/// `docsScored` is the work the search did for the reader: the roots it scored
/// from documents they may read. Bob's `handle` search scored none; Alice's
/// scored `auth.rs`; a term only the public `zeta c` holds scores `auth.rs` for
/// both.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn docs_scored_counts_only_roots_scored_from_documents_the_reader_can_read() {
    let mut actions = files_with_secret_functions();
    actions.extend([
        explain_main(BOB, None, "handle", 0),
        explain_main(ALICE, None, "handle", 1),
        explain_main(BOB, None, "zeta", 1),
        explain_main(ALICE, None, "zeta", 1),
    ]);
    run(actions);
}

/// The same inside an explicit transaction, for Bob (twice, in transactions of
/// his own) and for Alice reading a function she wrote earlier in hers.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_transaction_scores_only_from_documents_the_reader_can_read() {
    let mut actions = files_with_secret_functions();
    actions.extend([
        begin(BOB),
        ask(
            Some(BOB),
            Some(0),
            &files("handle"),
            json!({ "File": [{ "name": "auth.rs", "score": 0.0 }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        explain_main(BOB, Some(0), "handle", 0),
        ask(
            Some(BOB),
            Some(0),
            &files("zeta"),
            json!({ "File": [{ "name": "auth.rs", "score": m::positive() }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        commit(0, BOB),
        begin(ALICE),
        ask(
            Some(ALICE),
            Some(1),
            &files("handle"),
            json!({ "File": [{ "name": "auth.rs", "score": m::positive() }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        // Alice's own function, not yet committed: she reads it, so it scores
        // for her inside the transaction.
        doc(
            "Function",
            json!({ "name": "novelty d", "_fileID": m::r("file") }),
            who(ALICE),
            None,
            Some(1),
        ),
        ask(
            Some(ALICE),
            Some(1),
            r#"query { File(filter: {name: {_eq: "auth.rs"}}) { name functions(order: {name: ASC}) { name } score: BM25(query: "novelty d", fields: ["name", "functions.name"]) } }"#,
            json!({ "File": [{
                "name": "auth.rs",
                "functions": [{ "name": "handle a" }, { "name": "handle b" }, { "name": "novelty d" }, { "name": "zeta c" }],
                "score": m::positive(),
            }] }),
        ),
        discard(1, ALICE),
        // Bob, in a transaction of his own, is told nothing of Alice's rows.
        begin(BOB),
        ask(
            Some(BOB),
            Some(2),
            &files("handle"),
            json!({ "File": [{ "name": "auth.rs", "score": 0.0 }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        discard(2, BOB),
    ]);
    run(actions);
}

/// Alice's function written in the transaction does not reach Bob's reads of
/// the same relation, and an owner's own uncommitted function scores for her.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_function_written_in_a_transaction_scores_only_for_its_owner() {
    let mut actions = files_with_secret_functions();
    actions.extend([
        begin(ALICE),
        doc(
            "Function",
            json!({ "name": "novel x", "_fileID": m::r("file") }),
            who(ALICE),
            None,
            Some(0),
        ),
        ask(
            Some(ALICE),
            Some(0),
            &files("novel"),
            json!({ "File": [{ "name": "auth.rs", "score": m::positive() }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        commit(0, ALICE),
        ask(
            Some(BOB),
            None,
            &files("novel"),
            json!({ "File": [{ "name": "auth.rs", "score": 0.0 }, { "name": "main.rs", "score": 0.0 }] }),
        ),
        ask(
            Some(ALICE),
            None,
            &files("novel"),
            json!({ "File": [{ "name": "auth.rs", "score": m::positive() }, { "name": "main.rs", "score": 0.0 }] }),
        ),
    ]);
    run(actions);
}

const FILES_AND_FUNCTIONS_BOTH_PROTECTED: &str = r#"
    type File @policy(id: "{policy}", resource: "users") {
        name: String @fulltext
        functions: [Function]
    }
    type Function @policy(id: "{policy}", resource: "users") {
        name: String @fulltext
        file: File @primary
    }"#;

/// With the policy on the root's own collection too, Bob's own file is a root
/// he may read, linked to a function he may not; the public file has a public
/// function. Alice's file is hers, and Bob cannot read it. Bob's file scores
/// zero and is counted as unscored; Alice's `handle` functions score her own
/// file.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_policy_on_the_root_collection_does_not_widen_the_leaf() {
    let function = |name: &str, file: &str, common: Common| {
        doc(
            "Function",
            json!({ "name": name, "_fileID": m::r(file) }),
            common,
            None,
            None,
        )
    };
    let file = |name: &str, key: &str, common: Common| {
        doc("File", json!({ "name": name }), common, Some(key), None)
    };
    let query = r#"query { File(order: {name: ASC}) { name score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#;
    let explain = r#"query @explain(type: execute) { File { name score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#;
    let actions = vec![
        policy(),
        collections(FILES_AND_FUNCTIONS_BOTH_PROTECTED),
        file("alice.rs", "alice", who(ALICE)),
        file("bob.rs", "bob", who(BOB)),
        file("pub.rs", "pub", Common::default()),
        function("handle a", "alice", who(ALICE)),
        function("handle b", "bob", who(ALICE)),
        function("handle c", "pub", Common::default()),
        ask(
            Some(BOB),
            None,
            query,
            json!({ "File": [{ "name": "bob.rs", "score": 0.0 }, { "name": "pub.rs", "score": m::positive() }] }),
        ),
        ask(
            Some(ALICE),
            None,
            query,
            json!({ "File": [{ "name": "alice.rs", "score": m::positive() }, { "name": "pub.rs", "score": m::positive() }] }),
        ),
        ask(
            Some(BOB),
            None,
            explain,
            m::explain_target(
                "bm25Node",
                false,
                0,
                json!({ "docsScored": 1, "iterations": 3, "query": "handle" }),
            ),
        ),
        ask(
            Some(ALICE),
            None,
            explain,
            m::explain_target(
                "bm25Node",
                false,
                0,
                json!({ "docsScored": 2, "iterations": 3, "query": "handle" }),
            ),
        ),
    ];
    run(actions);
}

const FUNCTIONS_POINT_AT_PROTECTED_FILES: &str = r#"
    type File @policy(id: "{policy}", resource: "users") {
        name: String @fulltext
        functions: [Function]
    }
    type Function {
        name: String @fulltext
        file: File @primary
    }"#;

/// A path that ends at the document the root points at (the root holds the
/// foreign key): Alice's `secret notes` file is hidden from Bob, so the
/// function that points at it scores nothing for him.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_path_to_the_document_a_root_points_at_scores_only_from_readable_ones() {
    let function = |name: &str, file: &str| {
        doc(
            "Function",
            json!({ "name": name, "_fileID": m::r(file) }),
            Common::default(),
            None,
            None,
        )
    };
    let query = r#"query { Function(order: {name: ASC}) { name score: BM25(query: "notes", fields: ["name", "file.name"]) } }"#;
    let actions = vec![
        policy(),
        collections(FUNCTIONS_POINT_AT_PROTECTED_FILES),
        doc(
            "File",
            json!({ "name": "secret notes" }),
            who(ALICE),
            Some("secret"),
            None,
        ),
        doc(
            "File",
            json!({ "name": "open notes" }),
            Common::default(),
            Some("open"),
            None,
        ),
        function("f1", "secret"),
        function("f2", "open"),
        ask(
            Some(BOB),
            None,
            query,
            json!({ "Function": [{ "name": "f1", "score": 0.0 }, { "name": "f2", "score": m::positive() }] }),
        ),
        ask(
            Some(ALICE),
            None,
            query,
            json!({ "Function": [{ "name": "f1", "score": m::positive() }, { "name": "f2", "score": m::positive() }] }),
        ),
        ask(
            Some(BOB),
            None,
            r#"query @explain(type: execute) { Function { name score: BM25(query: "notes", fields: ["name", "file.name"]) } }"#,
            m::explain_target(
                "bm25Node",
                false,
                0,
                json!({ "docsScored": 1, "iterations": 3, "query": "notes" }),
            ),
        ),
    ];
    run(actions);
}

const PEOPLE_AND_PASSPORTS: &str = r#"
    type Person {
        name: String @fulltext
        passport: Passport
    }
    type Passport @policy(id: "{policy}", resource: "users") {
        number: String @fulltext
        holder: Person @primary
    }"#;

/// A one-to-one relation, from the side that holds no foreign key: Alice's
/// passport is hidden from Bob, so the person it belongs to scores nothing for
/// him.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_one_to_one_path_scores_only_from_documents_the_reader_can_read() {
    let query = r#"query { Person(order: {name: ASC}) { name score: BM25(query: "issued", fields: ["name", "passport.number"]) } }"#;
    let passport = |number: &str, person: &str, common: Common| {
        doc(
            "Passport",
            json!({ "number": number, "_holderID": m::r(person) }),
            common,
            None,
            None,
        )
    };
    let actions = vec![
        policy(),
        collections(PEOPLE_AND_PASSPORTS),
        doc(
            "Person",
            json!({ "name": "ann" }),
            Common::default(),
            Some("ann"),
            None,
        ),
        doc(
            "Person",
            json!({ "name": "ben" }),
            Common::default(),
            Some("ben"),
            None,
        ),
        passport("issued x1", "ann", who(ALICE)),
        passport("issued x2", "ben", Common::default()),
        ask(
            Some(BOB),
            None,
            query,
            json!({ "Person": [{ "name": "ann", "score": 0.0 }, { "name": "ben", "score": m::positive() }] }),
        ),
        ask(
            Some(ALICE),
            None,
            query,
            json!({ "Person": [{ "name": "ann", "score": m::positive() }, { "name": "ben", "score": m::positive() }] }),
        ),
    ];
    run(actions);
}

const REPOS_FILES_FUNCTIONS: &str = r#"
    type Repo { name: String @fulltext files: [File] }
    type File @policy(id: "{policy}", resource: "users") {
        name: String @fulltext
        repo: Repo @primary
        functions: [Function]
    }
    type Function {
        name: String @fulltext
        file: File @primary
    }"#;

/// A two-hop path (`files.functions.name`) goes through a `File` Bob cannot
/// read: the public function under it is not a reason for its repo to score.
/// A public file with a public function is.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_path_through_a_document_the_reader_cannot_read_does_not_score() {
    let query = r#"query { Repo(order: {name: ASC}) { name score: BM25(query: "handler", fields: ["name", "files.functions.name"]) } }"#;
    let actions = vec![
        policy(),
        collections(REPOS_FILES_FUNCTIONS),
        doc(
            "Repo",
            json!({ "name": "closed" }),
            Common::default(),
            Some("closed"),
            None,
        ),
        doc(
            "Repo",
            json!({ "name": "open" }),
            Common::default(),
            Some("open"),
            None,
        ),
        doc(
            "File",
            json!({ "name": "hidden.rs", "_repoID": m::r("closed") }),
            who(ALICE),
            Some("hidden"),
            None,
        ),
        doc(
            "File",
            json!({ "name": "shown.rs", "_repoID": m::r("open") }),
            Common::default(),
            Some("shown"),
            None,
        ),
        doc(
            "Function",
            json!({ "name": "handler h", "_fileID": m::r("hidden") }),
            Common::default(),
            None,
            None,
        ),
        doc(
            "Function",
            json!({ "name": "handler s", "_fileID": m::r("shown") }),
            Common::default(),
            None,
            None,
        ),
        ask(
            Some(BOB),
            None,
            query,
            json!({ "Repo": [{ "name": "closed", "score": 0.0 }, { "name": "open", "score": m::positive() }] }),
        ),
        ask(
            Some(ALICE),
            None,
            query,
            json!({ "Repo": [{ "name": "closed", "score": m::positive() }, { "name": "open", "score": m::positive() }] }),
        ),
    ];
    run(actions);
}

/// A search on a nested selection that follows a relation scores the selected
/// document from the same readable documents: Bob reads `zeta c` only, and the
/// file it points at scores zero for him on a term that only Alice's functions
/// hold.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_nested_selection_scores_its_path_only_from_documents_the_reader_can_read() {
    let query = |name: &str| {
        format!(
            r#"query {{ Function(filter: {{name: {{_eq: "{name}"}}}}) {{ name file {{ name score: BM25(query: "handle", fields: ["name", "functions.name"]) }} }} }}"#
        )
    };
    let mut actions = files_with_secret_functions();
    actions.extend([
        ask(
            Some(BOB),
            None,
            &query("zeta c"),
            json!({ "Function": [{ "name": "zeta c", "file": { "name": "auth.rs", "score": 0.0 } }] }),
        ),
        ask(
            Some(ALICE),
            None,
            &query("handle a"),
            json!({ "Function": [{ "name": "handle a", "file": { "name": "auth.rs", "score": m::positive() } }] }),
        ),
    ]);
    run(actions);
}

fn function(name: &str, file: &str, common: Common, capture: Option<&str>) -> Actions {
    doc(
        "Function",
        json!({ "name": name, "_fileID": m::r(file) }),
        common,
        capture,
        None,
    )
}

/// With node access control on, an identity holding `admin` bypasses document
/// access and its path scores from every related document; one holding only
/// `get-collection` and `read-document` reads the documents its policy lets it
/// and scores zero.
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_nac_admin_bypass_scores_and_a_read_only_identity_does_not() {
    const READER: u64 = 3;
    let grant = |relation: &str| -> Actions {
        AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(READER),
            expected_data: json!({ "existedAlready": false }),
            common: who(ALICE),
            ..Default::default()
        }
        .into()
    };
    let retry_as = |seed: Option<u64>| Common {
        identity_seed: seed,
        retry: true,
        ..Default::default()
    };
    let mut actions: Vec<Actions> = vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: who(ALICE),
            ..Default::default()
        }
        .into(),
        policy(),
        AddCollection {
            sdl: Text::concat([
                Text::from(
                    r#"type File { name: String @fulltext functions: [Function] }
                    type Function @policy(id: ""#,
                ),
                Text::reference("policy"),
                Text::from(
                    r#"", resource: "users") { name: String @fulltext file: File @primary }"#,
                ),
            ]),
            common: who(ALICE),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "existedAlready": false }),
            common: who(ALICE),
            ..Default::default()
        }
        .into(),
        grant("get-collection"),
        grant("read-document"),
    ];
    actions.extend([
        doc("File", json!({ "name": "auth.rs" }), retry_as(Some(ALICE)), Some("file"), None),
        function("handle a", "file", retry_as(Some(ALICE)), None),
        function("handle b", "file", retry_as(Some(ALICE)), None),
        ask(
            Some(BOB),
            None,
            r#"query { File { name functions(order: {name: ASC}) { name } score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#,
            json!({ "File": [{
                "name": "auth.rs",
                "functions": [{ "name": "handle a" }, { "name": "handle b" }],
                "score": m::positive(),
            }] }),
        ),
        ask(
            Some(READER),
            None,
            r#"query { File { name functions { name } score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#,
            json!({ "File": [{ "name": "auth.rs", "functions": [], "score": 0.0 }] }),
        ),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

/// A path whose middle hop is a `@chunk` collection (a user type points at a
/// chunk), continuing to the chunk's hidden source. (A path cannot end at a
/// chunk: a full-text index on a chunk collection is refused.)
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_path_through_a_chunk_collection_scores_only_from_a_readable_source() {
    let actions = vec![
        policy(),
        collections(
            r#"type Article @policy(id: "{policy}", resource: "users") {
                title: String @fulltext
                body: String @chunk(maxChars: 64)
            }"#,
        ),
        collections("type Note { name: String chunk: Article__body_chunk }"),
        doc(
            "Article",
            json!({ "title": "nuclear", "body": "Launch plans are here." }),
            who(ALICE),
            Some("article"),
            None,
        ),
        Request {
            request: "query { Article__body_chunk { _docID } }".into(),
            common: Common {
                identity_seed: Some(ALICE),
                capture: captures([("chunk", "/data/Article__body_chunk/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        doc(
            "Note",
            json!({ "name": "n", "_chunkID": m::r("chunk") }),
            Common::default(),
            None,
            None,
        ),
        ask(
            Some(BOB),
            None,
            r#"query { Note { name score: BM25(query: "nuclear", fields: ["chunk.source.title"]) } }"#,
            json!({ "Note": [{ "name": "n", "score": 0.0 }] }),
        ),
        ask(
            Some(ALICE),
            None,
            r#"query { Note { name score: BM25(query: "nuclear", fields: ["chunk.source.title"]) } }"#,
            json!({ "Note": [{ "name": "n", "score": m::positive() }] }),
        ),
    ];
    run(actions);
}

/// The node's app read validator refuses every `Function`: a relation path
/// into `Function` scores nothing, as `File { functions }` shows nothing.
/// Testo installs the validator with `NewNode { refuse_reads }` (in-process
/// only; the other clients skip as unsupported).
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn an_app_read_validator_hides_the_leaf_from_a_relation_path() {
    let actions: Vec<Actions> = vec![
        NewNode {
            refuse_reads: Some("Function".into()),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type File { name: String @fulltext functions: [Function] } type Function { name: String @fulltext file: File @primary }".into(),
            ..Default::default()
        }
        .into(),
        doc("File", json!({ "name": "auth.rs" }), Common::default(), Some("file"), None),
        function("handle a", "file", Common::default(), None),
        ask(
            None,
            None,
            r#"query { File { name functions { name } score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#,
            json!({ "File": [{ "name": "auth.rs", "functions": [], "score": 0.0 }] }),
        ),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// On a remote-DAC (Vera) node, Alice's function written in a transaction is a
/// registration the node still owes Vera; the transaction's registration
/// projection is what names Alice its reader before Vera knows the object.
/// She sees it in `functions`, so it scores her file. This is the projection
/// the gate passes (`ReadGate::new(.., projection, ..)`), which no PR test
/// exercises. (Another identity cannot use her transaction: "transaction not
/// found".)
#[test]
#[mantra_macros::req_test("defra.bm25.relation_acp")]
fn a_remote_dac_owner_scores_her_owed_function_in_her_transaction() {
    let on = |seed: Option<u64>| Common {
        node: Some("db0".into()),
        identity_seed: seed,
        ..Default::default()
    };
    let query = r#"query { File { name functions { name } score: BM25(query: "handle", fields: ["name", "functions.name"]) } }"#;
    let ask_in = |seed: u64, expected: Value| -> Actions {
        Request {
            request: query.into(),
            expected_data: expected,
            txn: Some(0),
            common: on(Some(seed)),
            ..Default::default()
        }
        .into()
    };
    let actions: Vec<Actions> = vec![
        NewNode {
            is_document_acp_test: true,
            common: Common {
                node: Some("service".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(0),
            with_identity: true,
            common: on(None),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..on(Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(
                    r#"type File { name: String @fulltext functions: [Function] }
                    type Function @policy(id: ""#,
                ),
                Text::reference("policy"),
                Text::from(
                    r#"", resource: "users") { name: String @fulltext file: File @primary }"#,
                ),
            ]),
            common: on(Some(ALICE)),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "File".into(),
            doc_map: Some(json!({ "name": "auth.rs" })),
            common: Common {
                capture: captures([("file", "/docID")]),
                retry: true,
                ..on(None)
            },
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: on(Some(ALICE)),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Function".into(),
            doc_map: Some(json!({ "name": "handle a", "_fileID": m::r("file") })),
            txn: Some(0),
            common: on(Some(ALICE)),
            ..Default::default()
        }
        .into(),
        ask_in(
            ALICE,
            json!({ "File": [{ "name": "auth.rs", "functions": [{ "name": "handle a" }], "score": m::positive() }] }),
        ),
        TxnDiscard {
            txn: 0,
            common: on(Some(ALICE)),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
