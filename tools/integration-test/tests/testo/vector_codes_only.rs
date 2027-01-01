//! A trained DiskANN index keeps no vector of its own: each node is an id, a
//! tombstone and, in the graph, the code its edges were chosen by. A search
//! re-ranks its candidates by the full vector read from the document, so what
//! it returns is what an index holding the vectors returns, and the index's
//! bytes per vector are a fraction of one vector.
//!
//! Past `TRAIN_THRESHOLD`, so the index is trained and every later write takes
//! the codes-only layout. The query asks for ten, the exact answer over this
//! corpus, so a match is recall@10 of 1.0 against the exact scan.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, ConfigureMigration, GetCollections, ListIndexes, NewIndex, NewNode, NodeLayout,
    PatchCollection, Request, Restart, TxnBegin, TxnCommit, TxnDiscard, VectorNodeLayout,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go carries HNSW only, so its HTTP client cannot create a DiskANN index.
const LIGHT: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
/// A scenario that trains an index inside one write. Training builds the
/// graph in that write, as it does on main for any DiskANN index: about 0.1 s
/// in a release build and 6-10 s in the unoptimized one the testo shards run,
/// where a busy shard stretches it past an HTTP client's 30 s timeout (it
/// failed so on rust-http, in the two scenarios that kept it). The merge
/// budget is not involved: a merge runs in the background sweep, never in a
/// write. So these scenarios run in process, where every check is as strong
/// and nothing times out; the HTTP clients run the ones that train nothing.
const TRAINED: &[ClientType] = &[ClientType::InProcess];

/// Dimensions of the indexed vector: its copy in a node is 256 bytes, so a
/// node value far below that is a node with no copy.
const DIMENSIONS: usize = 64;
/// One document past DiskANN's 1024-vector training threshold.
const DOCUMENTS: usize = 1_025;

/// `[i, 1, 0, …]`: distinct directions whose cosine similarity to `[0, 1, 0, …]`
/// falls as `i` grows, so the exact answer is `n0`, `n1`, … in order.
fn embedding(i: usize) -> Vec<f64> {
    let mut vector = vec![0.0; DIMENSIONS];
    vector[0] = i as f64;
    vector[1] = 1.0;
    vector
}

fn add_all() -> String {
    add(DOCUMENTS)
}

