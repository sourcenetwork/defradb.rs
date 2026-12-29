use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, PatchCollection, RefreshViews, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn readings() -> AddCollection {
    AddCollection {
        sdl: "type Reading { value:Int label:String }".into(),
        ..Default::default()
    }
}
fn row(value: serde_json::Value) -> AddDoc {
    AddDoc {
        collection: "Reading".into(),
        doc_map: Some(json!({"value":value,"label":"ok"})),
        ..Default::default()
    }
}
fn display(materialized: bool, kind: &str) -> AddView {
    AddView {
        query: "Reading {value}".into(),
        sdl: format!("type Display @materialized(if:{materialized}) {{value:{kind}}}").into(),
        ..Default::default()
    }
}
fn as_text(field: &str) -> Lens {
    Lens {
        lenses: Some(vec![LensModule {
            arguments: json!({"dst":field,"value":"seven"}),
            path: "bin/lenses/set-default.wasm".into(),
        }]),
    }
}
fn read(value: serde_json::Value) -> Request {
    Request {
        request: "{Display{value}}".into(),
        expected_data: json!({"Display":[{"value":value}]}),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.projected_scalar")]
fn a_live_view_refuses_a_number_for_a_string() {
    TestCase::from_actions(vec![
        readings().into(),
        row(json!(7)).into(),
        display(false, "String").into(),
        Request {
            request: "{Display{v:value}}".into(),
            expected_error: Some("view field 'value' expects String".into()),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.projected_scalar")]
fn a_cached_view_refuses_a_number_for_a_string() {
    TestCase::from_actions(vec![
        readings().into(),
        row(json!(7)).into(),
        AddView {
            expected_error: Some("view field 'value' expects String".into()),
            ..display(true, "String")
        }
        .into(),
        display(true, "Int").into(),
        read(json!(7)).into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.projected_scalar")]
fn the_transformed_value_and_nullable_result_are_checked_in_both_modes() {
    for cached in [false, true] {
        TestCase::from_actions(vec![
            readings().into(),
            row(json!(7)).into(),
            AddLens {
                lens: as_text("value"),
                common: Common {
                    capture: captures([("text", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Reading {_docID value label}".into(),
                transform_cid: Some(Text::reference("text")),
                ..display(cached, "String")
            }
            .into(),
            read(json!("seven")).into(),
        ])
        .execute();
        TestCase::from_actions(vec![
            readings().into(),
            row(json!(null)).into(),
            display(cached, "String").into(),
            read(json!(null)).into(),
        ])
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.view.projected_scalar")]
fn an_alias_cannot_choose_which_lens_value_is_checked() {
    for converted in ["value", "label"] {
        // Changing only the label leaves value numeric. Reading it under that
        // label cannot make it a valid string.
        let request = if converted == "value" {
            Request {
                request: "{Display{label:value}}".into(),
                expected_data: json!({"Display":[{"label":"seven"}]}),
                ..Default::default()
            }
        } else {
            Request {
                request: "{Display{label:value}}".into(),
                expected_error: Some("view field 'value' expects String".into()),
                ..Default::default()
            }
        };
        TestCase::from_actions(vec![
            readings().into(),
            row(json!(7)).into(),
            AddLens {
                lens: as_text(converted),
                common: Common {
                    capture: captures([("text", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Reading {_docID value label}".into(),
                transform_cid: Some(Text::reference("text")),
                ..display(false, "String")
            }
            .into(),
            request.into(),
        ])
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.view.projected_scalar")]
fn a_source_kind_change_cannot_replace_the_last_good_cache() {
    TestCase::from_actions(vec![
        readings().into(),
        row(json!(7)).into(),
        display(true, "Int").into(),
        read(json!(7)).into(),
        AddView {
            query: "Reading {value}".into(),
            sdl: "type Live @materialized(if:false) {value:Int}".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{Live{value}}".into(),
            expected_data: json!({"Live":[{"value":7}]}),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"replace","path":"/Reading/Fields/value/Kind","value":"String"}]"#
                .into(),
            lens: Some(as_text("value")),
            ..Default::default()
        }
        .into(),
        row(json!("eight")).into(),
        Request {
            request: "{Reading(order:{value:ASC}){value}}".into(),
            expected_data: json!({"Reading":[{"value":"eight"},{"value":"seven"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{Live{value}}".into(),
            expected_error: Some("view field 'value' expects Int".into()),
            ..Default::default()
        }
        .into(),
        RefreshViews {
            collection_name: Some("Display".into()),
            expected_error: Some("view field 'value' expects Int".into()),
            ..Default::default()
        }
        .into(),
        read(json!(7)).into(),
    ])
    .execute();
}
