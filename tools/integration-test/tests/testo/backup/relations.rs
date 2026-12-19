//! A restored collection version keeps its relations
//! (`defra.backup.car.import.relations`): a definition block carries only the
//! fields that hold a document value, so a relation's secondary side and its
//! collection set are in no block at all. Each test builds one schema on a
//! source node, exports it, and imports it into an empty node; the restored
//! node must describe and answer what the source does.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DamageBackup, ExportBackup, GetCollections, ImportBackup,
    NewNode, PatchCollection, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// Two collections, each owning a primary relation to the other, so the cycle
/// runs through both and they form one collection set.
const CIRCULAR: &str = r#"
    type Dog {
        name: String
        host: User @relation(name: "hosts")
        walker: User @primary @relation(name: "walkies")
    }

    type User {
        name: String
        hosts: Dog @primary @relation(name: "hosts")
        walks: Dog @relation(name: "walkies")
    }
"#;

/// One-to-many: `Dog.owner` is primary and stores the ID, `User.dogs` is its
/// secondary side, which no definition block carries.
const ONE_TO_MANY: &str = r#"
    type User {
        name: String
        dogs: [Dog]
    }

    type Dog {
        name: String
        owner: User @primary
    }
"#;

/// A one-to-one: both sides are single objects, and only the primary one is in
/// a block.
const ONE_TO_ONE: &str = r#"
    type User {
        name: String
        profile: Profile @relation(name: "owns")
    }

    type Profile {
        bio: String
        owner: User @primary @relation(name: "owns")
    }
"#;

