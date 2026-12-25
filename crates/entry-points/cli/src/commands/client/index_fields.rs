use crate::error::{Error, Result};
use schema::IndexedFieldDescription;

pub(super) fn parse(input: &str) -> Result<IndexedFieldDescription> {
    let invalid = |reason| Error::InvalidIndexField {
        field: input.into(),
        reason,
    };
    let mut parts = input.split(':');
    let name = parts.next().unwrap_or_default();
    let direction = parts.next();
    if parts.next().is_some() {
        return Err(invalid("invalid or malformed field description"));
    }
    let descending = match direction.map(str::to_uppercase).as_deref() {
        None | Some("ASC") => false,
        Some("DESC") => true,
        Some(_) => return Err(invalid("invalid order: expected ASC or DESC")),
    };
    super::validate_identifier(name)?;
    Ok(IndexedFieldDescription {
        name: name.into(),
        descending,
    })
}

#[cfg(test)]
#[path = "../../../tests/client/index_fields.rs"]
mod tests;
