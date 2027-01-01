//! A view's settings as a Go node spells them: `ViewStorage` and `@storage`
//! are Go's `IsMaterialized` and `@materialized`, with `OnDemand` where Go
//! says not materialized and `Dagless`, like `Materialized`, where it says
//! materialized. A value Go has no spelling for is not mapped, and
//! the scenario does not run on a Go node.

use serde_json::{Map, Value};

use super::sdl_directive::{directives, skip_ignored};

/// A view setting Go has no spelling for.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unmapped(String);

/// The directives that set a view's settings, and `@materialized`, which they
/// replace.
const VIEW_DIRECTIVES: &[&str] = &["storage", "headMerge", "sourceRetention", "materialized"];

/// The fields a collection version holds the settings in, and Go's.
const STORAGE: &str = "ViewStorage";
const HEAD_MERGE: &str = "ViewHeadMerge";
const SOURCE_RETENTION: &str = "ViewSourceRetention";
const GO_MATERIALIZED: &str = "IsMaterialized";

/// The first view-setting directive `sdl` declares, without its `@`.
pub fn view_setting_directive(sdl: &str) -> Option<&str> {
    directives(sdl)
        .map(|directive| directive.name)
        .find(|name| VIEW_DIRECTIVES.contains(name))
}

/// `sdl`, a view's SDL, as a Go node reads it: `@storage(mode: OnDemand)` is
/// `@materialized(if: false)`, `@storage(mode: Dagless)` and
/// `@storage(mode: Materialized)` are `@materialized(if: true)`, and a default `@headMerge` or `@sourceRetention`
/// is dropped.
pub fn sdl_for_go(sdl: &str) -> crate::Result<String> {
    Ok(map_sdl(sdl)?)
}

fn map_sdl(sdl: &str) -> Result<String, Unmapped> {
    let mut out = String::with_capacity(sdl.len());
    let mut copied = 0;
    for directive in directives(sdl).filter(|d| VIEW_DIRECTIVES.contains(&d.name)) {
        if directive.name == "materialized" {
            return Err(Unmapped(
                "@materialized, which defradb.rs refuses for @storage".to_owned(),
            ));
        }
        let (mode, end) = mode_argument(sdl, directive.name_end)
            .ok_or_else(|| Unmapped(format!("@{} without a single plain mode", directive.name)))?;
        let replacement = match (directive.name, mode) {
            ("storage", "OnDemand") => "@materialized(if: false)",
            ("storage", "Dagless" | "Materialized") => "@materialized(if: true)",
            ("headMerge", "Off") | ("sourceRetention", "NoHistory") => "",
            (name, mode) => {
                return Err(Unmapped(format!(
                    "@{name}(mode: {mode}) has no Go spelling"
                )))
            }
        };
        out.push_str(&sdl[copied..directive.at]);
        out.push_str(replacement);
        copied = end;
    }
    out.push_str(&sdl[copied..]);
    Ok(out)
}

/// The value of the directive arguments `(mode: <Name>)` starting at `from`,
/// and the byte just past them.
fn mode_argument(sdl: &str, from: usize) -> Option<(&str, usize)> {
    let bytes = sdl.as_bytes();
    let mut i = skip_ignored(bytes, from);
    if bytes.get(i) != Some(&b'(') {
        return None;
    }
    i = skip_ignored(bytes, i + 1);
    let (key, after_key) = name(sdl, i)?;
    i = skip_ignored(bytes, after_key);
    if key != "mode" || bytes.get(i) != Some(&b':') {
        return None;
    }
    let (value, after_value) = name(sdl, skip_ignored(bytes, i + 1))?;
    i = skip_ignored(bytes, after_value);
    (bytes.get(i) == Some(&b')')).then_some((value, i + 1))
}

/// The GraphQL name starting at `from`, and the byte just past it.
fn name(sdl: &str, from: usize) -> Option<(&str, usize)> {
    let end = sdl.as_bytes()[from..]
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(sdl.len(), |offset| from + offset);
    (end > from).then_some((&sdl[from..end], end))
}

/// `patch`, a collection patch, as a Go node reads it: `ViewStorage`
/// `OnDemand` is `IsMaterialized` false and the others true, and a default
/// `ViewHeadMerge` or `ViewSourceRetention` in a replaced object is dropped.
/// A patch that is not JSON goes as it is, for Go to refuse.
pub fn patch_for_go(patch: &str) -> crate::Result<String> {
    Ok(map_patch(patch)?)
}

fn map_patch(patch: &str) -> Result<String, Unmapped> {
    let Ok(mut ops) = serde_json::from_str::<Value>(patch) else {
        return Ok(patch.to_owned());
    };
    let Some(list) = ops.as_array_mut() else {
        return Ok(patch.to_owned());
    };
    let mut changed = false;
    for op in list.iter_mut().filter_map(Value::as_object_mut) {
        changed |= map_op(op)?;
    }
    Ok(match changed {
        true => ops.to_string(),
        false => patch.to_owned(),
    })
}