/// A self-reference inside one collection, with no second type, so its
/// relative ID is empty and it belongs to no set: `friend` holds the ID and
/// `friends` is the secondary side no block carries.
const SELF: &str = r#"
    type Person {
        name: String
        friend: Person
        friends: [Person]
    }
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn collection(node: &str, sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn doc(node: &str, collection: &str, doc: Value, capture: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn update(node: &str, collection: &str, doc_id: &str, doc_map: Value) -> Actions {
    UpdateDoc {
        collection: collection.into(),
        doc_id: Text::reference(doc_id),
        doc_map,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn export(node: &str, file: &str) -> Actions {
    ExportBackup {
        file: file.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn import(node: &str, file: &str) -> Actions {
    ImportBackup {
        file: file.into(),
        expected_data: json!({}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Runs `request` on `node` and captures its `data` under `name`.
fn answer(node: &str, request: impl Into<Text>, name: &str) -> Actions {
    Request {
        request: request.into(),
        common: Common {
            capture: captures([(name, "/data")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// Runs `request` on `node`, which must answer `expected`.
fn asks(node: &str, request: impl Into<Text>, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `request` on `source` and on `target`, which must answer what `source` did.
fn same(source: &str, target: &str, name: &str, request: impl Into<Text>) -> [Actions; 2] {
    let request = request.into();
    [
        answer(source, request.clone(), name),
        asks(target, request, json!({ "$ref": name })),
    ]
}

/// The source's collection descriptions, then the target's, one collection at
/// a time so a mismatch names the collection that differs: every field with its
/// `FieldID`, `RelationName`, `IsPrimary`, `Kind`, `Typ` and `Size`, and the
/// `CollectionSet`.
fn same_collections(source: &str, target: &str, name: &str, collections: &[&str]) -> Vec<Actions> {
    let mut actions = Vec::with_capacity(collections.len() * 2);
    for collection in collections {
        let capture = format!("{name}_{collection}");
        actions.push(
            GetCollections {
                collection_name: Some((*collection).into()),
                common: Common {
                    capture: captures([(capture.as_str(), "/collections")]),
                    ..on(source)
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            GetCollections {
                collection_name: Some((*collection).into()),
                expected_data: json!({ "collections": m::r(&capture) }),
                common: on(target),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

/// The documents a schema's source node holds, created on the node it names.
type SourceData = fn(&str) -> Vec<Actions>;

/// `sdl` on the source with a document per collection, exported and imported
/// into an empty node `db1`, which the caller then reads.
fn restored(sdl: &str, data: SourceData) -> Vec<Actions> {
    let mut actions = vec![node("db0"), collection("db0", sdl)];
    actions.extend(data("db0"));
    actions.extend([export("db0", ""), node("db1"), import("db1", "")]);
    actions
}

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A circular pair: Ada hosts Rex and walks him, Bob hosts Fido and walks him.
fn circular_data(db0: &str) -> Vec<Actions> {
    vec![
        doc(db0, "Dog", json!({ "name": "Rex" }), "rex"),
        doc(db0, "User", json!({ "name": "Ada" }), "ada"),
        doc(db0, "Dog", json!({ "name": "Fido" }), "fido"),
        doc(db0, "User", json!({ "name": "Bob" }), "bob"),
        update(db0, "User", "ada", json!({ "_hostsID": m::r("rex") })),
        update(db0, "User", "bob", json!({ "_hostsID": m::r("fido") })),
        update(db0, "Dog", "rex", json!({ "_walkerID": m::r("ada") })),
        update(db0, "Dog", "fido", json!({ "_walkerID": m::r("bob") })),
    ]
}

fn one_to_many_data(db0: &str) -> Vec<Actions> {
    vec![
        doc(db0, "User", json!({ "name": "Ada" }), "ada"),
        doc(db0, "User", json!({ "name": "Bob" }), "bob"),
        doc(
            db0,
            "Dog",
            json!({ "name": "Rex", "_ownerID": m::r("ada") }),
            "rex",
        ),
        doc(
            db0,
            "Dog",
            json!({ "name": "Fido", "_ownerID": m::r("bob") }),
            "fido",
        ),
    ]
}

fn one_to_one_data(db0: &str) -> Vec<Actions> {
    vec![
        doc(db0, "User", json!({ "name": "Ada" }), "ada"),
        doc(db0, "Profile", json!({ "bio": "poet" }), "poet"),
        update(db0, "Profile", "poet", json!({ "_ownerID": m::r("ada") })),
    ]
}

fn self_data(db0: &str) -> Vec<Actions> {
    vec![
        doc(db0, "Person", json!({ "name": "Ada" }), "ada"),
        doc(db0, "Person", json!({ "name": "Grace" }), "grace"),
        update(db0, "Person", "ada", json!({ "_friendID": m::r("grace") })),
    ]
}

const DOGS: &str = r#"query { Dog(order: {name: ASC}) { name host { name } walker { name } } }"#;

const USERS: &str = r#"query { User(order: {name: ASC}) { name hosts { name } walks { name } } }"#;

// ------------------------------------------------------------------ describe

/// An empty-node import describes the circular pair as the source does: the
/// set, its relative IDs, and both sides of each relation. The set is what
/// says which member a self-reference's relative ID names, and the relation
/// names are in no definition block.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
#[mantra_macros::req_test("defra.backup.car.import.relations.set")]
fn a_circular_pair_is_described_the_same_after_an_empty_node_import() {
    let mut actions = restored(CIRCULAR, circular_data);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    run(actions);
}

/// The same for a one-to-many: no set, and the secondary side is the field
/// no definition block carries.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_one_to_many_is_described_the_same_after_an_empty_node_import() {
    let mut actions = restored(ONE_TO_MANY, one_to_many_data);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_one_to_one_is_described_the_same_after_an_empty_node_import() {
    let mut actions = restored(ONE_TO_ONE, one_to_one_data);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Profile", "User"],
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_self_reference_is_described_the_same_after_an_empty_node_import() {
    let mut actions = restored(SELF, self_data);
    actions.extend(same_collections("db0", "db1", "described", &["Person"]));
    run(actions);
}

// ------------------------------------------------------------------- queries

/// Both directions of a circular pair's two relations read the same on the
/// restored node: each side finds its target through the set and the relation
/// name it was restored with.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.set")]
fn a_circular_pairs_relations_read_in_both_directions() {
    let mut actions = restored(CIRCULAR, circular_data);
    actions.extend(same("db0", "db1", "dogs", DOGS));
    actions.extend(same("db0", "db1", "users", USERS));
    run(actions);
}

/// A one-to-many's secondary side is a field the restored version holds only
/// because the record carried it: without it the query is refused for naming
/// a field the type has not.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_one_to_many_reads_from_its_secondary_side() {
    let mut actions = restored(ONE_TO_MANY, one_to_many_data);
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User(order: {name: ASC}) { name dogs { name } } }"#,
    ));
    actions.extend(same(
        "db0",
        "db1",
        "dogs",
        r#"query { Dog(order: {name: ASC}) { name owner { name } } }"#,
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_one_to_one_reads_from_both_sides() {
    let mut actions = restored(ONE_TO_ONE, one_to_one_data);
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User { name profile { bio } } }"#,
    ));
    actions.extend(same(
        "db0",
        "db1",
        "profiles",
        r#"query { Profile { bio owner { name } } }"#,
    ));
    run(actions);
}

/// A self-reference whose relative ID is empty reads the same: its target is
/// the collection itself, so no set is involved.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_self_reference_traverses() {
    let mut actions = restored(SELF, self_data);
    actions.extend(same(
        "db0",
        "db1",
        "people",
        r#"query { Person(order: {name: ASC}) { name friend { name } friends { name } } }"#,
    ));
    run(actions);
}

/// A secondary relation's ID field exists on the restored node and reads as
/// the source's does. The field is one no definition block carries: the ID
/// field beside a secondary relation has an empty `FieldID` too, so a record
/// that carried no shape for it would restore a collection whose query names a
/// field the type has not.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_secondary_relations_id_field_reads_the_same() {
    let mut actions = restored(CIRCULAR, circular_data);
    actions.extend(same(
        "db0",
        "db1",
        "dogs",
        r#"query { Dog(order: {name: ASC}) { name _hostID } }"#,
    ));
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User(order: {name: ASC}) { name _walksID } }"#,
    ));
    run(actions);
}

// ------------------------------------------------------------- introspection

/// Introspection names the types each relation reaches, which it resolves
/// through the relation's target: a relation with no name and no set is a
/// field the schema cannot describe.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn introspection_names_each_relation_type() {
    let mut actions = restored(CIRCULAR, circular_data);
    for name in ["Dog", "User"] {
        actions.extend(same(
            "db0",
            "db1",
            &format!("type_{name}"),
            Text::from(format!(
                r#"query {{ __type(name: "{name}") {{ name fields {{ name type {{ name kind }} }} }} }}"#
            )),
        ));
    }
    run(actions);
}

// -------------------------------------------------------------------- patch

/// A patch after the import adds a field to the definition the import
/// restored, and the query the patched collection answers names its relation:
/// a patch on a version whose relations were lost fails on the field it keeps.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn a_patch_after_an_import_adds_a_field_and_the_relation_still_reads() {
    let mut actions = restored(ONE_TO_MANY, one_to_many_data);
    for target in ["db0", "db1"] {
        actions.push(
            PatchCollection {
                patch: r#"[{"op":"add","path":"/Dog/Fields/-","value":{"Name":"note","Kind":"String"}}]"#
                    .into(),
                common: on(target),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend(same(
        "db0",
        "db1",
        "patched",
        r#"query { Dog(order: {name: ASC}) { name owner { name } } }"#,
    ));
    run(actions);
}

/// A patched one-to-many: the source patches `User`, the collection whose
/// secondary side `dogs` no block carries, then exports. Numbering the patched
/// version's fields gives `dogs` a FieldID, though no field block carries it,
/// so a record that read "no block" off an empty ID would say the side is
/// carried and the import would refuse the file for a field the blocks never
/// had.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_patched_one_to_many_is_described_the_same_after_an_empty_node_import() {
    let mut actions = vec![node("db0"), collection("db0", ONE_TO_MANY)];
    actions.extend(one_to_many_data("db0"));
    actions.push(
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"note","Kind":"String"}}]"#
                    .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    // Both versions, oldest first, and the patch's own.
    actions.extend([export("db0", ""), node("db1"), import("db1", "")]);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    actions.extend(same(
        "db0",
        "db1",
        "dogs",
        r#"query { Dog(order: {name: ASC}) { name owner { name } } }"#,
    ));
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User(order: {name: ASC}) { name note dogs { name } } }"#,
    ));
    run(actions);
}

/// A patched single-type self-reference: `friend` names no relative and is its
/// own primary side, so no block states its kind, but a patch numbers it and
/// writes it a field block holding none. A record that read "carried" off the
/// numbered ID would leave the restored field a scalar with no kind, and the
/// query through it would answer nothing.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_patched_self_reference_is_described_the_same_after_an_empty_node_import() {
    let mut actions = vec![node("db0"), collection("db0", SELF)];
    actions.extend(self_data("db0"));
    actions.push(
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Person/Fields/-","value":{"Name":"note","Kind":"String"}}]"#
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.extend([export("db0", ""), node("db1"), import("db1", "")]);
    actions.extend(same_collections("db0", "db1", "described", &["Person"]));
    actions.extend(same(
        "db0",
        "db1",
        "people",
        r#"query { Person(order: {name: ASC}) { name note friend { name } friends { name } } }"#,
    ));
    run(actions);
}

// --------------------------------------------------------- second export

/// The restored node's own export carries the metadata it was restored with,
/// so a second import is the same collection again.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn a_second_export_and_import_keeps_the_relations() {
    let mut actions = restored(CIRCULAR, circular_data);
    actions.extend([
        export("db1", "again.car"),
        node("db2"),
        import("db2", "again.car"),
    ]);
    for target in ["db1", "db2"] {
        actions.extend(same_collections("db0", target, target, &["Dog", "User"]));
        actions.extend(same("db0", target, &format!("dogs_{target}"), DOGS));
        actions.extend(same("db0", target, &format!("users_{target}"), USERS));
    }
    run(actions);
}

// --------------------------------------------------- a node that declared it

/// A node that declared the schema serves the version it declared, even where
/// the file's record says more than the node holds: the secondary side `dogs`
/// is in no definition block, so the version ID does not commit to it and
/// `db1`'s `User` is the same version as the source's while its own definition
/// has no `dogs`. The file must not add one, which is what the guard buys. An
/// empty node shows the record does carry it, since `db2` gets `dogs`.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn an_import_into_a_node_that_declared_the_sdl_leaves_it_as_it_served() {
    // `dogs` is a relation's secondary side: no field block carries it, so
    // this and the source's schema are the same version block for block.
    const WITHOUT_THE_SECONDARY_SIDE: &str = r#"
        type User {
            name: String
        }

        type Dog {
            name: String
            owner: User @primary
        }
    "#;
    let mut actions = vec![
        node("db0"),
        collection("db0", ONE_TO_MANY),
        node("db1"),
        collection("db1", WITHOUT_THE_SECONDARY_SIDE),
    ];
    actions.extend(one_to_many_data("db0"));
    // What `db1` holds before the import, to compare after it. Read from the
    // store rather than the active listing: the version an import writes is in
    // the store, and the active listing answers from the cache the node built
    // when it declared the schema, which would hide either answer.
    actions.push(
        GetCollections {
            collection_name: Some("User".into()),
            get_inactive: Some(true),
            common: Common {
                capture: captures([("served_user", "/collections")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    );
    actions.extend([
        export("db0", ""),
        import("db1", ""),
        node("db2"),
        import("db2", ""),
    ]);
    // `db1` serves the `User` it declared, byte for byte as it did: the file
    // did not add the `dogs` its own definition leaves out.
    actions.push(
        GetCollections {
            collection_name: Some("User".into()),
            get_inactive: Some(true),
            expected_data: json!({ "collections": m::r("served_user") }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    // The record does carry the side: an empty node restores it.
    actions.extend(same_collections("db0", "db2", "restored", &["Dog", "User"]));
    actions.extend(same(
        "db0",
        "db2",
        "dogs_on_the_empty_node",
        r#"query { User(order: {name: ASC}) { name dogs { name } } }"#,
    ));
    run(actions);
}

// ------------------------------------------------------------ onto a schema

/// A circular set whose member also holds a self-reference: `Dog.parent` names
/// no relative, so the parser writes no block for it and the first version
/// holds it with an empty FieldID. A patch numbers it and writes it a block,
/// which a merge onto a node already holding the first version cannot place,
/// since that version's `parent` is the field with no ID: the record must carry
/// the field's shape and its ID, or the node describes `parent` under no ID
/// while the source describes it under one.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_patched_circular_members_self_reference_keeps_its_id() {
    const CIRCULAR_WITH_A_SELF_REFERENCE: &str = r#"
        type Dog {
            name: String
            host: User @relation(name: "hosts")
            walker: User @primary @relation(name: "walkies")
            parent: Dog
        }

        type User {
            name: String
            hosts: Dog @primary @relation(name: "hosts")
            walks: Dog @relation(name: "walkies")
        }
    "#;
    let mut actions = vec![
        node("db0"),
        collection("db0", CIRCULAR_WITH_A_SELF_REFERENCE),
    ];
    actions.extend([doc("db0", "Dog", json!({ "name": "Rex" }), "rex")]);
    actions.push(
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/Dog/Fields/-","value":{"Name":"note","Kind":"String"}}]"#
                    .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    // `db1` declared the schema as it was before the patch, so it holds the
    // first version, and the import brings the patch's onto it.
    actions.extend([
        node("db1"),
        collection("db1", CIRCULAR_WITH_A_SELF_REFERENCE),
        export("db0", ""),
        import("db1", ""),
    ]);
    // `parent` is a primary self-reference inside a circular set: a patch
    // numbers it and writes it a block, which a merge onto the node's first
    // version cannot place, since that version holds `parent` with no ID. The
    // restored version must still describe it under the block's ID, as the
    // source does: an empty one is a field no block states, and this one has a
    // block.
    actions.push(
        GetCollections {
            collection_name: Some("Dog".into()),
            get_inactive: Some(true),
            expected_data: m::object(json!({
                "collections": m::first_where("Name", "Dog", m::object(json!({
                    "Fields": m::first_where("Name", "parent", m::object(json!({
                        "FieldID": m::cid(),
                    })))
                })))
            })),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

/// A primary array relation with no reverse field: a definition block names
/// its target collection and nothing says it holds many, so a restored
/// collection that loses the array bit describes `owners` as a single object.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations.fields")]
fn a_primary_array_relation_round_trips_as_a_list() {
    let mut actions = vec![node("db0"), collection("db0", ONE_TO_MANY)];
    actions.push(
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Dog/Fields/-","value":{"Name":"owners","Kind":"[User]","RelationName":"owners","IsPrimary":true}}]"#
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.extend([export("db0", ""), node("db1"), import("db1", "")]);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    actions.extend(same(
        "db0",
        "db1",
        "dog_fields",
        r#"query { __type(name: "Dog") { name fields { name type { name kind ofType { name kind } } } } }"#,
    ));
    run(actions);
}

/// A base archive that predates relation metadata activates its version
/// without it, and the incremental above it carries the metadata for that
/// same version. The node's import owns the served version, so the head's
/// metadata is reconciled onto it rather than skipped.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn a_chain_restores_relation_metadata_the_head_supplies_for_a_served_version() {
    let mut actions = vec![node("db0"), collection("db0", ONE_TO_MANY)];
    actions.extend(one_to_many_data("db0"));
    actions.extend([
        ExportBackup {
            file: "full.car".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        DamageBackup {
            file: "full.car".into(),
            into: "base.car".into(),
            version_relations_dropped: true,
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "head.car".into(),
            parents: vec!["base.car".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            files: vec!["base.car".into(), "head.car".into()],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User(order: {name: ASC}) { name dogs { name } } }"#,
    ));
    run(actions);
}

/// A stream cut before its trailer can leave the activated version serving
/// relation metadata from an incomplete attempt. The intact archive with the
/// same definition CID and corrected relation metadata then reconciles that
/// version instead of treating the failed attempt as the node's own schema.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.relations")]
fn a_corrected_retry_reconciles_relation_metadata_activated_by_a_failed_stream() {
    let mut actions = vec![node("db0"), collection("db0", ONE_TO_MANY)];
    actions.extend(one_to_many_data("db0"));
    actions.extend([
        export("db0", "full.car"),
        DamageBackup {
            file: "full.car".into(),
            into: "broken.car".into(),
            version_relations_dropped: true,
            cut_before_trailer: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            file: "broken.car".into(),
            expected_error: Some("backup is truncated: no trailer".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", "full.car"),
    ]);
    actions.extend(same_collections(
        "db0",
        "db1",
        "described",
        &["Dog", "User"],
    ));
    actions.extend(same(
        "db0",
        "db1",
        "users",
        r#"query { User(order: {name: ASC}) { name dogs { name } } }"#,
    ));
    run(actions);
}
