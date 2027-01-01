//! A new index that repeats the definition of one the collection already
//! lists is refused, so a second copy never doubles every write's index
//! maintenance.

use schema::{CollectionVersion, IndexDescription, IndexKind, IndexedFieldDescription};

use crate::error::{Error, Result};
use crate::index::{fulltext_index_description, listing::is_hidden_relation_index};

/// Refuse an index named `name` (generated when empty) over `fields` of
/// `kind` when `version` lists an index with the same fields, directions and
/// kind. A given name that is already taken is left for the name check, which
/// reports it in Go's words.
///
/// `version` is the definition the creating transaction read and validates at
/// commit, so a duplicate committed concurrently re-runs this check.
///
/// Only an index creation request runs it (`DB::create_index`,
/// `DB::start_index` and their in-transaction form). `ensure_ordinary_index`
/// reconciles a stable name and keeps defining it beside an index of the same
/// definition, as an embedder's startup expects.
///
/// A backup restores an index that already exists (`restore`): it is refused
/// like a creation, compared by the definition the backup stored (`stored_kind`),
/// which is also what a restore stores. Two indexes are one definition when
/// their stored blocks are equal, so an older backup's legacy pair on one
/// field (`defra.index.vector.diskann.default-l-build`), once stored without
/// a DiskANN block and once spelling out `lBuild: 100`, restores in either
/// order and survives export and import, while two copies of one stored
/// definition (two block-less copies, two explicit-100 copies, or a target's
/// copy) are refused.
pub(crate) fn refuse_duplicate_index(
    version: &CollectionVersion,
    name: &str,
    fields: &[IndexedFieldDescription],
    kind: IndexKind,
    restore: bool,
) -> Result<()> {
    if !name.is_empty()
        && (version.indexes.iter().any(|index| index.name == name)
            || version
                .fulltext_indexes
                .iter()
                .any(|fulltext| crate::index::fulltext_index_name(&fulltext.field_name) == name))
    {
        return Ok(());
    }
    let kind = if restore {
        stored_kind(kind)
    } else {
        normalized_kind(kind)
    };
    let existing_name = version
        .indexes
        .iter()
        .find(|index| {
            index.fields == fields
                && !is_hidden_relation_index(version, index)
                && match restore {
                    true => {
                        IndexDescription::clone(index)
                            .normalized()
                            .kind
                            .map(stored_kind)
                            == Some(kind.clone())
                    }
                    false => {
                        IndexDescription::clone(index)
                            .normalized()
                            .kind
                            .map(existing_kind)
                            == Some(kind.clone())
                    }
                }
        })
        .map(|index| index.name.clone())
        .or_else(|| {
            let IndexKind::FullText(ref fulltext) = kind else {
                return None;
            };
            version
                .fulltext_indexes
                .iter()
                .find(|existing| existing.field_name == fulltext.field_name)
                .map(|existing| fulltext_index_description(existing).name)
        });
    if let Some(existing) = existing_name {
        return Err(Error::IndexDefinitionExists(existing));
    }
    if matches!(kind, IndexKind::Vector(_)) {
        if let Some(field) = fields.first() {
            if let Some(existing) = version.indexes.iter().find(|index| {
                index.is_vector()
                    && index
                        .fields
                        .first()
                        .is_some_and(|existing_field| existing_field.name == field.name)
                    && !is_hidden_relation_index(version, index)
            }) {
                return Err(Error::VectorIndexExists {
                    field: field.name.clone(),
                    existing: existing.name.clone(),
                });
            }
        }
    }
    Ok(())
}

/// An index that exists, as it runs: a DiskANN index stored without a block
/// runs with the `lBuild` it was built with, not today's default.
fn existing_kind(kind: IndexKind) -> IndexKind {
    match kind {
        IndexKind::Vector(vector) => IndexKind::Vector(vector.normalized().with_diskann_resolved()),
        other => other,
    }
}

/// An index as stored or restored, without filling in or resolving a DiskANN
/// block.
fn stored_kind(kind: IndexKind) -> IndexKind {
    match kind {
        IndexKind::Vector(vector) => IndexKind::Vector(vector.normalized()),
        ordered @ IndexKind::Ordered(_) => ordered,
        fulltext @ IndexKind::FullText(_) => fulltext,
    }
}

/// An index being created, as it will be stored.
fn normalized_kind(kind: IndexKind) -> IndexKind {
    match kind {
        IndexKind::Vector(vector) => IndexKind::Vector(vector.normalized().with_diskann_stored()),
        ordered @ IndexKind::Ordered(_) => ordered,
        fulltext @ IndexKind::FullText(_) => fulltext,
    }
}
