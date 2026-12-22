//! Charge expanded YAML values before retaining them, including alias copies.

use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use serde_saphyr::{Budget, DuplicateKeyPolicy, MergeKeyPolicy, Options};

struct ExpansionBudget {
    nodes: usize,
    bytes: usize,
}

impl ExpansionBudget {
    fn bytes<E>(&mut self, amount: usize) -> Result<(), E>
    where
        E: de::Error,
    {
        self.bytes = self
            .bytes
            .checked_sub(amount)
            .ok_or_else(|| E::custom("policy YAML expansion exceeds byte limit"))?;
        Ok(())
    }
}

struct BoundedValue<'a>(&'a mut ExpansionBudget);

impl<'de> DeserializeSeed<'de> for BoundedValue<'_> {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        self.0.nodes = self
            .0
            .nodes
            .checked_sub(1)
            .ok_or_else(|| de::Error::custom("policy YAML expansion exceeds node limit"))?;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for BoundedValue<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a bounded YAML value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E>
    where
        E: de::Error,
    {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite floating point value in policy YAML"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E>
    where
        E: de::Error,
    {
        self.0.bytes(value.len())?;
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E>
    where
        E: de::Error,
    {
        self.0.bytes(value.len())?;
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        self.deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut access: A) -> Result<Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = access.next_element_seed(BoundedValue(&mut *self.0))? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A>(self, mut access: A) -> Result<Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = Map::new();
        while let Some(key) = access.next_key_seed(BoundedValue(&mut *self.0))? {
            let Value::String(key) = key else {
                return Err(de::Error::custom(
                    "policy YAML mapping keys must be strings",
                ));
            };
            if values.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "key \"{key}\" already set in map"
                )));
            }
            let value = access.next_value_seed(BoundedValue(&mut *self.0))?;
            values.insert(key, value);
        }
        Ok(Value::Object(values))
    }
}

fn options() -> Options {
    let mut parser_budget = Budget::default();
    parser_budget.max_documents = 1;
    // Expansion is enforced explicitly by `ExpansionBudget` (64K nodes / 1 MiB)
    // so alias bombs report the deterministic node/byte limit errors below.
    parser_budget.enforce_alias_anchor_ratio = false;

    let mut options = Options::default();
    options.budget = Some(parser_budget);
    options.duplicate_keys = DuplicateKeyPolicy::Error;
    options.merge_keys = MergeKeyPolicy::AsOrdinary;
    options.strict_booleans = true;
    options.leading_zero_numbers_as_strings = true;
    options.underscored_numbers_as_strings = true;
    options.reject_unsupported_tags = true;
    options.with_snippet = false;
    options
}

pub(super) fn parse(input: &str) -> Result<Value, serde_saphyr::Error> {
    if input.len() > 64 * 1024 {
        return Err(de::Error::custom("policy definition exceeds 64 KiB"));
    }
    if let Some(message) = super::null_tags::malformed_null_tag_message(input) {
        return Err(de::Error::custom(message));
    }
    // The wire limit bounds tokens, not alias expansion. These independent
    // budgets bound both large scalar copies and collections of tiny values.
    let mut budget = ExpansionBudget {
        nodes: 64 * 1024,
        bytes: 1024 * 1024,
    };
    serde_saphyr::with_deserializer_from_str_with_options(input, options(), |deserializer| {
        BoundedValue(&mut budget).deserialize(deserializer)
    })
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::json;

    #[test]
    fn bounded_values_preserve_yaml_types() {
        assert_eq!(parse("").unwrap(), json!(null));
        assert_eq!(
            parse("[null, true, -1, 42, 1.5, text, off, yes, 007, 1_000]").unwrap(),
            json!([null, true, -1, 42, 1.5, "text", "off", "yes", "007", "1_000"])
        );
        assert_eq!(
            parse("{name: value, list: [a, b]}").unwrap(),
            json!({"name": "value", "list": ["a", "b"]})
        );
    }

    #[test]
    fn duplicate_keys_and_multiple_documents_are_rejected() {
        assert!(parse("name: a\nname: b").is_err());
        let str_tagged_dup = parse("{name: a, !!str name: b}")
            .expect_err("duplicate string-tagged key must fail")
            .to_string();
        assert!(
            str_tagged_dup.contains("duplicate mapping key"),
            "{str_tagged_dup}"
        );
        let nonspecific_dup = parse("{name: a, ! name: b}")
            .expect_err("duplicate non-specific tagged key must fail")
            .to_string();
        assert!(
            nonspecific_dup.contains("duplicate mapping key")
                || nonspecific_dup.contains("key \"name\" already set in map"),
            "{nonspecific_dup}"
        );
        assert!(parse("{name: a, !custom name: b}").is_err());
        assert!(parse("name: a\n---\nname: b").is_err());
    }

    #[test]
    fn rejects_malformed_explicit_null_tags_and_custom_tags() {
        assert_eq!(parse("!!null").unwrap(), json!(null));
        assert_eq!(parse("!!null ~").unwrap(), json!(null));
        assert_eq!(parse("!!null null").unwrap(), json!(null));
        assert!(parse("types: !!null actor").is_err());
        assert!(parse("types: !null actor").is_err());
        assert!(parse("types: !<tag:yaml.org,2002:!null> actor").is_err());
        assert!(parse("types: !!null \"null\"").is_err());
        assert!(parse("%TAG !e! tag:yaml.org,2002:\n---\ntypes: !e!null actor").is_err());
        assert!(parse("%TAG !e! !\n---\ntypes: !e!null actor").is_err());
        assert!(parse("name: !custom value").is_err());
    }
}
