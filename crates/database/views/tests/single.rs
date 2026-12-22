//! A Single view's build as view blocks: the fields it reads, its pages, and
//! the group versions it writes (`ViewMemberLeaf`, `ViewEncryptedSkip`,
//! `ViewBlockEncoding`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use cid::Cid;
use defra_core::view_block::{GroupHeader, ReadHeads, ViewItem};
use futures::executor::block_on;
use serde_json::{json, Value};
use views::single::{
    read_fields, single_pages, source_groups, MemberHeads, SourceGroup, SourceRead,
};

const DOC_A: &str = "bae-0b9ea74e-7d3d-5ab0-bc32-1b1f2a6b39f6";
const DOC_B: &str = "bae-7a6a4d7c-3e5c-5b8a-9a2f-0c1d2e3f4a5b";

fn stored(source: &str) -> Value {
    let wrapped = format!("query {{ {source} }}");
    let select = query::parse_query_with_limits(&wrapped, None, query::QueryLimits::default())
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let bytes = schema::query_select_json_bytes(&query::select_to_go_json(&select)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn cid(seed: u8) -> Cid {
    let digest = cid::multihash::Multihash::<64>::wrap(0x12, &[seed; 32]).unwrap();
    Cid::new_v1(0x71, digest)
}

fn heads(fields: &[(&str, u8)]) -> ReadHeads {
    ReadHeads {
        fields: fields
            .iter()
            .map(|(name, seed)| (name.to_string(), vec![cid(*seed)]))
            .collect(),
    }
}

fn group(doc_id: &str, read: ReadHeads, rows: &[Value]) -> SourceGroup {
    SourceGroup::new(
        doc_id.to_string(),
        read,
        rows.iter()
            .map(|row| serde_json::to_vec(row).unwrap())
            .collect(),
    )
    .unwrap()
}

#[test]
fn a_view_reads_the_fields_it_selects_and_filters_on() {
    let select = stored(
        r#"User(filter: {_or: [{age: {_gt: 3}}, {_not: {email: {_eq: "x"}}}]}) { name _docID }"#,
    );
    assert_eq!(read_fields(&select).unwrap(), ["age", "email", "name"]);
}

#[test]
fn a_page_never_splits_a_group() {
    let many: Vec<Value> = (0..200).map(|n| json!({ "n": n })).collect();
    let groups = vec![
        group(DOC_A, heads(&[]), &many),
        group(DOC_B, heads(&[]), &many),
    ];
    assert_eq!(single_pages(&groups), vec![0..1, 1..2]);
    assert_eq!(single_pages(&groups[..1]), vec![0..1]);
}

#[test]
fn a_first_version_is_a_root_and_its_items_name_its_header() {
    let view = cid(9);
    let group = group(
        DOC_A,
        heads(&[("name", 1)]),
        &[json!({"name": "a"}), json!({"name": "b"})],
    );
    let members = block_on(group.member_tree()).unwrap();
    assert_eq!(members.nodes.len(), 1, "one member, one leaf");
    assert_eq!(Some(members.nodes[0].0), members.root);
    let version = group.version(view, members.clone(), &[]).unwrap();
    assert_eq!(version.priority, 1);

    let (_, header_bytes) = version
        .blocks
        .iter()
        .find(|(cid, _)| *cid == version.header_cid)
        .unwrap();
    let header = GroupHeader::accept(header_bytes).unwrap();
    assert_eq!(header.parents, Vec::<Cid>::new());
    assert_eq!(header.count, 2);
    assert_eq!(header.root, members.root);
    assert_eq!(header.grouping_id().unwrap(), group.grouping_id());

    let items: Vec<ViewItem> = version
        .blocks
        .iter()
        .filter_map(|(_, bytes)| ViewItem::accept(bytes).ok())
        .collect();
    assert_eq!(items.len(), 2);
    assert!(items
        .iter()
        .all(|item| item.group == version.header_cid && item.view == view));
}

#[test]
fn the_same_sources_give_the_same_blocks() {
    let build = || {
        let group = group(
            DOC_A,
            heads(&[("name", 1), ("age", 2)]),
            &[json!({"name": "a"})],
        );
        let members = block_on(group.member_tree()).unwrap();
        group.version(cid(9), members, &[]).unwrap()
    };
    assert_eq!(build(), build());
}

#[test]
fn a_moved_read_head_changes_the_member_root() {
    let root = |seed| {
        let group = group(DOC_A, heads(&[("name", seed)]), &[json!({})]);
        block_on(group.member_tree()).unwrap().root
    };
    assert_ne!(root(1), root(2));
}

#[test]
fn a_later_version_follows_its_parents() {
    let group = group(DOC_A, heads(&[("name", 1)]), &[json!({})]);
    let members = block_on(group.member_tree()).unwrap();
    let version = group
        .version(cid(9), members, &[(cid(4), 3), (cid(3), 5)])
        .unwrap();
    assert_eq!(version.priority, 6);
    let (_, bytes) = version
        .blocks
        .iter()
        .find(|(cid, _)| *cid == version.header_cid)
        .unwrap();
    let header = GroupHeader::accept(bytes).unwrap();
    let mut parents = vec![cid(4), cid(3)];
    parents.sort_by_key(Cid::to_bytes);
    assert_eq!(header.parents, parents);
}

/// Reads heads from a fixed table; a document in `encrypted` is skipped.
struct Fixed {
    heads: BTreeMap<String, ReadHeads>,
    encrypted: Vec<String>,
}

#[async_trait]
impl MemberHeads for Fixed {
    async fn read(&self, doc_id: &str, _fields: &[String]) -> views::Result<SourceRead> {
        if self.encrypted.iter().any(|doc| doc == doc_id) {
            return Ok(SourceRead::Encrypted);
        }
        Ok(SourceRead::Heads(self.heads[doc_id].clone()))
    }
}

#[test]
fn an_encrypted_source_document_is_no_group() {
    let fixed = Fixed {
        heads: [(DOC_A.to_string(), heads(&[("name", 1)]))]
            .into_iter()
            .collect(),
        encrypted: vec![DOC_B.to_string()],
    };
    let outputs = vec![
        (DOC_A.to_string(), b"{\"n\":1}".to_vec()),
        (DOC_B.to_string(), b"{\"n\":2}".to_vec()),
        (DOC_A.to_string(), b"{\"n\":3}".to_vec()),
    ];
    let groups = block_on(source_groups(&fixed, &["name".to_string()], outputs)).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].doc_id, DOC_A);
    assert_eq!(
        groups[0].rows,
        vec![b"{\"n\":1}".to_vec(), b"{\"n\":3}".to_vec()]
    );
}
