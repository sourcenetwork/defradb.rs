//! Ordered YAML value tree for CLI configuration loading and wizard edits.
//!
//! Preserves document key order (required by `proofs/lean/GoConfigLayout.lean`
//! and `commands::wizard::config_file`), accepts non-finite floats, and treats
//! YAML `null` (such as an empty section) as an empty sequence or mapping when
//! deserializing typed configuration sections, matching Go's YAML loader.

mod de;
mod ser;

use std::fmt;

use serde::Serialize;
use serde_saphyr::{Budget, DuplicateKeyPolicy, MergeKeyPolicy, NonFiniteFloatPolicy, Options};
use thiserror::Error;

/// Shared `serde-saphyr` options for reading `config.yaml` across the loader
/// and setup wizard so both interpret YAML scalars identically.
pub(crate) fn yaml_options() -> Options {
    let mut budget = Budget::default();
    // Keep the default node/event/depth caps while allowing valid configs with
    // many aliases referencing a single anchor.
    budget.enforce_alias_anchor_ratio = false;

    let mut options = Options::default();
    options.budget = Some(budget);
    options.duplicate_keys = DuplicateKeyPolicy::Error;
    // Expand inherited keys before Go layout migration consumes the mapping.
    options.merge_keys = MergeKeyPolicy::Merge;
    options.strict_booleans = true;
    options.leading_zero_numbers_as_strings = true;
    options.underscored_numbers_as_strings = true;
    options.reject_unsupported_tags = true;
    options.non_finite_float_policy = NonFiniteFloatPolicy::PassThrough;
    options.with_snippet = false;
    options
}

pub(crate) fn parse_yaml_value(input: &str) -> Result<YamlValue, Box<serde_saphyr::Error>> {
    if let Some(message) = acp::policy_yaml::malformed_null_tag_message(input) {
        return Err(Box::new(serde::de::Error::custom(message)));
    }
    serde_saphyr::from_str_with_options(input, yaml_options()).map_err(Box::new)
}

/// Serialize a [`YamlValue`] to YAML through the single `YamlValue`
/// monomorphization of `serde-saphyr`'s serializer.
///
/// Disables folded/literal block scalars so long config values (such as paths)
/// stay single-line and do not defeat the wizard's in-place line editor.
pub(crate) fn to_yaml_string(value: &YamlValue) -> Result<String, ConfigSerializeError> {
    let mut options = serde_saphyr::SerializerOptions::default();
    options.prefer_block_scalars = false;
    serde_saphyr::to_string_with_options(value, options).map_err(ConfigSerializeError::from)
}

/// Convert `value` into an ordered [`YamlValue`] and serialize it to YAML.
///
/// Routing typed config structs through [`YamlValue`] keeps struct field order
/// while monomorphizing `serde-saphyr`'s serializer for only one type.
pub(crate) fn serialize_yaml<T>(value: &T) -> Result<String, ConfigSerializeError>
where
    T: Serialize + ?Sized,
{
    let tree = ser::to_yaml_value(value)?;
    to_yaml_string(&tree)
}

