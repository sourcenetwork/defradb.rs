use integration_test::actions::{Actions, AddCollection, GetCollections, PatchCollection, Request};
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

fn name_resolves_to(present: &str, absent: &str) -> [Actions; 2] {
    [
        Request {
            request: format!("query {{ Users {{ name {present} }} }}").into(),
            expected_data: json!({ "Users": [] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ Users {{ name {absent} }} }}").into(),
            expected_error: Some(format!(r#"Cannot query field "{absent}" on type "Users"."#)),
            ..Default::default()
        }
        .into(),
    ]
}

fn capture_versions() -> [Actions; 2] {
    [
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
    ]
}

fn selected_version_case(omit_inactive: bool) -> TestCase {
    let mut actions: Vec<Actions> = vec![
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
    actions.extend(name_resolves_to("email", "phone"));
    TestCase::from_actions(actions)
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.inactive_branch")]
fn patching_an_inactive_version_without_is_active_keeps_the_selected_version_active() {
    let mut case = selected_version_case(true);
    case.id = integration_test::scenario_id!();
    case.execute();
}

// Explicit inactivity was already respected before #4292; only the omitted
// case above guards that fix. This one covers the requirement's explicit case.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.inactive_branch")]
fn patching_an_inactive_version_with_explicit_inactivity_keeps_the_selected_version_active() {
    let mut case = selected_version_case(false);
    case.id = integration_test::scenario_id!();
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.inactive_branch")]
fn copying_is_active_onto_an_inactive_version_stores_the_validated_activity() {
    let [add, capture1] = capture_versions();
    let mut actions: Vec<Actions> = vec![
        add,
        capture1,
        patch_named("email", None).into(),
        GetCollections {
            filtered: true,
            common: Common {
                capture: captures([("version2", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat(vec![
                Text::from(r#"[{"op":"add","path":"/"#),
                Text::reference("version1"),
                Text::from(
                    r#"/Fields/-","value":{"Name":"phone","Kind":11}},{"op":"copy","from":"/"#,
                ),
                Text::reference("version2"),
                Text::from(r#"/IsActive","path":"/"#),
                Text::reference("version1"),
                Text::from(r#"/IsActive"},{"op":"replace","path":"/"#),
                Text::reference("version2"),
                Text::from(r#"/IsActive","value":false}]"#),
            ]),
            ..Default::default()
        }
        .into(),
        GetCollections {
            get_inactive: Some(true),
            filtered: true,
            expected_data: json!({
                "collections": m::unordered(json!([
                    m::object(json!({
                        "VersionID": m::r("version1"),
                        "IsActive": false,
                        "Name": "Users",
                    })),
                    m::object(json!({
                        "VersionID": m::unique("derivedVersion"),
                        "IsActive": true,
                        "Name": "Users",
                    })),
                    m::object(json!({
                        "VersionID": m::r("version2"),
                        "IsActive": false,
                        "Name": "Users",
                    })),
                ])),
            }),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(name_resolves_to("phone", "email"));
    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}
