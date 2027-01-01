//! Blob bytes a rendered row defers until the rows are final.

use base64::Engine;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use rapidhash::RapidHashMap;
use regolith::sync::Lazy;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::fetcher::{BlobSource, DocFetcher};

/// A key user JSON cannot carry, so nobody can forge a placeholder.
pub(crate) static TOKEN: Lazy<String> = Lazy::new(|| {
    let mut bits = [0u8; 16];
    UnwrapErr(SysRng).fill_bytes(&mut bits);
    bits.iter().map(|byte| format!("{byte:02x}")).collect()
});

/// A deferred read of a Blob value's bytes from `start` to `end`.
struct Deferred {
    source: String,
    sealed: bool,
    start: u64,
    end: u64,
    field: String,
}

/// A deferred read of `source`'s bytes from `start` to `end`.
pub(crate) fn placeholder(
    source: &str,
    sealed: bool,
    start: u64,
    end: u64,
    field: &str,
) -> JsonValue {
    let mut inner = serde_json::Map::new();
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
        &deferred.source,
        deferred.sealed,
        from,
        to,
        &deferred.field,
    ))
}

/// How many bytes `value` stands for, when it is a placeholder.
pub(crate) fn deferred_len(value: &JsonValue) -> Option<u64> {
    let deferred = parse(value)?;
    Some(deferred.end.saturating_sub(deferred.start))
}

/// Replace every placeholder left in `row` with the base64 of its bytes.
pub(crate) async fn fill(
    row: &mut JsonValue,
    fetcher: &dyn DocFetcher,
    refusals: &mut Vec<QueryError>,
) {
    let mut answered: RapidHashMap<(String, bool, u64, u64), JsonValue> = RapidHashMap::default();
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
            deferred.source.clone(),
            deferred.sealed,
            deferred.start,
            deferred.end,
        );
        if let Some(answer) = answered.get(&key) {
            *value = answer.clone();
            continue;
        }
        match read_bytes(
            fetcher,
            &deferred.source,
            deferred.sealed,
            deferred.start,
            deferred.end,
            &deferred.field,
        )
        .await
        {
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
        source: inner.get("source")?.as_str()?.to_string(),
        sealed: inner.get("sealed")?.as_bool()?,
        start: inner.get("start")?.as_u64()?,
        end: inner.get("end")?.as_u64()?,
        field: inner.get("field")?.as_str()?.to_string(),
    })
}

async fn read_bytes(
    fetcher: &dyn DocFetcher,
    source: &str,
    sealed: bool,
    start: u64,
    end: u64,
    field: &str,
) -> Result<JsonValue> {
    let refused = |source: storage::Error| QueryError::BlobPieceRead {
        field: field.to_string(),
        source,
    };
    let source = if sealed {
        let seal = source
            .parse::<defra_core::SealRef>()
            .map_err(|error| refused(storage::Error::Other(error.to_string())))?;
        BlobSource::Sealed(seal)
    } else {
        let cid: cid::Cid = source
            .parse()
            .map_err(|error: cid::Error| refused(storage::Error::from(error)))?;
        let list = defra_core::ListRoot::from_cid(&cid).map_err(|_| {
            refused(storage::stores::piece_store::PieceStore::not_list_error(
                &cid,
            ))
        })?;
        BlobSource::Clear(list)
    };
    let bytes = fetcher
        .blob_bytes(source, start, end - start)
        .await
        .map_err(|error| match error {
            QueryError::Storage(source) => refused(source),
            error => error,
        })?;
    Ok(JsonValue::String(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placeholder_is_not_the_users_object() {
        let forged = serde_json::json!(
            {"other": {"source": "x", "sealed": false, "start": 0, "end": 1, "field": "f"}}
        );
        assert!(parse(&forged).is_none());
        let real = placeholder("root", false, 1, 2, "C.f");
        assert_eq!(
            parse(&real).map(|d| (d.source, d.sealed, d.start, d.end, d.field)),
            Some(("root".to_string(), false, 1, 2, "C.f".to_string()))
        );
    }

    #[test]
    fn a_slice_shifts_within_the_deferred_range() {
        let real = placeholder("root", true, 10, 20, "C.f");
        let sliced = slice_of(&real, 2, 5).unwrap();
        assert_eq!(
            parse(&sliced).map(|d| (d.source, d.sealed, d.start, d.end, d.field)),
            Some(("root".to_string(), true, 12, 15, "C.f".to_string()))
        );
        assert_eq!(deferred_len(&sliced), Some(3));
        assert_eq!(
            slice_of(&real, 10, 20),
            Some(JsonValue::String(String::new()))
        );
    }
}