/// Typed cause for `Error::ParseConfig`.
#[derive(Debug, Error)]
pub enum ConfigYamlError {
    #[error(transparent)]
    Yaml(#[from] Box<serde_saphyr::Error>),

    #[error(transparent)]
    Value(#[from] YamlValueError),

    #[error("{0}")]
    Invalid(String),
}

/// Typed cause for `Error::SerializeConfig`.
#[derive(Debug, Error)]
pub enum ConfigSerializeError {
    #[error(transparent)]
    Yaml(#[from] serde_saphyr::SerializeError),

    #[error(transparent)]
    Value(#[from] YamlValueError),
}

/// Error produced when converting between an untyped [`YamlValue`] and a typed config.
#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct YamlValueError(String);

impl serde::de::Error for YamlValueError {
    fn custom<T>(msg: T) -> Self
    where
        T: fmt::Display,
    {
        Self(msg.to_string())
    }
}

impl serde::ser::Error for YamlValueError {
    fn custom<T>(msg: T) -> Self
    where
        T: fmt::Display,
    {
        Self(msg.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum YamlValue {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    String(String),
    Seq(Vec<YamlValue>),
    Map(YamlMap),
}

impl From<&str> for YamlValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl YamlValue {
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            Self::Uint(u) => i64::try_from(*u).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_sequence(&self) -> Option<&[YamlValue]> {
        match self {
            Self::Seq(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn as_mapping_mut(&mut self) -> Option<&mut YamlMap> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    pub(crate) fn is_mapping(&self) -> bool {
        matches!(self, Self::Map(_))
    }

    pub(crate) fn get(&self, key: &str) -> Option<&YamlValue> {
        match self {
            Self::Map(map) => map.get(key),
            _ => None,
        }
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut YamlValue> {
        match self {
            Self::Map(map) => map.get_mut(key),
            _ => None,
        }
    }

    pub(crate) fn into_typed<T>(self) -> Result<T, YamlValueError>
    where
        T: serde::de::DeserializeOwned,
    {
        T::deserialize(self)
    }

    pub(super) fn unexpected(&self) -> serde::de::Unexpected<'_> {
        match self {
            Self::Null => serde::de::Unexpected::Unit,
            Self::Bool(b) => serde::de::Unexpected::Bool(*b),
            Self::Int(i) => serde::de::Unexpected::Signed(*i),
            Self::Uint(u) => serde::de::Unexpected::Unsigned(*u),
            Self::Float(f) => serde::de::Unexpected::Float(*f),
            Self::String(s) => serde::de::Unexpected::Str(s),
            Self::Seq(_) => serde::de::Unexpected::Seq,
            Self::Map(_) => serde::de::Unexpected::Map,
        }
    }
    pub(super) fn eq_key(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Uint(a), Self::Uint(b)) => a == b,
            (Self::Int(a), Self::Uint(b)) | (Self::Uint(b), Self::Int(a)) => {
                i128::from(*a) == i128::from(*b)
            }
            (Self::Float(a), Self::Float(b)) => (a.is_nan() && b.is_nan()) || a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Seq(a), Self::Seq(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_key(y))
            }
            (Self::Map(a), Self::Map(b)) => {
                a.entries.len() == b.entries.len()
                    && a.entries.iter().all(|(ak, av)| {
                        b.entries
                            .iter()
                            .any(|(bk, bv)| ak.eq_key(bk) && av.eq_key(bv))
                    })
            }
            _ => false,
        }
    }
}

/// Ordered YAML mapping preserving document insertion order.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct YamlMap {
    entries: Vec<(YamlValue, YamlValue)>,
}

impl YamlMap {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&YamlValue> {
        self.entries
            .iter()
            .find(|(existing, _)| existing.as_str() == Some(key))
            .map(|(_, value)| value)
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut YamlValue> {
        self.entries
            .iter_mut()
            .find(|(existing, _)| existing.as_str() == Some(key))
            .map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries
            .iter()
            .any(|(existing, _)| existing.as_str() == Some(key))
    }

    pub(super) fn contains_value_key(&self, key: &YamlValue) -> bool {
        self.entries
            .iter()
            .any(|(existing, _)| existing.eq_key(key))
    }

    pub(crate) fn insert(&mut self, key: String, value: YamlValue) -> Option<YamlValue> {
        self.insert_value(YamlValue::String(key), value)
    }

    pub(super) fn insert_value(&mut self, key: YamlValue, value: YamlValue) -> Option<YamlValue> {
        if let Some((_, slot)) = self
            .entries
            .iter_mut()
            .find(|(existing, _)| existing.eq_key(&key))
        {
            return Some(std::mem::replace(slot, value));
        }
        self.entries.push((key, value));
        None
    }

    pub(crate) fn remove(&mut self, key: &str) -> Option<YamlValue> {
        let index = self
            .entries
            .iter()
            .position(|(existing, _)| existing.as_str() == Some(key))?;
        Some(self.entries.remove(index).1)
    }

    pub(crate) fn get_or_insert(&mut self, key: String, default: YamlValue) -> &mut YamlValue {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(existing, _)| existing.as_str() == Some(key.as_str()))
        {
            return &mut self.entries[index].1;
        }
        self.entries.push((YamlValue::String(key), default));
        &mut self.entries.last_mut().expect("just pushed").1
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|(key, _)| key.as_str())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &YamlValue)> {
        self.entries
            .iter()
            .filter_map(|(key, value)| key.as_str().map(|key| (key, value)))
    }

    pub(super) fn entries(&self) -> &[(YamlValue, YamlValue)] {
        &self.entries
    }
}

impl IntoIterator for YamlMap {
    type Item = (YamlValue, YamlValue);
    type IntoIter = std::vec::IntoIter<(YamlValue, YamlValue)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl FromIterator<(YamlValue, YamlValue)> for YamlMap {
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = (YamlValue, YamlValue)>,
    {
        let mut map = Self::new();
        for (key, value) in iter {
            map.insert_value(key, value);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_yaml_value, serialize_yaml};
    use crate::config::Config;

    #[test]
    fn serialize_yaml_matches_direct_serde_saphyr_output_for_default_config() {
        let config = Config::default();
        let via_value = serialize_yaml(&config).expect("serialize via YamlValue");
        let direct = serde_saphyr::to_string(&config).expect("direct serde-saphyr serialize");
        assert_eq!(via_value, direct);
    }

    #[test]
    fn rejects_tagged_duplicate_mapping_keys() {
        for input in [
            "{level: error, !!str level: debug}",
            "{level: error, ! level: debug}",
        ] {
            let err = parse_yaml_value(input)
                .expect_err("tagged duplicate key must fail")
                .to_string();
            assert!(err.contains("duplicate"), "{input}: {err}");
        }
    }

    #[test]
    fn rejects_custom_tags_in_config_yaml() {
        assert!(parse_yaml_value("log:\n  level: !custom debug\n").is_err());
        assert!(parse_yaml_value("{level: error, !custom level: debug}").is_err());
    }

    #[test]
    fn rejects_malformed_null_tags_in_config_yaml() {
        assert!(parse_yaml_value("acp:\n  node_owner: !!null\n").is_ok());
        assert!(parse_yaml_value("acp:\n  node_owner: !!null ~\n").is_ok());
        for tag in ["!!null", "!null", "!<tag:yaml.org,2002:!null>"] {
            let input = format!("acp:\n  node_owner: {tag} did:key:z6Mkexample\n");
            let err = parse_yaml_value(&input)
                .expect_err("malformed null tag must fail")
                .to_string();
            assert!(err.contains("invalid !!null scalar"), "{tag}: {err}");
        }
    }

    #[test]
    fn accepts_single_anchor_with_hundred_aliases() {
        let mut yaml = String::from("shared: &anchor value\nextra:\n");
        for _ in 0..100 {
            yaml.push_str("  - *anchor\n");
        }
        let parsed = parse_yaml_value(&yaml).expect("1 anchor with 100 aliases must parse");
        assert_eq!(
            parsed
                .get("extra")
                .and_then(|value| value.as_sequence())
                .map(<[_]>::len),
            Some(100)
        );
    }

    #[test]
    fn ignores_non_scalar_mapping_keys_in_unknown_sections() {
        let mut parsed =
            parse_yaml_value("extra: {[a, b]: c}\nlog:\n  level: debug\n").expect("parses");
        let _ = crate::config::go_layout::apply(&mut parsed);
        let config: Config = parsed
            .into_typed()
            .expect("unknown section with non-scalar key loads cleanly");
        assert_eq!(config.log.level, crate::config::LogLevel::Debug);
    }
}
