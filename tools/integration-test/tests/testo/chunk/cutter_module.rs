//! A cutter module a node registers decides where its field is cut; a field naming a
//! cutter this node lacks is refused until the module is registered.

use integration_test::actions::{AddCollection, AddCutter, AddDoc, NewNode, Request};
use integration_test::ClientType;
use serde_json::json;

use super::support::{on, without_default_node};

/// The module's name, as a field's `@chunk(cutter:)` writes it.
const CUTTER: &str = "scenes";

/// One sentence of more than `MAX_CHARS` characters, so both cutters fall back to
/// the limit: the built-in keeps `river` whole, the module counts to the limit.
const TEXT: &str = "The mill wheel turned all night long without a rest and the river rose.\n\n";

/// The `maxChars` of both fields: the least a `@chunk` field may name.
const MAX_CHARS: usize = 64;

fn field(extra: &str) -> String {
    format!(
        r#"type Note {{
    plain: String @chunk(maxChars: {MAX_CHARS})
    body: String @chunk(maxChars: {MAX_CHARS}{extra})
}}"#
    )
}

/// A node of the test's own, so the modules another test registered on another
/// node answer none of this one's definitions.
fn own_node(name: &str) -> NewNode {
    NewNode {
        common: on(Some(name)),
        ..Default::default()
    }
}

fn add_collection(name: &str, sdl: &str) -> integration_test::actions::Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(Some(name)),
        ..Default::default()
    }
    .into()
}

fn add_note(name: &str, plain: &str, body: &str) -> integration_test::actions::Actions {
    AddDoc {
        collection: "Note".into(),
        doc_map: Some(json!({ "plain": plain, "body": body })),
        common: on(Some(name)),
        ..Default::default()
    }
    .into()
}

fn rows(chunks: &[&str]) -> Vec<serde_json::Value> {
    chunks.iter().map(|text| json!({ "text": text })).collect()
}

/// One text cut twice: the built-in at a word boundary, the module counting to the
/// limit, so the field naming the module holds no built-in chunk.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.module.hash")]
#[mantra_macros::req_test("defra.chunk.cutter.module")]
fn a_registered_module_cuts_the_field_that_names_it() {
    let builtin = [
        "The mill wheel turned all night long without a rest and the ",
        "river rose.\n\n",
    ];
    let module = [
        "The mill wheel turned all night long without a rest and the rive",
        "r rose.\n\n",
    ];
    let mut common = on(Some("cutter"));
    common.unordered = vec![
        "/data/Note__plain_chunk".into(),
        "/data/Note__body_chunk".into(),
    ];
    let mut case = without_default_node(vec![
        own_node("cutter").into(),
        AddCutter {
            name: CUTTER.into(),
            krate: Some("rust_wasm32_cutter".into()),
            common: on(Some("cutter")),
            ..Default::default()
        }
        .into(),
        add_collection("cutter", &field(r#", cutter: "scenes""#)),
        add_note("cutter", TEXT, TEXT),
        Request {
            request: "query { Note__plain_chunk { text } Note__body_chunk { text } }".into(),
            expected_data: json!({
                "Note__plain_chunk": rows(&builtin),
                "Note__body_chunk": rows(&module),
            }),
            common,
            ..Default::default()
        }
        .into(),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// Registering the module the refusal names leaves the same definition and document
/// writable, so a reader whose node lacks it has a way out.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.module")]
fn a_field_naming_a_cutter_this_node_lacks_is_refused_until_its_module_is_registered() {
    let sdl = field(r#", cutter: "scenes""#);
    let mut case = without_default_node(vec![
        own_node("bare").into(),
        AddCollection {
            sdl: sdl.clone().into(),
            common: on(Some("bare")),
            expected_error: Some(
                "@chunk cutter 'scenes' is not provided by this node, which provides 'text'. Upgrade the node to write or check these chunks. Field: Note.body"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        AddCutter {
            name: CUTTER.into(),
            krate: Some("rust_wasm32_cutter".into()),
            common: on(Some("bare")),
            ..Default::default()
        }
        .into(),
        add_collection("bare", &sdl),
        add_note("bare", TEXT, TEXT),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// Another module under a name and version the node holds cannot take its place:
/// two modules under one identity would cut one text two ways.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.module.hash")]
fn second_bytes_under_a_taken_name_and_version_are_refused() {
    let mut case = without_default_node(vec![
        own_node("taken").into(),
        AddCutter {
            name: CUTTER.into(),
            krate: Some("rust_wasm32_cutter".into()),
            common: on(Some("taken")),
            ..Default::default()
        }
        .into(),
        AddCutter {
            name: CUTTER.into(),
            bytes: Some("not these bytes".into()),
            common: on(Some("taken")),
            expected_error: Some(
                "@chunk cutter 'scenes' version 1 is already registered on this node with module "
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// A built-in cutter's name is taken in this build, so no module can be
/// registered under it and the default field keeps cutting with the built-in.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.module")]
fn a_module_cannot_take_a_built_in_name() {
    let mut case = without_default_node(vec![
        own_node("builtin").into(),
        AddCutter {
            name: "text".into(),
            krate: Some("rust_wasm32_cutter".into()),
            common: on(Some("builtin")),
            expected_error: Some("is a built-in @chunk cutter, which no module can replace".into()),
            ..Default::default()
        }
        .into(),
        add_collection("builtin", &field("")),
        add_note("builtin", TEXT, TEXT),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}
