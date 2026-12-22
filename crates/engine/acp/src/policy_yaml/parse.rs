use serde::{Deserialize, Deserializer};
use zanzibar::PolicySpecification;

use super::ParsedPolicy;

pub fn parse_policy_yaml(yaml: &str) -> crate::Result<ParsedPolicy> {
    if yaml.len() > 64 * 1024 {
        return Err(crate::Error::PolicyValidation(
            "policy definition exceeds 64 KiB".into(),
        ));
    }
    let value = super::bounded_yaml::parse(yaml)
        .map_err(|err| crate::Error::PolicyYaml(Box::new(err).into()))?;
    if value.is_null() {
        return Ok(ParsedPolicy::default());
    }
    reject_sequence_structs(&value).map_err(|err| crate::Error::PolicyYaml(err.into()))?;
    serde_json::from_value(value).map_err(|err| crate::Error::PolicyYaml(err.into()))
}

/// `serde_json::from_value` accepts JSON arrays as positional struct fields;
/// reject sequences anywhere a policy YAML mapping is required.
fn reject_sequence_structs(root: &serde_json::Value) -> Result<(), serde_json::Error> {
    use serde::de::Error as _;

    let require_map = |value: &serde_json::Value, name: &str| {
        if value.is_null() || value.is_object() {
            Ok(())
        } else {
            Err(serde_json::Error::custom(format!(
                "expected YAML mapping for {name}"
            )))
        }
    };
    let require_map_elements = |list: &serde_json::Value, name: &str| {
        if let Some(items) = list.as_array() {
            for item in items {
                if !item.is_object() {
                    return Err(serde_json::Error::custom(format!(
                        "expected YAML mapping for {name} entry"
                    )));
                }
            }
        }
        Ok(())
    };

    require_map(root, "policy")?;
    let Some(root_map) = root.as_object() else {
        return Ok(());
    };
    if let Some(actor) = root_map.get("actor") {
        require_map(actor, "actor")?;
        if let Some(relations) = actor.get("relations") {
            require_map_elements(relations, "actor.relations")?;
        }
    }
    if let Some(resources) = root_map.get("resources") {
        require_map_elements(resources, "resources")?;
        if let Some(items) = resources.as_array() {
            for resource in items {
                if let Some(permissions) = resource.get("permissions") {
                    require_map_elements(permissions, "permissions")?;
                }
                if let Some(relations) = resource.get("relations") {
                    require_map_elements(relations, "relations")?;
                }
                if let Some(collection) = resource.get("collection") {
                    require_map(collection, "collection")?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) fn deserialize_specification<'de, D>(
    deserializer: D,
) -> Result<PolicySpecification, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    match value.to_ascii_lowercase().as_str() {
        "" | "none" => Ok(PolicySpecification::None),
        "defra" => Ok(PolicySpecification::Defra),
        _ => Err(serde::de::Error::custom(format!(
            "unknown policy specification '{value}'"
        ))),
    }
}

/// Check for duplicate map keys in raw YAML text.
///
/// Go's `yaml.YAMLToJSONStrict` rejects duplicate keys with
/// `key "<name>" already set in map`. `serde-saphyr` also detects
/// duplicates with `Error::DuplicateMappingKey`, so we re-format
/// the error to match Go.
pub fn check_duplicate_yaml_keys(yaml_text: &str) -> crate::Result<()> {
    duplicate_yaml_keys(yaml_text).map_err(crate::Error::PolicyValidation)
}

fn duplicate_mapping_key(mut err: &serde_saphyr::Error) -> Option<Option<&str>> {
    while let serde_saphyr::Error::AliasError { error, .. }
    | serde_saphyr::Error::WithSnippet { error, .. } = err
    {
        err = error;
    }
    match err {
        serde_saphyr::Error::DuplicateMappingKey { key, .. } => Some(key.as_deref()),
        serde_saphyr::Error::Message { msg, .. } => msg
            .strip_prefix("key \"")
            .and_then(|rest| rest.strip_suffix("\" already set in map"))
            .map(Some),
        _ => None,
    }
}

fn duplicate_yaml_keys(yaml_text: &str) -> Result<(), String> {
    match super::bounded_yaml::parse(yaml_text) {
        Ok(_) => {
            // serde-saphyr didn't find duplicates; also run raw text scan as fallback
            scan_raw_yaml_for_duplicates(yaml_text)
        }
        Err(e) => match duplicate_mapping_key(&e) {
            Some(Some(key_name)) => Err(format!("key \"{key_name}\" already set in map")),
            Some(None) => Err(e.to_string()),
            None => {
                // Not a duplicate key error — let the real parser handle it
                Ok(())
            }
        },
    }
}

/// Scan raw YAML text for duplicate keys within the same indentation block.
///
/// Tracks map keys at each indentation level. List items (`- ...`) reset
/// the key set for deeper levels, so keys can repeat across list items
/// but not within the same map.
fn scan_raw_yaml_for_duplicates(yaml_text: &str) -> Result<(), String> {
    // Each entry: (indent_level, set_of_keys_seen)
    let mut key_stack: Vec<(usize, Vec<String>)> = Vec::new();

    for line in yaml_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let indent = line.len() - line.trim_start().len();

        // List items (`- key: val` or `- name`) clear deeper key sets
        // since each list item starts a fresh mapping context
        if trimmed.starts_with('-') {
            // Remove all entries at indent levels >= the list item's indent
            // (the list item resets the context for its children)
            while let Some(last) = key_stack.last() {
                if last.0 >= indent {
                    key_stack.pop();
                } else {
                    break;
                }
            }
            continue;
        }

        if let Some(key) = extract_yaml_map_key(trimmed) {
            // Pop entries strictly deeper than current indent
            while let Some(last) = key_stack.last() {
                if last.0 > indent {
                    key_stack.pop();
                } else {
                    break;
                }
            }

            // If the top of stack is at the same indent level, check for duplicates
            if let Some(last) = key_stack.last_mut() {
                if last.0 == indent {
                    if last.1.contains(&key) {
                        return Err(format!("key \"{}\" already set in map", key));
                    }
                    last.1.push(key);
                    continue;
                }
            }

            // New deeper indent level
            key_stack.push((indent, vec![key]));
        }
    }

    Ok(())
}

/// Extract a YAML map key from a non-list line.
fn extract_yaml_map_key(trimmed: &str) -> Option<String> {
    if let Some(colon_pos) = trimmed.find(':') {
        let key = trimmed[..colon_pos].trim();
        if !key.is_empty() && !key.contains(' ') {
            return Some(key.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_POLICY: &str = r#"
name: test
description: a test policy
resources:
  - name: users
    permissions:
      - name: read
        expr: owner + reader
      - name: update
        expr: owner
      - name: delete
        expr: owner
    relations:
      - name: owner
        types:
          - actor
      - name: reader
        types:
          - actor
"#;

    #[test]
    fn test_parse_valid_policy() {
        let policy = parse_policy_yaml(TEST_POLICY).unwrap();
        assert_eq!(policy.name, "test");
        assert_eq!(policy.description, "a test policy");
        assert_eq!(policy.resources.len(), 1);
        let resource = policy.find_resource("users").unwrap();
        assert!(resource.has_permission("read"));
        assert!(resource.has_permission("update"));
        assert!(resource.has_permission("delete"));
        assert!(!resource.has_permission("nonexistent"));
        assert!(resource.has_relation("owner"));
        assert!(resource.has_relation("reader"));
        assert!(!resource.has_relation("nonexistent"));
    }

    #[test]
    fn test_find_missing_resource() {
        let policy = parse_policy_yaml(TEST_POLICY).unwrap();
        assert!(policy.find_resource("nonexistent").is_none());
    }

    #[test]
    fn test_parse_invalid_yaml() {
        let error = parse_policy_yaml("{{invalid")
            .err()
            .expect("invalid YAML must fail");
        let cause = std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<crate::error::PolicyYamlError>())
            .expect("policy YAML retains the parser error");
        assert!(matches!(cause, crate::error::PolicyYamlError::Yaml(_)));
        assert_eq!(error.to_string(), format!("invalid policy YAML: {cause}"));
    }

    #[test]
    fn test_parse_policy_name() {
        let policy = parse_policy_yaml(TEST_POLICY).unwrap();
        assert_eq!(policy.name, "test");
    }

    #[test]
    fn test_parse_permission_expr() {
        let policy = parse_policy_yaml(TEST_POLICY).unwrap();
        let resource = policy.find_resource("users").unwrap();
        let read_perm = resource
            .permissions
            .iter()
            .find(|p| p.name == "read")
            .unwrap();
        assert_eq!(read_perm.expr, "owner + reader");
    }

    #[test]
    fn test_no_duplicate_keys() {
        let result = check_duplicate_yaml_keys(TEST_POLICY);
        assert!(result.is_ok());
    }

    #[test]
    fn rejects_numeric_and_boolean_scalars_in_string_fields() {
        for yaml in [
            "name: 123\n",
            "name: test\ndescription: true\n",
            "name: test\nmeta:\n  version: 1.0\n",
        ] {
            let error = parse_policy_yaml(yaml)
                .err()
                .unwrap_or_else(|| panic!("expected error for {yaml:?}"));
            assert!(
                error.to_string().starts_with("invalid policy YAML: "),
                "{error}"
            );
        }
    }

    #[test]
    fn accepts_empty_policy_collections_and_whitespace_only_input() {
        let empty = parse_policy_yaml(" ").unwrap();
        assert!(empty.name.is_empty());
        assert!(empty.resources.is_empty());

        let no_resources = parse_policy_yaml("name: test\nresources:\n").unwrap();
        assert_eq!(no_resources.name, "test");
        assert!(no_resources.resources.is_empty());

        let empty_relations = parse_policy_yaml(
            "name: test\nresources:\n  - name: users\n    permissions:\n    relations:\n",
        )
        .unwrap();
        assert_eq!(empty_relations.resources.len(), 1);
        assert!(empty_relations.resources[0].permissions.is_empty());
        assert!(empty_relations.resources[0].relations.is_empty());
    }

    #[test]
    fn preserves_yaml12_words_and_rejects_merge_keys() {
        let parsed = parse_policy_yaml("name: off\ndescription: yes\n").unwrap();
        assert_eq!(parsed.name, "off");
        assert_eq!(parsed.description, "yes");

        let merged = "base: &base\n  name: test\n<<: *base\n";
        assert!(parse_policy_yaml(merged).is_err());
    }

    #[test]
    fn parse_error_is_single_line() {
        let error = parse_policy_yaml("{{invalid").err().unwrap().to_string();
        assert!(
            !error.contains('\n'),
            "unexpected multiline error:\n{error}"
        );
    }

    #[test]
    fn rejects_malformed_null_tag_on_relation_types_and_tagged_duplicate_keys() {
        for tag in ["!!null", "!null", "!<tag:yaml.org,2002:!null>"] {
            let malformed_null = format!(
                "name: test\nresources:\n  - name: doc\n    relations:\n      - name: reader\n        types: {tag} actor\n"
            );
            assert!(
                parse_policy_yaml(&malformed_null).is_err(),
                "expected error for {tag}"
            );
        }

        let tagged_dup = "{name: first, !!str name: second}\n";
        let err = check_duplicate_yaml_keys(tagged_dup)
            .expect_err("tagged duplicate key must be rejected");
        assert!(
            err.to_string().contains("key \"name\" already set in map"),
            "{err}"
        );
    }

    #[test]
    fn rejects_positional_sequences_for_policy_structs() {
        for yaml in [
            "[\"policy-as-seq\"]\n",
            "name: test\nactor: [[]]\n",
            "name: test\nactor:\n  relations:\n    - [reader, 'actor:individual']\n",
            "name: test\nresources:\n  - [doc]\n",
            "name: test\nresources:\n  - name: doc\n    permissions:\n      - [read, '', owner]\n",
            "name: test\nresources:\n  - name: doc\n    relations:\n      - [reader, 'actor:individual']\n",
            "name: test\nresources:\n  - name: doc\n    collection: ['*']\n",
        ] {
            let err = parse_policy_yaml(yaml)
                .err()
                .unwrap_or_else(|| panic!("expected sequence-as-struct error for {yaml:?}"));
            assert!(
                matches!(err, crate::Error::PolicyYaml(_)),
                "unexpected error variant for {yaml:?}: {err}"
            );
        }
    }
}

#[cfg(test)]
mod expansion_tests {
    use super::parse_policy_yaml;

    #[test]
    fn policy_alias_expansion_is_bounded_before_schema_conversion() {
        let yaml = format!(
            "name: aliases\nresources:\n  - &item\n    name: file\n    description: {}\n{}",
            "x".repeat(16 * 1024),
            "  - *item\n".repeat(128),
        );
        assert!(yaml.len() < 64 * 1024);
        let error = parse_policy_yaml(&yaml)
            .err()
            .expect("expanded policy must fail");
        assert!(
            error.to_string().contains("expansion exceeds byte limit"),
            "{error}"
        );
    }

    #[test]
    fn ordinary_aliases_remain_supported() {
        let parsed = parse_policy_yaml("name: aliases\ndescription: &text shared\nresources:\n  - name: file\n    description: *text\n").unwrap();
        assert_eq!(parsed.description, "shared");
        assert_eq!(parsed.resources[0].description, "shared");
    }

    #[test]
    fn expanded_collections_are_bounded_even_without_large_strings() {
        let yaml = format!(
            "name: aliases\nunknown: &row [{}]\nother: [{}]\n",
            "0,".repeat(100),
            "*row,".repeat(1000)
        );
        assert!(yaml.len() < 64 * 1024);
        let error = parse_policy_yaml(&yaml)
            .err()
            .expect("expanded collection must fail");
        assert!(
            error.to_string().contains("expansion exceeds node limit"),
            "{error}"
        );
    }
}
