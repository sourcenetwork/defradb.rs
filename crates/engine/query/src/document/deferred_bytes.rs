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
    BlobFetch, BlobFetched, BlobMissing, BlobReadError, BlobRequest, BlobSource, DocFetcher,
};
use crate::prepared::PreparedInputMemo;

/// A key user JSON cannot carry, so nobody can forge a placeholder.
pub(crate) static TOKEN: Lazy<String> = Lazy::new(|| {
    let mut bits = [0u8; 16];
    UnwrapErr(SysRng).fill_bytes(&mut bits);
    bits.iter().map(|byte| format!("{byte:02x}")).collect()
});

/// A deferred read of a Blob value's bytes from `start` to `end`.
struct Deferred {
    doc_id: String,
    source: String,
    sealed: bool,
    start: u64,
    end: u64,
    field: String,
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

/// A placeholder over `[start, end)` of the value `placeholder` deferred.
pub(crate) fn slice_of(value: &JsonValue, start: u64, end: u64) -> Option<JsonValue> {
    let deferred = parse(value)?;
    let from = deferred.start.saturating_add(start);
    let to = deferred.start.saturating_add(end).min(deferred.end);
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

/// Replace every placeholder left in `row` with the base64 of its bytes.
pub(crate) async fn fill(
    row: &mut JsonValue,
    fetcher: &dyn DocFetcher,
    inputs: Option<&PreparedInputMemo>,
    refusals: &mut Vec<QueryError>,
) {
    let mut answered: RapidHashMap<(String, String, bool, u64, u64), JsonValue> =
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
            deferred.start,
            deferred.end,
        );
        if let Some(answer) = answered.get(&key) {
            *value = answer.clone();
            continue;
        }
        match read_bytes(fetcher, &deferred, inputs).await {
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
    Some(Deferred {
        doc_id: inner.get("doc")?.as_str()?.to_string(),
        source: inner.get("source")?.as_str()?.to_string(),
        sealed: inner.get("sealed")?.as_bool()?,
        start: inner.get("start")?.as_u64()?,
        end: inner.get("end")?.as_u64()?,
        field: inner.get("field")?.as_str()?.to_string(),
    })
}

async fn read_bytes(
    fetcher: &dyn DocFetcher,
    deferred: &Deferred,
    inputs: Option<&PreparedInputMemo>,
) -> Result<JsonValue> {
    let refused = |source: storage::Error| QueryError::BlobPieceRead {
        field: deferred.field.clone(),
        source,
    };
    let source = BlobSource::parse(&deferred.source, deferred.sealed).map_err(refused)?;
    let request = BlobRequest {
        doc_id: deferred.doc_id.clone(),
        source,
        offset: deferred.start,
        len: deferred.end - deferred.start,
    };
    let bytes = fetcher
        .blob_bytes(&request)
        .await
        .map_err(|error| match error {
            BlobReadError::NotHere(missing) => not_here(deferred, missing, inputs),
            BlobReadError::Storage(source) => refused(source),
        })?;
    Ok(JsonValue::String(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

/// The refusal for missing bytes, or the request for them when this attempt can
/// run again.
fn not_here(
    deferred: &Deferred,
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
        offset: deferred.start,
        len: deferred.end - deferred.start,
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

    #[test]
    fn a_placeholder_is_not_the_users_object() {
        let forged = serde_json::json!(
            {"other": {"doc": "d", "source": "x", "sealed": false, "start": 0, "end": 1, "field": "f"}}
        );
        assert!(parse(&forged).is_none());
        let real = placeholder("d", "root", false, 1, 2, "C.f");
        assert_eq!(
            parse(&real).map(|d| (d.doc_id, d.source, d.sealed, d.start, d.end, d.field)),
            Some((
                "d".to_string(),
                "root".to_string(),
                false,
                1,
                2,
                "C.f".to_string()
            ))
        );
    }

    #[test]
    fn a_slice_shifts_within_the_deferred_range() {
        let real = placeholder("d", "root", true, 10, 20, "C.f");
        let sliced = slice_of(&real, 2, 5).unwrap();
        assert_eq!(
            parse(&sliced).map(|d| (d.doc_id, d.source, d.sealed, d.start, d.end, d.field)),
            Some((
                "d".to_string(),
                "root".to_string(),
                true,
                12,
                15,
                "C.f".to_string()
            ))
        );
        assert_eq!(
            slice_of(&real, 10, 20),
            Some(JsonValue::String(String::new()))
        );
    }
}
