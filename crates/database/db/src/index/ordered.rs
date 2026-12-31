//! Ordered keys name stored columns. Relation objects are projections, and
//! even a scalar ID on the reverse side is a lookup, not a nullable column.

use schema::{CollectionVersion, FieldDescription, FieldKind, IndexedFieldDescription, ScalarKind};

use crate::{Error, Result};

fn resolve_column<'schema>(
    fields: &'schema [FieldDescription],
    name: &str,
) -> Result<&'schema FieldDescription> {
    let field = fields
        .iter()
        .find(|field| field.name == name)
        .ok_or_else(|| {
            Error::Other(format!(
                "making a new index on a non-existing property. Field: {name}"
            ))
        })?;
    resolve_field(fields, field)
}

fn resolve_field<'schema>(
    fields: &'schema [FieldDescription],
    field: &'schema FieldDescription,
) -> Result<&'schema FieldDescription> {
    let name = &field.name;
    let unavailable = || {
        Error::Other(format!(
            "cannot index relation without a stored ID. Field: {name}"
        ))
    };
    if !field.kind.is_relation() {
        if field.is_secondary_relation() || (field.relation_name.is_some() && !id_metadata(field)) {
            return Err(unavailable());
        }
        return Ok(field);
    }
    let id = CollectionVersion::relation_id_field_name(name);
    let stored = fields
        .iter()
        .find(|candidate| candidate.name == id)
        .ok_or_else(|| Error::Other(document::Error::FieldNotExist(id).to_string()))?;
    if !local_object(field)
        || !stored.is_primary
        || field.relation_name != stored.relation_name
        || !id_metadata(stored)
    {
        return Err(unavailable());
    }
    Ok(stored)
}

fn id_metadata(field: &FieldDescription) -> bool {
    !field.id.is_empty() && matches!(field.kind, FieldKind::Scalar(ScalarKind::DocID))
}

/// Only a physical-side object is a legacy alias. An existing SDL definition
/// may name a list or reverse field; it was never a local foreign key.
pub(super) fn local_object(field: &FieldDescription) -> bool {
    field.is_primary && field.kind.is_relation() && !field.kind.is_array()
}

pub(super) fn resolve_local_object<'schema>(
    fields: &'schema [FieldDescription],
    field: &'schema FieldDescription,
) -> Result<&'schema FieldDescription> {
    if local_object(field) {
        resolve_field(fields, field)
    } else {
        Ok(field)
    }
}

/// Schema admission and legacy repair preserve non-local declarations.
/// New runtime requests instead validate *every* requested column.
pub(crate) fn resolve_declared_indexes(schema: &mut CollectionVersion) -> Result<()> {
    for index in &mut schema.indexes {
        if index.is_ordered() {
            resolve_declared_fields(&schema.fields, &mut index.fields)?;
        }
    }
    Ok(())
}

pub(super) fn resolve_declared_fields(
    fields: &[FieldDescription],
    columns: &mut [IndexedFieldDescription],
) -> Result<()> {
    for column in columns {
        if let Some(field) = fields.iter().find(|field| field.name == column.name) {
            let stored = resolve_local_object(fields, field)?;
            if stored.name != column.name {
                column.name.clone_from(&stored.name);
            }
        }
    }
    Ok(())
}

/// Change only names, retaining the order and direction of every column.
pub(crate) fn resolve_ordered_fields(
    fields: &[FieldDescription],
    columns: &mut [IndexedFieldDescription],
) -> Result<()> {
    for column in columns {
        let stored = resolve_column(fields, &column.name)?;
        if stored.name != column.name {
            column.name.clone_from(&stored.name);
        }
    }
    Ok(())
}
