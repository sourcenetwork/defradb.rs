//! Blob selections, settled against the schema. The parser sees only names, so it
//! takes any selection of `hash`, `size` and `bytes` for a Blob's members.

use schema::CollectionVersion;

use crate::mapper::{BlobMember, BlobSelection, Requestable, Select};
use crate::view_source::{Documents, SourceCollections};

pub(crate) fn is_blob_field(collection: &CollectionVersion, name: &str) -> bool {
    collection
        .field_by_name(name)
        .is_some_and(|field| field.kind.is_blob())
}

/// Whether the parser took any selection, at any depth, for a Blob's.
pub(crate) fn names_blob_members(fields: &[Requestable]) -> bool {
    fields.iter().any(|field| match field {
        Requestable::Blob(_) => true,
        Requestable::Select(nested) => names_blob_members(&nested.fields),
        _ => false,
    })
}

/// `select` with the related documents the parser took for Blobs made documents
/// again, or `None` when it took none.
pub(crate) fn settled<C>(
    select: &Select,
    collection: &CollectionVersion,
    collections: &C,
) -> Option<Select>
where
    C: SourceCollections + ?Sized,
{
    let documents = Documents::of(collection);
    if !has_mistaken(&select.fields, &documents, collections) {
        return None;
    }
    let mut settled = select.clone();
    settle(&mut settled.fields, &documents, collections);
    Some(settled)
}

fn has_mistaken<'c, C>(
    fields: &[Requestable],
    documents: &Documents<'c>,
    collections: &'c C,
) -> bool
where
    C: SourceCollections + ?Sized,
{
    fields.iter().any(|field| match field {
        Requestable::Blob(blob) => !documents.is_blob(&blob.field.name),
        Requestable::Select(nested) => documents
            .read_by(nested, collections)
            .is_some_and(|related| has_mistaken(&nested.fields, &related, collections)),
        _ => false,
    })
}

fn settle<'c, C>(fields: &mut [Requestable], documents: &Documents<'c>, collections: &'c C)
where
    C: SourceCollections + ?Sized,
{
    for field in fields {
        match field {
            Requestable::Blob(blob) if !documents.is_blob(&blob.field.name) => {
                *field = Requestable::Select(Box::new((**blob).clone().into_nested_select()));
            }
            Requestable::Select(nested) => {
                if let Some(related) = documents.read_by(nested, collections) {
                    settle(&mut nested.fields, &related, collections);
                }
            }
            _ => {}
        }
    }
}

fn reads_bytes(blob: &BlobSelection) -> bool {
    blob.bytes
        || blob.slice.is_some()
        || blob
            .named
            .iter()
            .any(|named| matches!(named.member, BlobMember::Bytes(_)))
}

/// Drops from a view's `source` the bytes of related documents and groups that
/// `asked`, the query of the view, does not select. A slice stays: it is checked.
pub(crate) fn leave_out_unasked_bytes(source: &mut [Requestable], asked: &[&Requestable]) {
    for requestable in source {
        let Requestable::Select(nested) = requestable else {
            continue;
        };
        let fields: Vec<&Requestable> = asked
            .iter()
            .filter_map(|asked| match asked {
                Requestable::Select(asked) if asked.field.name == nested.field.output_name() => {
                    Some(&asked.fields)
                }
                _ => None,
            })
            .flatten()
            .collect();
        for inner in &mut nested.fields {
            let Requestable::Blob(blob) = inner else {
                continue;
            };
            blob.bytes &= fields.iter().any(|field| {
                matches!(field, Requestable::Blob(asked)
                    if asked.field.name == blob.field.output_name()
                        && reads_bytes(asked))
            });
        }
        leave_out_unasked_bytes(&mut nested.fields, &fields);
    }
}