fn add(documents: usize) -> String {
    let notes = (0..documents)
        .map(|i| {
            format!(
                "{{title: \"n{i}\", embedding: {}}}",
                serde_json::to_string(&embedding(i)).unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}")
}

/// The ten nearest, as `(title, index of the vector its document holds)`.
fn nearest(rows: [(usize, usize); 10]) -> Vec<serde_json::Value> {
    let query = embedding(0);
    rows.into_iter()
        .map(|(title, vector)| {
            json!({
                "title": format!("n{title}"),
                "sim": m::similarity_score("COSINE", json!(embedding(vector)), json!(query)),
            })
        })
        .collect()
}

fn query() -> String {
    format!(
        r#"
            query {{
                Note(limit: 10, order: {{_alias: {{sim: DESC}}}}) {{
                    title
                    sim: SIMILARITY(embedding: {{vector: {}}})
                }}
            }}
        "#,
        serde_json::to_string(&embedding(0)).unwrap()
    )
}

fn sdl() -> String {
    sdl_with("codesOnly: true")
}

/// The collection with its DiskANN index's last arguments `extra`.
fn sdl_with(extra: &str) -> String {
    format!(
        r#"type Note {{
            title: String
            embedding: [Float32!] @index(vector: {{dimensions: {DIMENSIONS}, diskann: {{metric: COSINE, R: 8, m: 2{}}}}})
        }}"#,
        if extra.is_empty() {
            String::new()
        } else {
            format!(", {extra}")
        }
    )
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_trained_diskann_index_answers_from_the_documents_alone() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: query().into(),
                expected_data: json!({ "Note": nearest([
                    (0, 0), (1, 1), (2, 2), (3, 3), (4, 4),
                    (5, 5), (6, 6), (7, 7), (8, 8), (9, 9),
                ]) }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_deleted_or_updated_document_is_ranked_by_what_its_document_says() {
    let update = format!(
        "mutation {{ update_Note(filter: {{title: {{_eq: \"n1\"}}}}, input: {{embedding: {}}}) {{ title }} }}",
        serde_json::to_string(&embedding(0)).unwrap()
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            // `n1` takes `n0`'s direction and `n0` is deleted: an index ranking
            // by its own copy would return `n0` first and put `n1` where it was.
            Request {
                request: update.into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { delete_Note(filter: {title: {_eq: "n0"}}) { title } }"#
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: query().into(),
                expected_data: json!({ "Note": nearest([
                    (1, 0), (2, 2), (3, 3), (4, 4), (5, 5),
                    (6, 6), (7, 7), (8, 8), (9, 9), (10, 10),
                ]) }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// The same corpus, read at the index's stored bytes rather than through a
/// query: what a client cannot see, so only the in-process client checks it.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_trained_diskann_index_holds_no_vector_in_its_nodes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// The index's stored node values, read for `layout`.
fn layout(layout: NodeLayout) -> VectorNodeLayout {
    VectorNodeLayout {
        collection: "Note".into(),
        index: "Note_embedding_ASC".into(),
        layout,
    }
}

/// The query vector of the lens scenarios: `[2, 1, 0, …]`.
fn lens_target() -> Vec<f64> {
    embedding(2)
}

/// A document written after the lens, `[0.5, 1, 0.1 * j, 0, …]`: its similarity
/// to the target falls as `j` grows, from 0.80 to well under what the lens
/// gives every older document.
fn newer(j: usize) -> Vec<f64> {
    let mut vector = vec![0.0; DIMENSIONS];
    vector[0] = 0.5;
    vector[1] = 1.0;
    vector[2] = 0.1 * j as f64;
    vector
}

/// A lens sets every existing document's vector to `[0, 1, 0, …]`, which is
/// 0.45 similar to the target: the ten documents written after it, 0.8 down to
/// 0.62, are the answer. The documents as stored are `[i, 1, 0, …]`, which
/// `n1` to `n10` match at 0.93 and above, so an index re-ranking by the stored
/// bytes returns those instead.
///
/// The collection's documents stay stored at the version they were written at:
/// the lens migrates them on read, and a rebuild indexes the migrated value
/// without writing it back. An index that kept no vector of its own would
/// re-rank those documents by the stored one, so a collection with a lens in
/// its history keeps its vectors in its nodes, whatever its latest version's
/// own link says and whenever the index trains.
type ActionInstance = testo::prelude::ActionInstance<integration_test::actions::Actions>;

struct LensScenario {
    /// Documents written before the lens: `DOCUMENTS` is trained by then,
    /// fewer is trained by the writes after it.
    before: usize,
    /// The lens joins version 1 and 2 of three, once both patches are in,
    /// rather than a patch carrying it: the active version's own link has no
    /// transform, and nothing it holds changes when the lens arrives.
    ancestor: bool,
    /// With `ancestor`: the lens is configured in an explicit transaction that
    /// goes on to write the documents after it, and commits last.
    in_txn: bool,
    /// A plain patch after the lensed one, whose own link has no transform.
    plain_patch: bool,
    /// A restart after the patches: the node then loads the patched version
    /// from storage, rather than take the one its own patch cached.
    restart: bool,
    /// Documents written after the lens.
    after: usize,
    /// Reads the stored nodes after the last write as well as the ranking; only
    /// the in-process client can.
    layout: bool,
    /// The `CodesOnly` index is created once the lens is in the history, on the
    /// documents written before it, rather than with the collection.
    index_after: bool,
    /// The clients that run it.
    clients: &'static [ClientType],
}

impl LensScenario {
    fn execute(self, id: &'static str) {
        let mut actions: Vec<ActionInstance> = Vec::new();
        if self.restart {
            actions.push(
                NewNode {
                    database_dir: Some("".into()),
                    ..Default::default()
                }
                .into(),
            );
        }
        actions.extend([
            AddCollection {
                sdl: if self.index_after {
                    "type Note { title: String embedding: [Float32!] }".into()
                } else {
                    sdl().into()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: add(self.before).into(),
                ..Default::default()
            }
            .into(),
        ]);
        let lens = Lens {
            lenses: Some(vec![LensModule {
                path: "bin/lenses/set-default.wasm".into(),
                arguments: json!({ "dst": "embedding", "value": embedding(0) }),
            }]),
        };
        let versions = |name: &str| -> ActionInstance {
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([(name, "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into()
        };
        let patch = |field: &str, lens: Option<Lens>| -> ActionInstance {
            PatchCollection {
                patch: format!(
                    r#"[{{"op":"add","path":"/Note/Fields/-","value":{{"Name":"{field}","Kind":"Int"}}}}]"#
                )
                .into(),
                lens,
                ..Default::default()
            }
            .into()
        };
        if self.ancestor {
            actions.push(versions("version1"));
            actions.push(patch("x", None));
            actions.push(versions("version2"));
            actions.push(patch("y", None));
            if self.in_txn {
                actions.push(TxnBegin::default().into());
            }
            actions.push(
                ConfigureMigration {
                    source_version_id: Text::reference("version1"),
                    destination_version_id: Text::reference("version2"),
                    lens,
                    txn: self.in_txn.then_some(0),
                    ..Default::default()
                }
                .into(),
            );
        } else {
            actions.push(patch("x", Some(lens)));
            if self.plain_patch {
                actions.push(patch("y", None));
            }
        }
        if self.restart {
            actions.push(Restart::default().into());
        }
        if self.index_after {
            actions.push(
                NewIndex {
                    collection: "Note".into(),
                    index: IndexSpec {
                        fields: vec![IndexField {
                            name: "embedding".into(),
                            descending: false,
                        }],
                        vector: Some(json!({
                            "Algorithm": "DISKANN",
                            "Metric": "COSINE",
                            "Dimensions": DIMENSIONS,
                            "DISKANN": { "R": 8, "M": 2, "CodesOnly": true },
                        })),
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .into(),
            );
        }
        let notes = (0..self.after)
            .map(|j| {
                format!(
                    "{{title: \"new{j}\", embedding: {}}}",
                    serde_json::to_string(&newer(j)).unwrap()
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        actions.push(
            Request {
                request: format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}").into(),
                txn: self.in_txn.then_some(0),
                ..Default::default()
            }
            .into(),
        );
        if self.in_txn {
            actions.push(
                TxnCommit {
                    txn: 0,
                    ..Default::default()
                }
                .into(),
            );
        }
        if self.layout {
            actions.push(layout(NodeLayout::WithVectors).into());
        }
        let expected = (0..10)
            .map(|j| {
                json!({
                    "title": format!("new{j}"),
                    "sim": m::similarity_score("COSINE", json!(newer(j)), json!(lens_target())),
                })
            })
            .collect::<Vec<_>>();
        actions.push(
            Request {
                request: format!(
                    r#"query {{
                        Note(limit: 10, order: {{_alias: {{sim: DESC}}}}) {{
                            title
                            sim: SIMILARITY(embedding: {{vector: {}}})
                        }}
                    }}"#,
                    serde_json::to_string(&lens_target()).unwrap()
                )
                .into(),
                expected_data: json!({ "Note": expected }),
                ..Default::default()
            }
            .into(),
        );

        TestCase {
            id,
            actions,
            client_types: Some(self.clients),
            ..Default::default()
        }
        .execute();
    }
}

/// Trained before the lens: the rebuild the lens owes indexes the migrated
/// documents, and keeps what it indexed.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_lens_ranks_by_the_migrated_vector() {
    LensScenario {
        before: DOCUMENTS,
        ancestor: false,
        in_txn: false,
        plain_patch: false,
        restart: false,
        after: 10,
        layout: false,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// Trained after the lens, by the writes that follow it: the training pass is
/// where a node would lose the migrated vector it holds.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_trained_after_a_lens_ranks_by_the_migrated_vector() {
    LensScenario {
        before: DOCUMENTS - 50,
        ancestor: false,
        in_txn: false,
        plain_patch: false,
        restart: false,
        after: 60,
        layout: false,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// As above with a plain patch after the lens and a restart: the patched
/// version's own link names no transform, and the node loads it from storage.
/// The history is what holds one.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_trained_after_a_lens_a_plain_patch_and_a_restart_ranks_by_the_migrated_vector() {
    LensScenario {
        before: DOCUMENTS - 50,
        ancestor: false,
        in_txn: false,
        plain_patch: true,
        restart: true,
        after: 60,
        layout: false,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// The nodes the writes after a lens leave, trained before it: every one holds
/// its vector, those the rebuild wrote and those a write added since.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_collection_with_a_lens_in_its_history_keeps_its_vectors_in_its_nodes() {
    LensScenario {
        before: DOCUMENTS,
        ancestor: false,
        in_txn: false,
        plain_patch: true,
        restart: false,
        after: 10,
        layout: true,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// A collection patched without a lens, restarted, trained and then read: the
/// index holds codes only, and what answers the search is the document.
///
/// `unrelated_index` creates another index afterwards, which republishes the
/// collection, and `in_txn` asks the question inside an explicit transaction,
/// which holds its own handle of the collection. Neither may change what the
/// index returns: a reader of a node with no vector reads the document whatever
/// else the collection handle in hand knows.
fn plain_patch_then(id: &'static str, unrelated_index: bool, in_txn: bool) {
    let mut actions: Vec<testo::prelude::ActionInstance<integration_test::actions::Actions>> = vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: sdl().into(),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Note/Fields/-","value":{"Name":"x","Kind":"Int"}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        Restart::default().into(),
        Request {
            request: add_all().into(),
            ..Default::default()
        }
        .into(),
    ];
    if unrelated_index {
        actions.push(
            NewIndex {
                collection: "Note".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "title".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(layout(NodeLayout::CodesOnly).into());
    if in_txn {
        actions.push(TxnBegin::default().into());
    }
    actions.push(
        Request {
            request: query().into(),
            expected_data: json!({ "Note": nearest([
                (0, 0), (1, 1), (2, 2), (3, 3), (4, 4),
                (5, 5), (6, 6), (7, 7), (8, 8), (9, 9),
            ]) }),
            txn: in_txn.then_some(0),
            ..Default::default()
        }
        .into(),
    );
    if in_txn {
        actions.push(
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id,
        actions,
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_search_after_another_index_is_created_reads_the_documents() {
    plain_patch_then(integration_test::scenario_id!(), true, false);
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_search_in_an_explicit_transaction_reads_the_documents() {
    plain_patch_then(integration_test::scenario_id!(), false, true);
}

/// The lens joins an earlier version than the one the node has cached, after
/// the writes that trained the index: the cached version's own definition does
/// not change, and its index may no longer leave its vectors out.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_trained_after_a_lens_on_an_earlier_version_ranks_by_the_migrated_vector() {
    LensScenario {
        before: DOCUMENTS - 50,
        ancestor: true,
        in_txn: false,
        plain_patch: false,
        restart: false,
        after: 60,
        layout: false,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// Five documents more, written after the index trained.
fn add_more() -> String {
    let notes = (0..5)
        .map(|j| {
            format!(
                "{{title: \"more{j}\", embedding: {}}}",
                serde_json::to_string(&newer(j)).unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}")
}

fn expected_top_ten() -> serde_json::Value {
    json!({ "Note": nearest([
        (0, 0), (1, 1), (2, 2), (3, 3), (4, 4),
        (5, 5), (6, 6), (7, 7), (8, 8), (9, 9),
    ]) })
}

/// An index created on a collection that already holds its documents is
/// filled by a backfill, which trains it: the nodes it leaves hold codes only.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_created_on_a_populated_collection_holds_no_vector_in_its_nodes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Note { title: String embedding: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Note".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "embedding".into(),
                        descending: false,
                    }],
                    vector: Some(json!({
                        "Algorithm": "DISKANN",
                        "Metric": "COSINE",
                        "Dimensions": DIMENSIONS,
                        "DISKANN": { "R": 8, "M": 2, "CodesOnly": true },
                    })),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
            Request {
                request: query().into(),
                expected_data: expected_top_ten(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// A patch without a lens rebuilds the index from the documents: the rebuilt
/// nodes hold codes only, as the ones it replaces did.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_rebuilt_after_a_plain_patch_holds_no_vector_in_its_nodes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
            PatchCollection {
                patch:
                    r#"[{"op":"add","path":"/Note/Fields/-","value":{"Name":"x","Kind":"Int"}}]"#
                        .into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
            Request {
                request: query().into(),
                expected_data: expected_top_ten(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// The lens is configured on an earlier version in an explicit transaction
/// that writes the documents which train the index before it commits. The
/// reindex the lens owes rewrites every node after the commit, so this scenario
/// does not tell a transaction whose handle knows the lens from one whose does
/// not; `a_write_attempt_over_a_stale_handle_reads_its_transactions_lens` (a
/// `db` unit test) does.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn an_index_trained_in_the_transaction_that_configures_a_lens_ranks_by_the_migrated_vector() {
    LensScenario {
        before: DOCUMENTS - 50,
        ancestor: true,
        in_txn: true,
        plain_patch: false,
        restart: false,
        after: 60,
        layout: false,
        index_after: false,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// Without `codesOnly` an index keeps the vector in each node, as every
/// DiskANN index did before the option: the same corpus, past the training
/// threshold, answers the same and holds a vector in every node.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_diskann_index_without_the_option_keeps_its_vectors_in_its_nodes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl_with("").into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::WithVectors).into(),
            Request {
                request: query().into(),
                expected_data: expected_top_ten(),
                ..Default::default()
            }
            .into(),
            // Writes after training keep them too.
            Request {
                request: add_more().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::WithVectors).into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// The option the index was created with is what the index description shows
/// back, whether the index came from the SDL or from the index API; an index
/// that never set it shows nothing, as one created before the option did.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn the_codes_only_option_is_shown_back_in_the_index_description() {
    // Each case exports under its own name: the corpus is written by ID, and
    // one test's four cases would otherwise leave the last of them.
    let base = integration_test::scenario_id!();
    let variant = |source: &str, option: Option<bool>| -> &'static str {
        let option = if option.is_some() {
            "with_option"
        } else {
            "without_option"
        };
        Box::leak(format!("{base}::{source}_{option}").into_boxed_str())
    };
    let described = |option: Option<bool>| {
        let mut diskann = json!({ "R": 8, "M": 2 });
        if let Some(codes_only) = option {
            diskann["CodesOnly"] = json!(codes_only);
        }
        diskann
    };
    let new_index = |option: Option<bool>| NewIndex {
        collection: "Note".into(),
        index: IndexSpec {
            fields: vec![IndexField {
                name: "embedding".into(),
                descending: false,
            }],
            vector: Some(json!({
                "Algorithm": "DISKANN",
                "Metric": "COSINE",
                "Dimensions": DIMENSIONS,
                "DISKANN": described(option),
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    let listing = |codes_only: Option<bool>| ListIndexes {
        collection: "Note".into(),
        expected_data: json!({ "indexes": [m::object(json!({
            "Description": m::object(json!({
                "Name": "Note_embedding_ASC",
                "KindDescription": m::object(json!({ "DISKANN": match codes_only {
                    Some(true) => m::object(json!({ "CodesOnly": true })),
                    _ => m::all(json!([
                        m::object(json!({ "ResidentCodes": false })),
                        m::not(m::object(json!({ "CodesOnly": false }))),
                        m::not(m::object(json!({ "CodesOnly": true }))),
                    ])),
                } })),
            })),
        }))] }),
        ..Default::default()
    };
    // From the index API: with the option, then with none.
    for option in [Some(true), None] {
        TestCase {
            id: variant("index_api", option),
            actions: vec![
                AddCollection {
                    sdl: "type Note { title: String embedding: [Float32!] }".into(),
                    ..Default::default()
                }
                .into(),
                new_index(option).into(),
                listing(option).into(),
            ],
            client_types: Some(LIGHT),
            ..Default::default()
        }
        .execute();
    }
    // From the SDL.
    for option in [Some(true), None] {
        TestCase {
            id: variant("sdl", option),
            actions: vec![
                AddCollection {
                    sdl: sdl_with(if option.is_some() {
                        "codesOnly: true"
                    } else {
                        ""
                    })
                    .into(),
                    ..Default::default()
                }
                .into(),
                listing(option).into(),
            ],
            client_types: Some(LIGHT),
            ..Default::default()
        }
        .execute();
    }
}

/// A `CodesOnly` index created after a lens joined the history, on documents
/// written before it, is not told about the lens by anything but the stored
/// versions: the collection had no such index, so nothing had read them, and
/// the restart leaves no cached collection that was told. The writes after it
/// train the index, and its nodes keep their vectors.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_codes_only_index_created_after_a_lens_keeps_its_vectors_in_its_nodes() {
    LensScenario {
        before: DOCUMENTS - 50,
        ancestor: true,
        in_txn: false,
        plain_patch: false,
        restart: true,
        after: 60,
        layout: true,
        index_after: true,
        clients: TRAINED,
    }
    .execute(integration_test::scenario_id!());
}

/// A default DiskANN index in the same collection as a `CodesOnly` one: the
/// collection reads its lens history for the second index, so only the index's
/// own option stops the first from leaving its vectors out.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_default_index_beside_a_codes_only_one_keeps_its_vectors_in_its_nodes() {
    let notes = (0..DOCUMENTS)
        .map(|i| {
            let vector = serde_json::to_string(&embedding(i)).unwrap();
            format!("{{title: \"n{i}\", embedding: {vector}, other: {vector}}}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: format!(
                    r#"type Note {{
                        title: String
                        embedding: [Float32!] @index(vector: {{dimensions: {DIMENSIONS}, diskann: {{metric: COSINE, R: 8, m: 2, codesOnly: true}}}})
                        other: [Float32!] @index(vector: {{dimensions: {DIMENSIONS}, diskann: {{metric: COSINE, R: 8, m: 2}}}})
                    }}"#
                )
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}").into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_more().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
            VectorNodeLayout {
                collection: "Note".into(),
                index: "Note_other_ASC".into(),
                layout: NodeLayout::WithVectors,
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// The option of an index is fixed when it is created: a patch cannot add,
/// remove or change it.
fn codes_only_patch_is_rejected(id: &'static str, sdl: String, patch: &str) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: sdl.into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch.into(),
                expected_error: Some("collection indexes cannot be mutated".into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(LIGHT),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn codes_only_cannot_be_added_to_an_index_by_a_patch() {
    codes_only_patch_is_rejected(
        integration_test::scenario_id!(),
        sdl_with(""),
        r#"[{"op":"add","path":"/Note/Indexes/0/KindDescription/DISKANN/CodesOnly","value":true}]"#,
    );
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn codes_only_cannot_be_removed_from_an_index_by_a_patch() {
    codes_only_patch_is_rejected(
        integration_test::scenario_id!(),
        sdl(),
        r#"[{"op":"remove","path":"/Note/Indexes/0/KindDescription/DISKANN/CodesOnly"}]"#,
    );
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn codes_only_cannot_be_turned_off_for_an_index_by_a_patch() {
    codes_only_patch_is_rejected(
        integration_test::scenario_id!(),
        sdl(),
        r#"[{"op":"replace","path":"/Note/Indexes/0/KindDescription/DISKANN/CodesOnly","value":false}]"#,
    );
}

/// A patch that changes only metadata is written in place, under the version's
/// own ID, and republishes the collection. The history the collection had been
/// read as lens-free must survive that: a document written afterwards still
/// takes the codes-only layout, and a search still answers from the documents.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_metadata_patch_keeps_a_trained_index_in_the_codes_only_layout() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: sdl().into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_all().into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"add","path":"/Note/RetentionMaxDepth","value":100}]"#.into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: add_far().into(),
                ..Default::default()
            }
            .into(),
            layout(NodeLayout::CodesOnly).into(),
            Request {
                request: query().into(),
                expected_data: expected_top_ten(),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TRAINED),
        ..Default::default()
    }
    .execute();
}

/// Five documents written after the patch, all farther from the query than the
/// ten it answers.
fn add_far() -> String {
    let notes = (0..5)
        .map(|j| {
            format!(
                "{{title: \"far{j}\", embedding: {}}}",
                serde_json::to_string(&embedding(DOCUMENTS + j)).unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}")
}
