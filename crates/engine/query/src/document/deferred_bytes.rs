//! Blob bytes a rendered row defers until the rows are final.

use base64::Engine;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use rapidhash::RapidHashMap;
use regolith::sync::Lazy;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::fetcher::{
    BlobFetch, BlobFetched, BlobHeld, BlobMissing, BlobRequest, BlobSource, DocFetcher,
};
use crate::prepared::PreparedInputMemo;

/// A key user JSON cannot carry, so nobody can forge a placeholder.
pub(crate) static TOKEN: Lazy<String> = Lazy::new(|| {
    let mut bits = [0u8; 16];
    UnwrapErr(SysRng).fill_bytes(&mut bits);
    bits.iter().map(|byte| format!("{byte:02x}")).collect()
});

/// A question about a Blob value that waits until the rows are final.
struct Deferred {
    doc_id: String,
    source: String,
    sealed: bool,
    field: String,
    ask: Ask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Ask {
    Bytes { start: u64, end: u64 },
    Local,
}

/// A deferred read of `source`'s bytes from `start` to `end`.
pub(crate) fn placeholder(
    doc_id: &str,
    source: &str,
    sealed: bool,
    start: u64,
    end: u64,
    field: &str,
) -> JsonValue {
    let mut inner = serde_json::Map::new();
    inner.insert("doc".to_string(), JsonValue::String(doc_id.to_string()));
    inner.insert("source".to_string(), JsonValue::String(source.to_string()));
    inner.insert("sealed".to_string(), JsonValue::Bool(sealed));
    inner.insert("start".to_string(), JsonValue::Number(start.into()));
    inner.insert("end".to_string(), JsonValue::Number(end.into()));
    inner.insert("field".to_string(), JsonValue::String(field.to_string()));
    let mut outer = serde_json::Map::new();
    outer.insert(TOKEN.clone(), JsonValue::Object(inner));
    JsonValue::Object(outer)
}

/// A question about whether every piece of `source` is `doc_id`'s on this node.
pub(crate) fn local_placeholder(
    doc_id: &str,
    source: &str,
    sealed: bool,
    field: &str,
) -> JsonValue {
    let mut inner = serde_json::Map::new();
    inner.insert("doc".to_string(), JsonValue::String(doc_id.to_string()));
    inner.insert("source".to_string(), JsonValue::String(source.to_string()));
    inner.insert("sealed".to_string(), JsonValue::Bool(sealed));
    inner.insert("field".to_string(), JsonValue::String(field.to_string()));
    inner.insert("ask".to_string(), JsonValue::String("local".to_string()));
    let mut outer = serde_json::Map::new();
    outer.insert(TOKEN.clone(), JsonValue::Object(inner));
    JsonValue::Object(outer)
}

/// The locality question about the value `value` names, when it is a placeholder.
pub(crate) fn local_of(value: &JsonValue) -> Option<JsonValue> {
    let Deferred {
        doc_id,
        source,
        sealed,
        field,
        ..
    } = parse(value)?;
    Some(local_placeholder(&doc_id, &source, sealed, &field))
}

/// A placeholder over `[start, end)` of the value `placeholder` deferred.
pub(crate) fn slice_of(value: &JsonValue, start: u64, end: u64) -> Option<JsonValue> {
    let deferred = parse(value)?;
    let Ask::Bytes {
        start: base,
        end: limit,
    } = deferred.ask
    else {
        return None;
    };
    let from = base.saturating_add(start);
    let to = base.saturating_add(end).min(limit);
    if from >= to {
        return Some(JsonValue::String(String::new()));
    }
    Some(placeholder(
        &deferred.doc_id,
        &deferred.source,
        deferred.sealed,
        from,
        to,
        &deferred.field,
    ))
}

/// How many bytes `value` stands for, when it is a placeholder for bytes.
pub(crate) fn deferred_len(value: &JsonValue) -> Option<u64> {
    match parse(value)?.ask {
        Ask::Bytes { start, end } => Some(end.saturating_sub(start)),
        Ask::Local => None,
    }
}

/// Replace every placeholder left in `row` with the base64 of its bytes, or the
/// answer to its locality question.
pub(crate) async fn fill(
    row: &mut JsonValue,
    fetcher: &dyn DocFetcher,
    inputs: Option<&PreparedInputMemo>,
    refusals: &mut Vec<QueryError>,
) {
    let mut answered: RapidHashMap<(String, String, bool, Ask), JsonValue> =
        RapidHashMap::default();
    let mut stack = vec![row];
    while let Some(value) = stack.pop() {
        let Some(deferred) = parse(value) else {
            match value {
                JsonValue::Object(fields) => stack.extend(fields.values_mut()),
                JsonValue::Array(items) => stack.extend(items.iter_mut()),
                _ => {}
            }
            continue;
        };
        let key = (
            deferred.doc_id.clone(),
            deferred.source.clone(),
            deferred.sealed,
            deferred.ask,
        );
        if let Some(answer) = answered.get(&key) {
            *value = answer.clone();
            continue;
        }
        match answer(fetcher, &deferred, inputs).await {
            Ok(answer) => {
                answered.insert(key, answer.clone());
                *value = answer;
            }
            Err(error) => {
                refusals.push(error);
                *value = JsonValue::Null;
            }
        }
    }
}

fn parse(value: &JsonValue) -> Option<Deferred> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    let inner = obj.get(TOKEN.as_str())?.as_object()?;
    let ask = match inner.get("ask").and_then(JsonValue::as_str) {
        Some("local") => Ask::Local,
        Some(_) => return None,
        None => Ask::Bytes {
            start: inner.get("start")?.as_u64()?,
            end: inner.get("end")?.as_u64()?,
        },
    };
    Some(Deferred {
        doc_id: inner.get("doc")?.as_str()?.to_string(),
        source: inner.get("source")?.as_str()?.to_string(),
        sealed: inner.get("sealed")?.as_bool()?,
        field: inner.get("field")?.as_str()?.to_string(),
        ask,
    })
}

