//! Go's view materialization in defradb.rs's spelling
//! (`defra.view.settings.storage.wire`): `@materialized(if: …)` becomes
//! `@storage(mode: …)`, and `IsMaterialized`, in expected collections and in
//! patches, becomes `ViewStorage`, with `OnDemand` where Go says false.
//! Generation applies it to every scenario, and the round trip to the corpus
//! scenario before it compares.

use serde_json::{Map, Value};

const GO_FIELD: &str = "IsMaterialized";
const FIELD: &str = "ViewStorage";

/// Rewrites every step of a scenario, in the corpus's wire form.
pub fn translate(steps: &mut [Value]) {
    for step in steps {
        translate_value(step);
    }
}

fn translate_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some(translated) = translate_text(text) {
                *text = translated;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(translate_value),
        Value::Object(map) => {
            if map.contains_key(GO_FIELD) {
                *map = rename_field(std::mem::take(map));
            }
            map.values_mut().for_each(translate_value);
        }
        _ => {}
    }
}

/// `map` with `IsMaterialized` as `ViewStorage`, in its place.
fn rename_field(map: Map<String, Value>) -> Map<String, Value> {
    map.into_iter()
        .map(|(key, value)| match (key == GO_FIELD, value.as_bool()) {
            (true, Some(materialized)) => (FIELD.to_owned(), storage(materialized).into()),
            _ => (key, value),
        })
        .collect()
}

fn storage(materialized: bool) -> &'static str {
    match materialized {
        true => "Materialized",
        false => "OnDemand",
    }
}

/// `text` with Go's directive and patched field rewritten, or `None` when it
/// names neither.
fn translate_text(text: &str) -> Option<String> {
    if !text.contains("@materialized(") && !text.contains("/IsMaterialized\"") {
        return None;
    }
    let text = text
        .replace("@materialized(if: false)", "@storage(mode: OnDemand)")
        .replace("@materialized(if: true)", "@storage(mode: Materialized)");
    Some(translate_patch_paths(&text))
}

/// Each patch path ending in `/IsMaterialized` ends in `/ViewStorage`, and the
/// boolean value after it is the storage it means.
fn translate_patch_paths(text: &str) -> String {
    const GO_PATH: &str = "/IsMaterialized\"";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(GO_PATH) {
        out.push_str(&rest[..at]);
        out.push_str("/ViewStorage\"");
        rest = &rest[at + GO_PATH.len()..];
        // The value of this operation, which holds no object, and not of a later one.
        let operation = &rest[..rest.find('}').unwrap_or(rest.len())];
        let Some(value) = operation.find("\"value\"") else {
            continue;
        };
        let after_key = value + "\"value\"".len();
        let colon = rest[after_key..].trim_start();
        let Some(literal) = colon.strip_prefix(':').map(str::trim_start) else {
            continue;
        };
        let (materialized, len) = match literal {
            l if l.starts_with("true") => (true, 4),
            l if l.starts_with("false") => (false, 5),
            _ => continue,
        };
        let start = rest.len() - literal.len();
        out.push_str(&rest[..start]);
        out.push_str(&format!("\"{}\"", storage(materialized)));
        rest = &rest[start + len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn directives_become_storage() {
        let mut steps = vec![json!({
            "op": "view.add",
            "args": { "sdl": "type V @materialized(if: false) { a: Int }" },
        })];
        translate(&mut steps);
        assert_eq!(
            steps[0]["args"]["sdl"],
            "type V @storage(mode: OnDemand) { a: Int }"
        );
    }

    #[test]
    fn a_patched_flag_becomes_a_storage() {
        let mut steps = vec![json!({
            "args": { "patch": "[{\"op\": \"replace\", \"path\": \"/V/IsMaterialized\",\n\t\"value\": false}]" },
        })];
        translate(&mut steps);
        assert_eq!(
            steps[0]["args"]["patch"],
            "[{\"op\": \"replace\", \"path\": \"/V/ViewStorage\",\n\t\"value\": \"OnDemand\"}]"
        );
    }

    #[test]
    fn a_removed_flag_leaves_the_next_operation_its_value() {
        let mut steps = vec![json!({
            "args": { "patch": "[{\"op\":\"remove\",\"path\":\"/A/IsMaterialized\"},{\"op\":\"replace\",\"path\":\"/B/IsMaterialized\",\"value\":false}]" },
        })];
        translate(&mut steps);
        assert_eq!(
            steps[0]["args"]["patch"],
            "[{\"op\":\"remove\",\"path\":\"/A/ViewStorage\"},{\"op\":\"replace\",\"path\":\"/B/ViewStorage\",\"value\":\"OnDemand\"}]"
        );
    }

    #[test]
    fn an_expected_flag_becomes_a_storage_in_its_place() {
        let mut steps =
            vec![json!({ "expect": { "Name": "V", "IsMaterialized": true, "IsActive": true } })];
        translate(&mut steps);
        let keys: Vec<&String> = steps[0]["expect"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["Name", "ViewStorage", "IsActive"]);
        assert_eq!(steps[0]["expect"]["ViewStorage"], "Materialized");
    }
}
