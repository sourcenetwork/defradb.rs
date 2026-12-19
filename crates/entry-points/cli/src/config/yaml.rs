//! YAML parsing and serialization for configuration files.

pub(crate) type Mapping = serde_json::Map<String, Value>;
pub(crate) use serde_json::Value;

/// Parse one YAML document into a JSON-shaped value.
///
/// Config files are read as YAML 1.2: plain `on`, `off`, numeric-looking strings,
/// and underscored digits keep the meaning `serde_yaml` gave them.
pub(crate) fn from_str(input: &str) -> Result<Value, serde_saphyr::Error> {
    let mut options = serde_saphyr::Options::default();
    options.strict_booleans = true;
    options.leading_zero_numbers_as_strings = true;
    options.underscored_numbers_as_strings = true;
    options.with_snippet = false;
    serde_saphyr::from_str_with_options(input, options)
}

pub(crate) fn to_string<T>(value: &T) -> Result<String, serde_saphyr::SerializeError>
where
    T: serde::Serialize + ?Sized,
{
    serde_saphyr::to_string(&value)
}

pub(crate) fn error(message: impl ToString) -> serde_saphyr::Error {
    <serde_saphyr::Error as serde::de::Error>::custom(message.to_string())
}