/// Maps one patch operation; whether it changed.
fn map_op(op: &mut Map<String, Value>) -> Result<bool, Unmapped> {
    if let Some(from) = op.get("from").and_then(Value::as_str) {
        if let Some(field) = setting_field(from) {
            return Err(Unmapped(format!("a patch from {field}")));
        }
    }
    let path = op.get("path").and_then(Value::as_str).map(str::to_owned);
    let Some(path) = path else {
        return Ok(false);
    };
    match setting_field(&path) {
        Some(STORAGE) => {
            let value = op.get("value").cloned().unwrap_or_default();
            let materialized = value
                .as_str()
                .and_then(go_materialized)
                .ok_or_else(|| Unmapped(format!("a patch of {STORAGE} to {value}")))?;
            let prefix = &path[..path.len() - STORAGE.len()];
            op.insert(
                "path".to_owned(),
                format!("{prefix}{GO_MATERIALIZED}").into(),
            );
            op.insert("value".to_owned(), materialized.into());
            Ok(true)
        }
        Some(field) => Err(Unmapped(format!("a patch of {field}"))),
        None => match op.get_mut("value") {
            Some(value) => map_value(value),
            None => Ok(false),
        },
    }
}

/// Maps the settings of every object in `value`; whether any changed.
fn map_value(value: &mut Value) -> Result<bool, Unmapped> {
    let mut changed = false;
    match value {
        Value::Array(items) => {
            for item in items {
                changed |= map_value(item)?;
            }
        }
        Value::Object(fields) => {
            changed = map_fields(fields)?;
            for field in fields.values_mut() {
                changed |= map_value(field)?;
            }
        }
        _ => {}
    }
    Ok(changed)
}

/// Maps the settings an object holds itself; whether any changed.
fn map_fields(fields: &mut Map<String, Value>) -> Result<bool, Unmapped> {
    if fields.contains_key(GO_MATERIALIZED) {
        return Err(Unmapped(format!("an object holding {GO_MATERIALIZED}")));
    }
    let mut changed = false;
    for (field, default) in [(HEAD_MERGE, "Off"), (SOURCE_RETENTION, "NoHistory")] {
        if let Some(value) = fields.remove(field) {
            if value.as_str() != Some(default) {
                return Err(Unmapped(format!("{field} {value}")));
            }
            changed = true;
        }
    }
    if let Some(value) = fields.remove(STORAGE) {
        let materialized = value
            .as_str()
            .and_then(go_materialized)
            .ok_or_else(|| Unmapped(format!("{STORAGE} {value}")))?;
        fields.insert(GO_MATERIALIZED.to_owned(), materialized.into());
        changed = true;
    }
    Ok(changed)
}

/// The settings field, or Go's `IsMaterialized`, `path` ends in.
fn setting_field(path: &str) -> Option<&'static str> {
    let last = path.rsplit('/').next()?;
    [STORAGE, HEAD_MERGE, SOURCE_RETENTION, GO_MATERIALIZED]
        .into_iter()
        .find(|field| *field == last)
}

/// Go's `IsMaterialized` for a `ViewStorage` name it has a spelling for.
fn go_materialized(storage: &str) -> Option<bool> {
    match storage {
        "OnDemand" => Some(false),
        "Dagless" | "Materialized" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_directives_become_materialized() {
        assert_eq!(
            sdl_for_go("type V @storage(mode: OnDemand) { a: Int }").unwrap(),
            "type V @materialized(if: false) { a: Int }"
        );
        assert_eq!(
            sdl_for_go("type V @storage( mode : Materialized ) { a: Int }").unwrap(),
            "type V @materialized(if: true) { a: Int }"
        );
        assert_eq!(
            sdl_for_go("type V @headMerge(mode: Off) @sourceRetention(mode: NoHistory) { a: Int }")
                .unwrap(),
            "type V   { a: Int }"
        );
    }

    #[test]
    fn values_go_cannot_spell_are_unmapped() {
        for sdl in [
            "type V @storage(mode: Cached) { a: Int }",
            "type V @headMerge(mode: ReExecute) { a: Int }",
            "type V @sourceRetention(mode: PreserveHistory) { a: Int }",
            "type V @storage { a: Int }",
            "type V @materialized(if: false) { a: Int }",
        ] {
            assert!(sdl_for_go(sdl).is_err(), "{sdl}");
        }
    }

    #[test]
    fn a_directive_in_a_string_is_left_alone() {
        let sdl = r#"type V { a: String @default(value: "@storage(mode: Cached)") }"#;
        assert_eq!(sdl_for_go(sdl).unwrap(), sdl);
    }

    #[test]
    fn a_storage_patch_becomes_is_materialized() {
        let go = patch_for_go(r#"[{"op":"replace","path":"/V/ViewStorage","value":"OnDemand"}]"#)
            .unwrap();
        let ops: Value = serde_json::from_str(&go).unwrap();
        assert_eq!(ops[0]["path"], "/V/IsMaterialized");
        assert_eq!(ops[0]["value"], false);
    }

    #[test]
    fn patches_go_cannot_spell_are_unmapped() {
        for patch in [
            r#"[{"op":"replace","path":"/V/ViewStorage","value":"Cached"}]"#,
            r#"[{"op":"replace","path":"/V/ViewHeadMerge","value":"Off"}]"#,
            r#"[{"op":"replace","path":"/V/IsMaterialized","value":false}]"#,
        ] {
            assert!(patch_for_go(patch).is_err(), "{patch}");
        }
    }

    #[test]
    fn a_patch_without_settings_is_unchanged() {
        let patch = r#"[ {"op": "replace", "path": "/V/Name", "value": "W"} ]"#;
        assert_eq!(patch_for_go(patch).unwrap(), patch);
    }
}