async fn answer(
    fetcher: &dyn DocFetcher,
    deferred: &Deferred,
    inputs: Option<&PreparedInputMemo>,
) -> Result<JsonValue> {
    let refused = |error: QueryError| match error {
        QueryError::Storage(source) => QueryError::BlobPieceRead {
            field: deferred.field.clone(),
            source,
        },
        error => error,
    };
    let source = BlobSource::parse(&deferred.source, deferred.sealed).map_err(refused)?;
    match deferred.ask {
        Ask::Local => fetcher
            .blob_local(&deferred.doc_id, &source)
            .await
            .map(JsonValue::Bool)
            .map_err(refused),
        Ask::Bytes { start, end } => {
            let request = BlobRequest {
                doc_id: deferred.doc_id.clone(),
                source,
                offset: start,
                len: end - start,
            };
            match fetcher.blob_bytes(&request).await.map_err(refused)? {
                BlobHeld::Here(bytes) => Ok(JsonValue::String(
                    base64::engine::general_purpose::STANDARD.encode(&bytes),
                )),
                BlobHeld::NotHere(missing) => {
                    Err(not_here(deferred, (start, end), missing, inputs))
                }
            }
        }
    }
}

/// The refusal for missing bytes, or the request for them when this attempt can
/// run again.
fn not_here(
    deferred: &Deferred,
    (start, end): (u64, u64),
    missing: BlobMissing,
    inputs: Option<&PreparedInputMemo>,
) -> QueryError {
    let refused = |version| QueryError::BlobNotLocal {
        field: deferred.field.clone(),
        version,
    };
    let Some(inputs) = inputs else {
        return refused(None);
    };
    let request = BlobFetch {
        doc_id: deferred.doc_id.clone(),
        field: deferred.field.clone(),
        source: deferred.source.clone(),
        sealed: deferred.sealed,
        offset: start,
        len: end - start,
        missing,
    }
    .request();
    let Some(answer) = inputs.get_or_want(&request) else {
        return QueryError::NeedsInput(request);
    };
    match serde_json::from_slice(&answer) {
        Ok(BlobFetched::Unavailable { version }) => refused(version),
        // Brought, and gone again before this attempt read it.
        Ok(BlobFetched::Here) => refused(None),
        Ok(BlobFetched::Failed(reason)) => QueryError::BlobPieceRead {
            field: deferred.field.clone(),
            source: storage::Error::Other(reason),
        },
        Err(error) => QueryError::execution(format!("invalid answer to a Blob fetch: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fields = (String, String, bool, String, Ask);

    fn fields(value: &JsonValue) -> Option<Fields> {
        parse(value).map(|d| (d.doc_id, d.source, d.sealed, d.field, d.ask))
    }

    #[test]
    fn a_placeholder_is_not_the_users_object() {
        let forged = serde_json::json!(
            {"other": {"doc": "d", "source": "x", "sealed": false, "start": 0, "end": 1, "field": "f"}}
        );
        assert!(parse(&forged).is_none());
        let real = placeholder("d", "root", false, 1, 2, "C.f");
        assert_eq!(
            fields(&real),
            Some((
                "d".to_string(),
                "root".to_string(),
                false,
                "C.f".to_string(),
                Ask::Bytes { start: 1, end: 2 },
            ))
        );
    }

    #[test]
    fn a_locality_placeholder_is_answered_by_no_slice() {
        let local = local_placeholder("d", "root", false, "C.f");
        assert!(slice_of(&local, 0, 1).is_none());
        assert_eq!(local_of(&local), Some(local.clone()));
        assert_eq!(parse(&local).map(|d| d.ask), Some(Ask::Local));
        let from_bytes = local_of(&placeholder("d", "root", true, 1, 2, "C.f")).unwrap();
        assert_eq!(from_bytes, local_placeholder("d", "root", true, "C.f"));
    }

    #[test]
    fn a_slice_shifts_within_the_deferred_range() {
        let real = placeholder("d", "root", true, 10, 20, "C.f");
        let sliced = slice_of(&real, 2, 5).unwrap();
        assert_eq!(
            fields(&sliced),
            Some((
                "d".to_string(),
                "root".to_string(),
                true,
                "C.f".to_string(),
                Ask::Bytes { start: 12, end: 15 },
            ))
        );
        assert_eq!(deferred_len(&sliced), Some(3));
        assert_eq!(
            slice_of(&real, 10, 20),
            Some(JsonValue::String(String::new()))
        );
    }
}
