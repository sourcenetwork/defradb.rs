use integration_test::actions::{Actions, AddCollection, GetCollections, PatchCollection};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn add_users() -> AddCollection {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        ..Default::default()
    }
}

fn patch_named(field: &str, active: Option<bool>) -> PatchCollection {
    let mut parts = vec![Text::from(format!(
        r#"[{{"op":"add","path":"/Users/Fields/-","value":{{"Name":"{field}","Kind":11}}}}"#
    ))];
    if let Some(active) = active {
        parts.push(Text::from(format!(
            r#",{{"op":"replace","path":"/Users/IsActive","value":{active}}}"#
        )));
    }
    parts.push(Text::from("]"));
    PatchCollection {
        patch: Text::concat(parts),
        ..Default::default()
    }
}

fn patch_original(field: &str, active: Option<bool>) -> PatchCollection {
    let mut parts = vec![
        Text::from(r#"[{"op":"add","path":"/"#),
        Text::reference("version1"),
        Text::from(r#"/Fields/-","value":"#),
        Text::from(json!({"Name": field, "Kind": 11}).to_string()),
        Text::from("}"),
    ];
    if let Some(active) = active {
        parts.push(Text::from(r#",{"op":"replace","path":"/"#));
        parts.push(Text::reference("version1"));
        parts.push(Text::from(r#"/IsActive","value":"#));
        parts.push(Text::from(active.to_string()));
        parts.push(Text::from("}"));
    }
    parts.push(Text::from("]"));
    PatchCollection {
        patch: Text::concat(parts),
        ..Default::default()
    }
}

fn selected_version_case(omit_inactive: bool) -> TestCase {
    let actions: Vec<Actions> = vec![
        add_users().into(),
        GetCollections {
            filtered: true,
            common: Common {
                capture: captures([("version1", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        if omit_inactive {
            patch_named("email", None).into()
        } else {
            patch_named("email", Some(true)).into()
        },
        GetCollections {
            filtered: true,
            common: Common {
                capture: captures([("version2", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        if omit_inactive {
            patch_original("phone", None).into()
        } else {
            patch_original("phone", Some(false)).into()
        },
        GetCollections {
            get_inactive: Some(true),
            filtered: true,
            expected_data: json!({
                "collections": m::unordered(json!([
                    m::object(json!({
                        "VersionID": m::r("version2"),
                        "IsActive": true,
                        "Name": "Users",
                    })),
                    m::object(json!({
                        "VersionID": m::r("version1"),
                        "IsActive": false,
                        "Name": "Users",
                    })),
                    m::object(json!({
                        "VersionID": m::unique("derivedVersion"),
                        "IsActive": false,
                        "Name": "Users",
                    })),
                ])),
            }),
            ..Default::default()
        }
        .into(),
    ];
    TestCase::from_actions(actions)
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.inactive_branch")]
fn patching_an_inactive_version_without_is_active_keeps_the_selected_version_active() {
    let mut case = selected_version_case(true);
    case.id = integration_test::scenario_id!();
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.inactive_branch")]
fn patching_an_inactive_version_with_explicit_inactivity_keeps_the_selected_version_active() {
    let mut case = selected_version_case(false);
    case.id = integration_test::scenario_id!();
    case.execute();
}
