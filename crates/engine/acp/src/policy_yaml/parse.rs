use serde::{Deserialize, Deserializer};
use serde_saphyr::{Budget, DuplicateKeyPolicy, Options};
use zanzibar::PolicySpecification;

use super::ParsedPolicy;

pub fn parse_policy_yaml(yaml: &str) -> crate::Result<ParsedPolicy> {
    if yaml.len() > 64 * 1024 {
        return Err(crate::Error::PolicyValidation(
            "policy definition exceeds 64 KiB".into(),
        ));
    }
    let value: serde_json::Value =
        serde_saphyr::from_str_with_options(yaml, options()).map_err(crate::Error::PolicyYaml)?;
    ParsedPolicy::deserialize(&value).map_err(|error| {
        crate::Error::PolicyYaml(<serde_saphyr::Error as serde::de::Error>::custom(error))
    })
}

fn options() -> Options {
    let mut budget = Budget::default();
    budget.max_documents = 1;
    budget.max_nodes = 64 * 1024;
    budget.max_total_scalar_bytes = 1024 * 1024;

    let mut options = Options::default();
    options.budget = Some(budget);
    options.duplicate_keys = DuplicateKeyPolicy::Error;
    options.strict_booleans = true;
    options.with_snippet = false;
    options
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
/// duplicates but with a different error format, so we re-format
/// the error to match Go.
pub fn check_duplicate_yaml_keys(yaml_text: &str) -> crate::Result<()> {
    duplicate_yaml_keys(yaml_text).map_err(crate::Error::PolicyValidation)
}

fn duplicate_yaml_keys(yaml_text: &str) -> Result<(), String> {
    let result: Result<serde_json::Value, _> =
        serde_saphyr::from_str_with_options(yaml_text, options());
    match result {
        Ok(_) => scan_raw_yaml_for_duplicates(yaml_text),
        Err(error) => match duplicate_key(&error) {
            Some(Some(key_name)) => Err(format!("key \"{key_name}\" already set in map")),
            Some(None) => scan_raw_yaml_for_duplicates(yaml_text),
            // Non-duplicate parse errors are left to the real parser.
            None => Ok(()),
        },
    }
}

fn duplicate_key(error: &serde_saphyr::Error) -> Option<Option<&str>> {
    match error {
        serde_saphyr::Error::DuplicateMappingKey { key, .. } => Some(key.as_deref()),
        serde_saphyr::Error::AliasError { error, .. }
        | serde_saphyr::Error::WithSnippet { error, .. } => duplicate_key(error),
        _ => None,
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
            .and_then(|source| source.downcast_ref::<serde_saphyr::Error>())
            .expect("policy YAML retains the parser error");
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
    fn duplicate_keys_use_go_text() {
        let error = check_duplicate_yaml_keys("name: a\nname: b\n").unwrap_err();
        assert_eq!(error.to_string(), "key \"name\" already set in map");
    }
}

#[cfg(test)]
mod expansion_tests {
    use super::parse_policy_yaml;
    use serde_saphyr::budget::BudgetBreach;
    use serde_saphyr::Error as SaphyrError;

    fn budget_breach(error: &SaphyrError) -> Option<&BudgetBreach> {
        match error {
            SaphyrError::AliasError { error, .. } | SaphyrError::WithSnippet { error, .. } => {
                budget_breach(error)
            }
            SaphyrError::Budget { breach, .. } => Some(breach),
            _ => None,
        }
    }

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
        let error = match error {
            crate::Error::PolicyYaml(error) => error,
            other => panic!("unexpected parse error: {other}"),
        };
        assert!(
            matches!(
                budget_breach(&error),
                Some(BudgetBreach::ScalarBytes { .. })
            ),
            "{error:?}"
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
        let error = match error {
            crate::Error::PolicyYaml(error) => error,
            other => panic!("unexpected parse error: {other}"),
        };
        assert!(
            matches!(budget_breach(&error), Some(BudgetBreach::Nodes { .. })),
            "{error:?}"
        );
    }
}
