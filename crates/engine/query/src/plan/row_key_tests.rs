use serde_json::json;

use super::*;

const ANN: &str = "bae-0b1c2d3e-0000-5000-8000-000000000001";
const BOB: &str = "bae-0b1c2d3e-0000-5000-8000-000000000002";

fn document(doc_id: &str) -> Doc {
    let mut doc = Doc::new(1);
    doc.set_doc_id(doc_id);
    doc
}

fn key(keys: &mut RowKeys, input: &Doc) -> RowKey {
    let group = keys.group_of(input).unwrap();
    keys.next_key(Some(group))
}

/// One document's outputs are one group, in the order they were written.
#[test]
fn outputs_of_one_document_are_numbered_together() {
    let mut keys = RowKeys::new(RowsBy::RootDocument);
    let ann = [
        key(&mut keys, &document(ANN)),
        key(&mut keys, &document(ANN)),
    ];
    let bob = key(&mut keys, &document(BOB));
    assert!(ann[0] < ann[1] && ann[1] < bob);
    assert_eq!(bob.index, 0);
}

/// A live Single view's rows sort by the grouping ID a stored one is read by.
#[test]
fn a_single_views_rows_sort_by_grouping_id() {
    let keys = RowKeys::new(RowsBy::SourceDocument);
    let doc = *ParsedDocId::from_string(ANN).unwrap().uuid().as_bytes();
    assert_eq!(
        keys.group_of(&document(ANN)).unwrap(),
        GroupKey::Source(doc).grouping_id().0
    );
}

/// A row read from another view stays in the group it has there.
#[test]
fn a_view_rows_group_carries_up() {
    let mut inner = RowKeys::new(RowsBy::SourceDocument);
    let mut row = Doc::new(1);
    row.set_row_key(key(&mut inner, &document(ANN)));
    let outer = RowKeys::new(RowsBy::RootDocument);
    assert_eq!(
        outer.group_of(&row).unwrap(),
        inner.group_of(&document(ANN)).unwrap()
    );
}

/// `["a,b"]` and `["a", "b"]` are two groups, as are null and `"null"`.
#[test]
fn group_values_are_not_joined_as_text() {
    let keys = RowKeys::new(RowsBy::Values(vec![0]));
    let group = |value| {
        let mut doc = Doc::new(1);
        doc.set(0, value);
        keys.group_of(&doc).unwrap()
    };
    assert_ne!(group(json!(["a,b"])), group(json!(["a", "b"])));
    assert_ne!(group(json!(null)), group(json!("null")));
}

#[test]
fn a_row_with_no_document_is_an_error() {
    let keys = RowKeys::new(RowsBy::SourceDocument);
    assert!(keys.group_of(&Doc::new(1)).is_err());
}
