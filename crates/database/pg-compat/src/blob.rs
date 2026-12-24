use std::borrow::Cow;

use base64::Engine;
use schema::ScalarKind;
use serde_json::Value;

use crate::error::PgCompatError;

pub(crate) fn is_blob(kind: &ScalarKind) -> bool {
    kind.base_kind() == ScalarKind::NillableBlob
}

/// The GraphQL selection for one column: a Blob field is an object, so it
/// asks for its `bytes` member and reads back as `\x` hex.
pub(crate) fn selection(name: &str, blob: bool) -> Cow<'_, str> {
    if blob {
        Cow::Owned(format!("{name} {{ bytes }}"))
    } else {
        Cow::Borrowed(name)
    }
}

/// The scalar Blob fields of a collection.
pub(crate) fn blob_fields(col: &schema::CollectionVersion) -> Vec<String> {
    col.fields
        .iter()
        .filter(|f| matches!(&f.kind, schema::FieldKind::Scalar(kind) if is_blob(kind)))
        .map(|f| f.name.clone())
        .collect()
}

/// Ask the last flat selection group for the `bytes` of each selected Blob.
pub(crate) fn select_bytes<'q>(graphql: &'q str, blobs: &[String]) -> Cow<'q, str> {
    let Some(open) = graphql.rfind('{') else {
        return Cow::Borrowed(graphql);
    };
    let Some(close_rel) = graphql[open + 1..].find('}') else {
        return Cow::Borrowed(graphql);
    };
    let close = open + 1 + close_rel;
    let group = &graphql[open + 1..close];
    let mut changed = false;
    let mut parts = Vec::new();
    for name in group.split_whitespace() {
        if blobs.iter().any(|b| b == name) {
            parts.push(format!("{name} {{ bytes }}"));
            changed = true;
        } else {
            parts.push(name.to_string());
        }
    }
    if !changed {
        return Cow::Borrowed(graphql);
    }
    let mut out = String::with_capacity(graphql.len() + parts.len() * 8);
    out.push_str(&graphql[..open + 1]);
    out.push(' ');
    out.push_str(&parts.join(" "));
    out.push(' ');
    out.push_str(&graphql[close..]);
    Cow::Owned(out)
}

/// Replace each Blob's `{bytes: base64}` with the `\x` hex text Postgres sends.
pub(crate) fn rows_to_bytea(docs: &mut [Value], blob_fields: &[String]) {
    for doc in docs {
        let Some(map) = doc.as_object_mut() else {
            continue;
        };
        for field in blob_fields {
            let Some(value) = map.get_mut(field) else {
                continue;
            };
            if let Some(bytes) = value
                .get("bytes")
                .and_then(Value::as_str)
                .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
            {
                *value = Value::String(hex_text(&bytes));
            }
        }
    }
}

pub(crate) fn hex_text(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 + bytes.len() * 2);
    text.push_str("\\x");
    text.push_str(&hex::encode(bytes));
    text
}

/// A bytea column's text as Postgres reads it: hex format, or escape format.
pub(crate) fn parse_bytea(text: &str) -> Result<Vec<u8>, PgCompatError> {
    let invalid = || {
        PgCompatError::UnsupportedSql(format!("invalid input syntax for type bytea: \"{text}\""))
    };
    if let Some(hex) = text.strip_prefix("\\x") {
        if hex.len() % 2 != 0 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        return hex::decode(hex).map_err(|_| invalid());
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        match chars.peek().copied() {
            Some('\\') => {
                chars.next();
                bytes.push(b'\\');
            }
            Some(first) if ('0'..='3').contains(&first) => {
                let mut value = 0u16;
                for _ in 0..3 {
                    let Some(digit) = chars.peek().and_then(|c| c.to_digit(8)) else {
                        return Err(invalid());
                    };
                    chars.next();
                    value = value * 8 + digit as u16;
                }
                bytes.push(value as u8);
            }
            Some(_) | None => return Err(invalid()),
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blob_kinds_are_recognised() {
        assert!(is_blob(&ScalarKind::NillableBlob));
        assert!(is_blob(&ScalarKind::Blob));
        assert!(!is_blob(&ScalarKind::NillableString));
    }

    #[test]
    fn selections_ask_blobs_for_bytes() {
        assert_eq!(selection("payload", true), "payload { bytes }");
        assert_eq!(selection("payload", false), "payload");
    }

    #[test]
    fn rows_convert_base64_to_hex() {
        let mut docs = vec![
            json!({"payload": {"bytes": "3q2+7w=="}}),
            json!({"payload": null}),
        ];
        rows_to_bytea(&mut docs, &["payload".to_string()]);
        assert_eq!(docs[0]["payload"], "\\xdeadbeef");
        assert!(docs[1]["payload"].is_null());
    }

    #[test]
    fn parse_hex_input() {
        assert_eq!(parse_bytea("\\xdeadbeef").unwrap(), b"\xde\xad\xbe\xef");
        assert_eq!(parse_bytea("\\x616263").unwrap(), b"abc");
        assert_eq!(parse_bytea("abc").unwrap(), b"abc");
        assert_eq!(parse_bytea("a\\\\b").unwrap(), b"a\\b");
        assert_eq!(parse_bytea("\\141\\142\\143").unwrap(), b"abc");
    }

    #[test]
    fn parse_bad_input() {
        assert!(matches!(
            parse_bytea("\\xdeadbee"),
            Err(PgCompatError::UnsupportedSql(message))
                if message.starts_with("invalid input syntax for type bytea:")
        ));
        assert!(parse_bytea("\\xzz").is_err());
        assert!(parse_bytea("a\\").is_err());
        assert!(parse_bytea("\\4").is_err());
        assert!(parse_bytea("\\12").is_err());
        assert!(parse_bytea("\\q").is_err());
        assert_eq!(parse_bytea("\\x").unwrap(), Vec::<u8>::new());
        assert_eq!(parse_bytea("\\000").unwrap(), vec![0]);
    }

    #[test]
    fn select_bytes_rewrites_only_the_last_group() {
        let blobs = vec!["payload".to_string()];
        assert_eq!(
            select_bytes(
                "query { Users(filter: {id: {_eq: \"a\"}}) { id payload } }",
                &blobs
            ),
            "query { Users(filter: {id: {_eq: \"a\"}}) { id payload { bytes } } }"
        );
        assert_eq!(
            select_bytes("query { Users { id } }", &blobs),
            "query { Users { id } }"
        );
    }
}
