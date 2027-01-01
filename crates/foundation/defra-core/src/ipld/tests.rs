//! Tests for IPLD conversions.

use std::collections::BTreeMap;
use std::str::FromStr;

use ipld_core::ipld::Ipld;

use super::traversal::{collect_block_links, extract_links, walk_ipld, IpldVisitor};
use crate::block::{
    Block, CollectionDefinitionDeltaPayload, CollectionDeltaPayload, CollectionSetDeltaPayload,
    CompositeDeltaPayload, CounterDeltaPayload, CrdtDelta, DAGLink, Encryption,
    FieldDefinitionDeltaPayload, ImmutableDeltaPayload, LwwDeltaPayload, Signature,
    SignatureHeader, SignatureType,
};

fn test_cid() -> cid::Cid {
    cid::Cid::from_str("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi").unwrap()
}

fn test_lww_delta() -> CrdtDelta {
    CrdtDelta::Lww(LwwDeltaPayload {
        field_name: "name".to_string(),
        priority: 1,
        collection_version_id: "schema1".to_string(),
        data: b"John".to_vec(),
    })
}

// ============================================================================
// Basic Roundtrip Tests
// ============================================================================

#[test]
fn test_block_ipld_roundtrip() {
    let block = Block::new(test_lww_delta(), vec![], vec![]);

    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    assert_eq!(block.delta.priority(), restored.delta.priority());
    if let (CrdtDelta::Lww(orig), CrdtDelta::Lww(rest)) = (&block.delta, &restored.delta) {
        assert_eq!(orig.field_name, rest.field_name);
        assert_eq!(orig.data, rest.data);
    }
}

/// The statement that a document has no owner goes through IPLD as the one
/// entry `noOwner: true`, is absent from a block that does not make it, and
/// is refused in any other form.
#[test]
fn test_block_no_owner_statement_ipld_roundtrip() {
    let plain = Block::new(test_lww_delta(), vec![], vec![]);
    let Ipld::Map(entries) = Ipld::try_from(&plain).unwrap() else {
        panic!("a block is a map");
    };
    assert!(!entries.contains_key("noOwner"));

    let mut stated = plain.clone();
    stated.no_owner = true;
    let ipld = Ipld::try_from(&stated).unwrap();
    let Ipld::Map(mut entries) = ipld.clone() else {
        panic!("a block is a map");
    };
    assert_eq!(entries.get("noOwner"), Some(&Ipld::Bool(true)));
    assert_eq!(Block::try_from(&ipld).unwrap(), stated);

    entries.insert("noOwner".to_string(), Ipld::Bool(false));
    assert!(Block::try_from(&Ipld::Map(entries)).is_err());
}

#[test]
fn test_block_with_heads_ipld_roundtrip() {
    let head = test_cid();
    let block = Block::new(test_lww_delta(), vec![head], vec![]);

    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    assert!(restored.heads.is_some());
    assert_eq!(restored.heads.unwrap().len(), 1);
}

#[test]
fn test_block_with_links_ipld_roundtrip() {
    let link = DAGLink::new("field", test_cid());
    let block = Block::new(test_lww_delta(), vec![], vec![link]);

    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    assert!(restored.links.is_some());
    let links = restored.links.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].name, "field");
}

#[test]
fn test_counter_delta_ipld_roundtrip() {
    let delta = CrdtDelta::Counter(CounterDeltaPayload {
        field_name: "count".to_string(),
        priority: 5,
        nonce: -42,
        collection_version_id: "v1".to_string(),
        data: vec![1, 2, 3],
    });

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::Counter(c) = &restored.delta {
        assert_eq!(c.nonce, -42);
        assert_eq!(c.priority, 5);
    } else {
        panic!("Expected Counter delta");
    }
}

#[test]
fn test_composite_delta_ipld_roundtrip() {
    let delta = CrdtDelta::Composite(CompositeDeltaPayload {
        collection_version_id: "v1".to_string(),
        priority: 10,
        status: 2,
    });

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::Composite(c) = &restored.delta {
        assert_eq!(c.status, 2);
        assert_eq!(c.priority, 10);
    } else {
        panic!("Expected Composite delta");
    }
}

#[test]
fn test_immutable_delta_roundtrips_through_ipld_and_dag_cbor() {
    let delta = CrdtDelta::Immutable(ImmutableDeltaPayload {
        priority: 1,
        collection_version_id: "v1".to_string(),
        fields: BTreeMap::from([
            ("author".to_string(), serde_bytes::ByteBuf::from(vec![1, 2])),
            ("kind".to_string(), serde_bytes::ByteBuf::from(vec![3])),
        ]),
    });
    let block = Block::new(delta, vec![], vec![]);

    let ipld = Ipld::try_from(&block).unwrap();
    assert_eq!(Block::try_from(&ipld).unwrap().delta, block.delta);

    let bytes = block.to_dag_cbor().unwrap();
    assert_eq!(Block::from_dag_cbor(&bytes).unwrap().delta, block.delta);
    assert_eq!(block.delta.collection_version_id(), Some("v1"));
}

#[test]
fn test_collection_delta_ipld_roundtrip() {
    let delta = CrdtDelta::Collection(CollectionDeltaPayload {
        collection_version_id: "v2".to_string(),
        priority: 3,
    });

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::Collection(c) = &restored.delta {
        assert_eq!(c.priority, 3);
        assert_eq!(c.collection_version_id, "v2");
    } else {
        panic!("Expected Collection delta");
    }
}

// ============================================================================
// FieldDefinition/CollectionDefinition Roundtrip Tests (NEW)
// ============================================================================

#[test]
fn test_field_definition_delta_ipld_roundtrip_minimal() {
    let delta = CrdtDelta::FieldDefinition(FieldDefinitionDeltaPayload::new(1));

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::FieldDefinition(fd) = &restored.delta {
        assert_eq!(fd.priority, 1);
        assert!(fd.name.is_none());
        assert!(fd.crdt.is_none());
        assert!(fd.scalar_kind.is_none());
        assert!(fd.collection_id.is_none());
        assert!(fd.relative_id.is_none());
    } else {
        panic!("Expected FieldDefinition delta");
    }
}

#[test]
fn test_field_definition_delta_ipld_roundtrip_full() {
    let delta = CrdtDelta::FieldDefinition(
        FieldDefinitionDeltaPayload::new(42)
            .with_name("age")
            .with_crdt(1)
            .with_scalar_kind(3),
    );

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::FieldDefinition(fd) = &restored.delta {
        assert_eq!(fd.priority, 42);
        assert_eq!(fd.name, Some("age".to_string()));
        assert_eq!(fd.crdt, Some(1));
        assert_eq!(fd.scalar_kind, Some(3));
        assert!(fd.collection_id.is_none());
        assert!(fd.relative_id.is_none());
    } else {
        panic!("Expected FieldDefinition delta");
    }
}

#[test]
fn test_field_definition_delta_ipld_roundtrip_with_relation() {
    let delta = CrdtDelta::FieldDefinition(
        FieldDefinitionDeltaPayload::new(5)
            .with_name("author")
            .with_crdt(2)
            .with_collection_id("bafkreiusers123"),
    );

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::FieldDefinition(fd) = &restored.delta {
        assert_eq!(fd.priority, 5);
        assert_eq!(fd.name, Some("author".to_string()));
        assert_eq!(fd.crdt, Some(2));
        assert_eq!(fd.collection_id, Some("bafkreiusers123".to_string()));
        assert!(fd.scalar_kind.is_none());
        assert!(fd.relative_id.is_none());
    } else {
        panic!("Expected FieldDefinition delta");
    }
}

#[test]
fn test_field_definition_delta_ipld_roundtrip_with_relative_id() {
    let delta = CrdtDelta::FieldDefinition(
        FieldDefinitionDeltaPayload::new(10)
            .with_name("parent")
            .with_crdt(2)
            .with_relative_id(-1),
    );

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::FieldDefinition(fd) = &restored.delta {
        assert_eq!(fd.priority, 10);
        assert_eq!(fd.name, Some("parent".to_string()));
        assert_eq!(fd.crdt, Some(2));
        assert_eq!(fd.relative_id, Some(-1));
        assert!(fd.scalar_kind.is_none());
        assert!(fd.collection_id.is_none());
    } else {
        panic!("Expected FieldDefinition delta");
    }
}

#[test]
fn test_collection_definition_delta_ipld_roundtrip_minimal() {
    let delta = CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(1)));

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::CollectionDefinition(cd) = &restored.delta {
        assert_eq!(cd.priority, 1);
        assert!(cd.name.is_none());
    } else {
        panic!("Expected CollectionDefinition delta");
    }
}

#[test]
fn test_collection_definition_delta_ipld_roundtrip_with_name() {
    let delta = CrdtDelta::CollectionDefinition(Box::new(
        CollectionDefinitionDeltaPayload::new(1).with_name("users"),
    ));

    let block = Block::new(delta, vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    if let CrdtDelta::CollectionDefinition(cd) = &restored.delta {
        assert_eq!(cd.priority, 1);
        assert_eq!(cd.name, Some("users".to_string()));
    } else {
        panic!("Expected CollectionDefinition delta");
    }
}

// ============================================================================
// Error Path Tests (NEW)
// ============================================================================

#[test]
fn test_block_from_ipld_not_map_fails() {
    let ipld = Ipld::String("not a map".to_string());
    let result = Block::try_from(&ipld);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Expected IPLD map"));
}

#[test]
fn test_block_from_ipld_missing_delta_fails() {
    let ipld = Ipld::Map(BTreeMap::new());
    let result = Block::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Missing 'delta'"));
}

#[test]
fn test_crdt_delta_from_ipld_unknown_type_fails() {
    let mut map = BTreeMap::new();
    map.insert("unknownDelta".to_string(), Ipld::Map(BTreeMap::new()));
    let ipld = Ipld::Map(map);
    let result = CrdtDelta::try_from(&ipld);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Unknown CRDT delta"));
}

#[test]
fn test_lww_payload_from_ipld_missing_field_fails() {
    let map = BTreeMap::new();
    // Missing fieldName, priority, schemaVersionID, data
    let ipld = Ipld::Map(map);
    let result = LwwDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Missing field"));
}

#[test]
fn test_lww_payload_from_ipld_wrong_type_fails() {
    let mut map = BTreeMap::new();
    map.insert("fieldName".to_string(), Ipld::String("name".to_string()));
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    map.insert(
        "data".to_string(),
        Ipld::String("should be bytes".to_string()),
    );
    let ipld = Ipld::Map(map);
    let result = LwwDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("expected Bytes"));
}

#[test]
fn test_parse_u64_out_of_range_fails() {
    let mut map = BTreeMap::new();
    map.insert("priority".to_string(), Ipld::Integer(-1));
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    let ipld = Ipld::Map(map);
    let result = CollectionDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("out of u64 range"));
}

#[test]
fn test_parse_u8_out_of_range_fails() {
    let mut map = BTreeMap::new();
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("status".to_string(), Ipld::Integer(300)); // out of u8 range
    let ipld = Ipld::Map(map);
    let result = CompositeDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("out of u8 range"));
}

#[test]
fn test_composite_status_zero_fails() {
    let mut map = BTreeMap::new();
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("status".to_string(), Ipld::Integer(0));
    let ipld = Ipld::Map(map);

    let result = CompositeDeltaPayload::try_from(&ipld);

    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("invalid document status: 0"));
}

#[test]
fn test_composite_status_missing_fails() {
    let mut map = BTreeMap::new();
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    map.insert("priority".to_string(), Ipld::Integer(1));
    let ipld = Ipld::Map(map);

    let result = CompositeDeltaPayload::try_from(&ipld);

    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Missing field 'status'"));
}

#[test]
fn test_field_definition_optional_field_wrong_type_fails() {
    let mut map = BTreeMap::new();
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("name".to_string(), Ipld::Integer(123)); // should be String
    let ipld = Ipld::Map(map);
    let result = FieldDefinitionDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("expected String"));
}

#[test]
fn test_field_definition_optional_u8_overflow_fails() {
    let mut map = BTreeMap::new();
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("crdt".to_string(), Ipld::Integer(256)); // out of u8 range
    let ipld = Ipld::Map(map);
    let result = FieldDefinitionDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("out of u8 range"));
}

#[test]
fn test_field_definition_optional_i32_overflow_fails() {
    let mut map = BTreeMap::new();
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("relativeID".to_string(), Ipld::Integer(i64::MAX as i128)); // out of i32 range
    let ipld = Ipld::Map(map);
    let result = FieldDefinitionDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("out of i32 range"));
}

#[test]
fn test_dag_link_missing_link_fails() {
    let mut map = BTreeMap::new();
    map.insert("name".to_string(), Ipld::String("field".to_string()));
    // missing "link"
    let ipld = Ipld::Map(map);
    let result = DAGLink::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Missing 'link'"));
}

#[test]
fn test_signature_header_unknown_type_fails() {
    let mut map = BTreeMap::new();
    map.insert("type".to_string(), Ipld::String("UnknownAlgo".to_string()));
    map.insert("identity".to_string(), Ipld::Bytes(b"key".to_vec()));
    let ipld = Ipld::Map(map);
    let result = SignatureHeader::try_from(&ipld);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Unknown signature type"));
}

// ============================================================================
// Encryption/Signature Roundtrip Tests
// ============================================================================

#[test]
fn test_encryption_ipld_roundtrip() {
    let enc = Encryption::new(b"key123".to_vec());

    let ipld = Ipld::from(&enc);
    let restored = Encryption::try_from(&ipld).unwrap();

    assert_eq!(enc.key, restored.key);
}

#[test]
fn test_signature_ipld_roundtrip() {
    let sig = Signature::new(
        SignatureHeader::new(SignatureType::EdDSA, b"pubkey".to_vec()),
        b"signature".to_vec(),
    );

    let ipld = Ipld::from(&sig);
    let restored = Signature::try_from(&ipld).unwrap();

    assert_eq!(sig.header.sig_type, restored.header.sig_type);
    assert_eq!(sig.header.identity, restored.header.identity);
    assert_eq!(sig.value, restored.value);
}

// ============================================================================
// Link Traversal Tests
// ============================================================================

#[test]
fn test_extract_links() {
    let head = test_cid();
    let link_cid =
        cid::Cid::from_str("bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy").unwrap();
    let link = DAGLink::new("field", link_cid);

    let block = Block::new(test_lww_delta(), vec![head], vec![link]);
    let ipld = Ipld::try_from(&block).unwrap();

    let links = extract_links(&ipld).unwrap();
    assert_eq!(links.len(), 2);
}

#[test]
fn test_extract_links_empty_structures() {
    let block = Block::new(test_lww_delta(), vec![], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();
    let links = extract_links(&ipld).unwrap();
    assert!(links.is_empty());
}

#[test]
fn test_extract_links_handles_deeply_nested_lists_iteratively() {
    let link = test_cid();
    let mut ipld = Ipld::Link(link);
    for _ in 0..10_000 {
        ipld = Ipld::List(vec![ipld]);
    }

    let links = extract_links(&ipld).unwrap();
    assert_eq!(links, vec![test_cid()]);
    std::mem::forget(ipld);
}

#[test]
fn test_collect_block_links() {
    let head = test_cid();
    let link = DAGLink::new("field", test_cid());
    let block = Block::new(test_lww_delta(), vec![head], vec![link.clone()]);

    let links = collect_block_links(&block).unwrap();
    assert_eq!(links.len(), 2);
}

struct LinkCollector {
    links: Vec<cid::Cid>,
}

impl IpldVisitor for LinkCollector {
    fn visit(&mut self, _ipld: &Ipld) -> bool {
        true
    }

    fn visit_link(&mut self, cid: &cid::Cid) {
        self.links.push(*cid);
    }
}

#[test]
fn test_walk_ipld_visitor() {
    let head = test_cid();
    let block = Block::new(test_lww_delta(), vec![head], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();

    let mut collector = LinkCollector { links: Vec::new() };
    walk_ipld(&ipld, &mut collector).unwrap();

    assert_eq!(collector.links.len(), 1);
    assert_eq!(collector.links[0], head);
}

#[test]
fn test_walk_ipld_visitor_stops_traversal() {
    struct StopVisitor {
        count: usize,
    }
    impl IpldVisitor for StopVisitor {
        fn visit(&mut self, _ipld: &Ipld) -> bool {
            self.count += 1;
            // Stop after first visit
            false
        }
    }

    let block = Block::new(test_lww_delta(), vec![test_cid()], vec![]);
    let ipld = Ipld::try_from(&block).unwrap();

    let mut visitor = StopVisitor { count: 0 };
    walk_ipld(&ipld, &mut visitor).unwrap();

    // Should only visit the root Map
    assert_eq!(visitor.count, 1);
}

#[test]
fn test_walk_ipld_handles_deeply_nested_lists_iteratively() {
    struct CountVisitor {
        visits: usize,
        links: usize,
    }

    impl IpldVisitor for CountVisitor {
        fn visit(&mut self, _ipld: &Ipld) -> bool {
            self.visits += 1;
            true
        }

        fn visit_link(&mut self, _cid: &cid::Cid) {
            self.links += 1;
        }
    }

    let mut ipld = Ipld::Link(test_cid());
    for _ in 0..10_000 {
        ipld = Ipld::List(vec![ipld]);
    }

    let mut visitor = CountVisitor {
        visits: 0,
        links: 0,
    };
    walk_ipld(&ipld, &mut visitor).unwrap();

    assert_eq!(visitor.links, 1);
    assert_eq!(visitor.visits, 10_001);
    std::mem::forget(ipld);
}

// ============================================================================
// is_definition and doc_id Tests (NEW)
// ============================================================================

#[test]
fn test_crdt_delta_is_definition() {
    let lww = CrdtDelta::Lww(LwwDeltaPayload {
        field_name: "f".to_string(),
        priority: 1,
        collection_version_id: "v1".to_string(),
        data: vec![],
    });
    assert!(!lww.is_definition());

    let counter = CrdtDelta::Counter(CounterDeltaPayload {
        field_name: "f".to_string(),
        priority: 1,
        nonce: 0,
        collection_version_id: "v1".to_string(),
        data: vec![],
    });
    assert!(!counter.is_definition());

    let field_def = CrdtDelta::FieldDefinition(FieldDefinitionDeltaPayload::new(1));
    assert!(field_def.is_definition());

    let col_def =
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(1)));
    assert!(col_def.is_definition());

    // CollectionSet is NOT a definition (matches Go's IsDefinition). It has no
    // collection-version id and is never served over P2P — circular-relation
    // groups converge by local reconstruction, so the serve whitelist must
    // exclude it.
    let col_set = CrdtDelta::CollectionSet(CollectionSetDeltaPayload::new(1));
    assert!(!col_set.is_definition());
}

// ============================================================================
// Additional Edge Case Tests
// ============================================================================

#[test]
fn test_counter_delta_nonce_i64_overflow_fails() {
    let mut map = BTreeMap::new();
    map.insert("fieldName".to_string(), Ipld::String("count".to_string()));
    map.insert("priority".to_string(), Ipld::Integer(1));
    map.insert("nonce".to_string(), Ipld::Integer(i128::MAX)); // out of i64 range
    map.insert(
        "schemaVersionID".to_string(),
        Ipld::String("v1".to_string()),
    );
    map.insert("data".to_string(), Ipld::Bytes(vec![]));
    let ipld = Ipld::Map(map);
    let result = CounterDeltaPayload::try_from(&ipld);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("out of i64 range"));
}

#[test]
fn test_dag_link_missing_name_fails() {
    let mut map = BTreeMap::new();
    map.insert("link".to_string(), Ipld::Link(test_cid()));
    // missing "name"
    let ipld = Ipld::Map(map);
    let result = DAGLink::try_from(&ipld);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Missing field 'name'"));
}

#[test]
fn test_block_with_encryption_and_signature_ipld_roundtrip() {
    let enc_cid =
        cid::Cid::from_str("bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy").unwrap();
    let sig_cid =
        cid::Cid::from_str("bafkreidgvpkjawlxz6sffxzwgooowe5zt6dcz3rfz4j6mmzclvggsluaby").unwrap();

    let block = Block::new_with_options(
        test_lww_delta(),
        vec![test_cid()],
        vec![],
        Some(enc_cid),
        Some(sig_cid),
    );

    let ipld = Ipld::try_from(&block).unwrap();
    let restored = Block::try_from(&ipld).unwrap();

    assert_eq!(block.encryption, restored.encryption);
    assert_eq!(block.signature, restored.signature);
}

/// An ungoverned definition delta must serialise to exactly the bytes it did
/// before the governance field existed, so its CID is unchanged.
#[test]
fn an_absent_governance_root_is_not_serialised() {
    let delta = CollectionDefinitionDeltaPayload::new(1).with_name("Agent");
    assert_eq!(delta.governance_root, None);

    let bytes = serde_ipld_dagcbor::to_vec(&delta).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("governance"), "{text:?}");

    let ipld = Ipld::try_from(&delta).unwrap();
    let Ipld::Map(map) = &ipld else {
        panic!("expected a map");
    };
    assert!(!map.contains_key("governance"));
}

/// The root survives both codec paths: the serde one the CID is taken over,
/// and the hand-written IPLD one the p2p decode uses.
#[test]
fn a_governance_root_round_trips_through_both_codecs() {
    let delta = CollectionDefinitionDeltaPayload::new(1)
        .with_name("Agent")
        .with_governance_root("EIaZ9-root-inception-digest");

    let bytes = serde_ipld_dagcbor::to_vec(&delta).unwrap();
    let decoded: CollectionDefinitionDeltaPayload = serde_ipld_dagcbor::from_slice(&bytes).unwrap();
    assert_eq!(decoded, delta);

    let ipld = Ipld::try_from(&delta).unwrap();
    let restored = CollectionDefinitionDeltaPayload::try_from(&ipld).unwrap();
    assert_eq!(restored, delta);
}

/// Two definitions alike but for their root must not share a CID; that is the
/// whole point of putting the root in the identity.
#[test]
fn a_governance_root_changes_the_delta_bytes() {
    let bare = CollectionDefinitionDeltaPayload::new(1).with_name("Agent");
    let governed = bare.clone().with_governance_root("root-a");
    let other = bare.clone().with_governance_root("root-b");

    let encode =
        |delta: &CollectionDefinitionDeltaPayload| serde_ipld_dagcbor::to_vec(delta).unwrap();
    assert_ne!(encode(&bare), encode(&governed));
    assert_ne!(encode(&governed), encode(&other));
}

/// Both commitment flags refuse a wrong-typed value rather than reading it as
/// false. The serde codec rejects the same bytes, so a lenient reading here
/// would let the two decoders disagree about whether a peer's field is
/// immutable or its collection branchable.
#[test]
fn a_wrong_typed_commitment_flag_is_refused() {
    let mut collection = BTreeMap::new();
    collection.insert("priority".to_string(), Ipld::Integer(1));
    collection.insert("branchable".to_string(), Ipld::String("yes".to_string()));
    assert!(CollectionDefinitionDeltaPayload::try_from(&Ipld::Map(collection)).is_err());

    let mut field = BTreeMap::new();
    field.insert("priority".to_string(), Ipld::Integer(1));
    field.insert("immutable".to_string(), Ipld::Integer(1));
    assert!(FieldDefinitionDeltaPayload::try_from(&Ipld::Map(field)).is_err());
}

/// An explicit false is a valid encoding of the default and still decodes.
#[test]
fn an_explicit_false_commitment_flag_decodes() {
    let mut collection = BTreeMap::new();
    collection.insert("priority".to_string(), Ipld::Integer(1));
    collection.insert("branchable".to_string(), Ipld::Bool(false));
    let decoded = CollectionDefinitionDeltaPayload::try_from(&Ipld::Map(collection)).unwrap();
    assert!(!decoded.is_branchable);
}

fn chunked_delta() -> CollectionDefinitionDeltaPayload {
    CollectionDefinitionDeltaPayload::new(1)
        .with_name("Article")
        .with_chunked_fields(vec![crate::ChunkedFieldDelta {
            field: "body".to_string(),
            max_chars: 64,
            overlap: 1,
            splitter_version: crate::DEFAULT_SPLITTER_VERSION,
            cutter: crate::DEFAULT_CUTTER.to_string(),
            store: crate::DEFAULT_STORE,
        }])
}

/// The `@chunk` settings survive both codecs, and both write the same bytes,
/// so the CID a peer computes matches the author's.
#[test]
fn chunk_settings_round_trip_through_both_codecs() {
    let generated = CollectionDefinitionDeltaPayload::new(1)
        .with_name("Article__body_chunk")
        .with_chunk_of(crate::ChunkOfDelta {
            collection: "Article".to_string(),
            field: "body".to_string(),
        });
    let mut versioned = chunked_delta();
    versioned.chunked_fields[0].splitter_version = crate::DEFAULT_SPLITTER_VERSION + 1;
    for delta in [chunked_delta(), generated, versioned] {
        let bytes = serde_ipld_dagcbor::to_vec(&delta).unwrap();
        let decoded: CollectionDefinitionDeltaPayload =
            serde_ipld_dagcbor::from_slice(&bytes).unwrap();
        assert_eq!(decoded, delta);

        let ipld = Ipld::try_from(&delta).unwrap();
        assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), bytes);
        let restored = CollectionDefinitionDeltaPayload::try_from(&ipld).unwrap();
        assert_eq!(restored, delta);
    }
}

#[test]
fn chunk_settings_change_the_delta_bytes() {
    let encode =
        |delta: &CollectionDefinitionDeltaPayload| serde_ipld_dagcbor::to_vec(delta).unwrap();
    let bare = CollectionDefinitionDeltaPayload::new(1).with_name("Article");
    let mut wider = chunked_delta();
    wider.chunked_fields[0].max_chars = 1600;
    assert_ne!(encode(&bare), encode(&chunked_delta()));
    assert_ne!(encode(&chunked_delta()), encode(&wider));
}

/// The delta of a field on the default splitter is byte for byte the one made
/// before the version existed, so its CID and the collection's IDs stay the same.
#[test]
fn the_default_splitter_version_leaves_the_delta_bytes_unchanged() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    let mut before = BTreeMap::new();
    before.insert("priority".to_string(), Ipld::Integer(1));
    before.insert("name".to_string(), Ipld::String("Article".to_string()));
    before.insert("chunked".to_string(), Ipld::List(vec![Ipld::Map(setting)]));
    let before = serde_ipld_dagcbor::to_vec(&Ipld::Map(before)).unwrap();

    let delta = chunked_delta();
    assert_eq!(
        delta.chunked_fields[0].splitter_version,
        crate::DEFAULT_SPLITTER_VERSION
    );
    assert_eq!(serde_ipld_dagcbor::to_vec(&delta).unwrap(), before);
    let ipld = Ipld::try_from(&delta).unwrap();
    assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), before);
    let decoded: CollectionDefinitionDeltaPayload =
        serde_ipld_dagcbor::from_slice(&before).unwrap();
    assert_eq!(decoded, delta);
}

#[test]
fn the_splitter_version_changes_the_delta_bytes() {
    let mut versioned = chunked_delta();
    versioned.chunked_fields[0].splitter_version = crate::DEFAULT_SPLITTER_VERSION + 1;
    let encode =
        |delta: &CollectionDefinitionDeltaPayload| serde_ipld_dagcbor::to_vec(delta).unwrap();
    assert_ne!(encode(&chunked_delta()), encode(&versioned));
}

/// An explicit default is a valid encoding and still decodes.
#[test]
fn an_explicit_default_splitter_version_decodes() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    setting.insert(
        "splitterVersion".to_string(),
        Ipld::Integer(crate::DEFAULT_SPLITTER_VERSION.into()),
    );
    let decoded = crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting.clone())).unwrap();
    assert_eq!(decoded, chunked_delta().chunked_fields[0]);
    setting.insert("splitterVersion".to_string(), Ipld::String("1".to_string()));
    assert!(crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting)).is_err());
}

/// The delta of a field on the default cutter is byte for byte the one made
/// before cutters existed, so its CID and the collection's IDs stay the same.
#[test]
fn the_default_cutter_leaves_the_delta_bytes_unchanged() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    let mut before = BTreeMap::new();
    before.insert("priority".to_string(), Ipld::Integer(1));
    before.insert("name".to_string(), Ipld::String("Article".to_string()));
    before.insert("chunked".to_string(), Ipld::List(vec![Ipld::Map(setting)]));
    let before = serde_ipld_dagcbor::to_vec(&Ipld::Map(before)).unwrap();

    let delta = chunked_delta();
    assert_eq!(delta.chunked_fields[0].cutter, crate::DEFAULT_CUTTER);
    assert_eq!(serde_ipld_dagcbor::to_vec(&delta).unwrap(), before);
    let ipld = Ipld::try_from(&delta).unwrap();
    assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), before);
    let decoded: CollectionDefinitionDeltaPayload =
        serde_ipld_dagcbor::from_slice(&before).unwrap();
    assert_eq!(decoded, delta);
}

#[test]
fn the_cutter_changes_the_delta_bytes() {
    let mut named = chunked_delta();
    named.chunked_fields[0].cutter = "sentence".to_string();
    let encode =
        |delta: &CollectionDefinitionDeltaPayload| serde_ipld_dagcbor::to_vec(delta).unwrap();
    assert_ne!(encode(&chunked_delta()), encode(&named));
}

/// An explicit default is a valid encoding and still decodes.
#[test]
fn an_explicit_default_cutter_decodes() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    setting.insert(
        "cutter".to_string(),
        Ipld::String(crate::DEFAULT_CUTTER.to_string()),
    );
    let decoded = crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting.clone())).unwrap();
    assert_eq!(decoded, chunked_delta().chunked_fields[0]);
    setting.insert("cutter".to_string(), Ipld::Integer(1));
    assert!(crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting)).is_err());
}

/// The delta of a field on the default store is byte for byte the one made
/// before stores existed, so its CID and the collection's IDs stay the same.
#[test]
fn the_default_store_leaves_the_delta_bytes_unchanged() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    let mut before = BTreeMap::new();
    before.insert("priority".to_string(), Ipld::Integer(1));
    before.insert("name".to_string(), Ipld::String("Article".to_string()));
    before.insert("chunked".to_string(), Ipld::List(vec![Ipld::Map(setting)]));
    let before = serde_ipld_dagcbor::to_vec(&Ipld::Map(before)).unwrap();

    let delta = chunked_delta();
    assert_eq!(delta.chunked_fields[0].store, crate::DEFAULT_STORE);
    assert_eq!(serde_ipld_dagcbor::to_vec(&delta).unwrap(), before);
    let ipld = Ipld::try_from(&delta).unwrap();
    assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), before);
    let decoded: CollectionDefinitionDeltaPayload =
        serde_ipld_dagcbor::from_slice(&before).unwrap();
    assert_eq!(decoded, delta);
}

#[test]
fn the_store_changes_the_delta_bytes() {
    let mut indexed = chunked_delta();
    indexed.chunked_fields[0].store = crate::ChunkStore::Index;
    let encode =
        |delta: &CollectionDefinitionDeltaPayload| serde_ipld_dagcbor::to_vec(delta).unwrap();
    assert_ne!(encode(&chunked_delta()), encode(&indexed));
}

/// An explicit default is a valid encoding and still decodes.
#[test]
fn an_explicit_default_store_decodes() {
    let mut setting = BTreeMap::new();
    setting.insert("field".to_string(), Ipld::String("body".to_string()));
    setting.insert("maxChars".to_string(), Ipld::Integer(64));
    setting.insert("overlap".to_string(), Ipld::Integer(1));
    setting.insert(
        "store".to_string(),
        Ipld::String(crate::DEFAULT_STORE.as_str().to_string()),
    );
    let decoded = crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting.clone())).unwrap();
    assert_eq!(decoded, chunked_delta().chunked_fields[0]);
    setting.insert("store".to_string(), Ipld::String("PARTS".to_string()));
    assert!(crate::ChunkedFieldDelta::try_from(&Ipld::Map(setting)).is_err());
}

#[test]
fn embedding_switch_delta_round_trips_through_both_codecs() {
    let delta = CollectionDefinitionDeltaPayload::new(2)
        .with_chunk_of(crate::ChunkOfDelta {
            collection: "Article".to_string(),
            field: "body".to_string(),
        })
        .with_embedding_generation("gen-1")
        .with_vector_embeddings(vec![crate::VectorEmbeddingDelta {
            field_name: "vec".to_string(),
            fields: vec!["text".to_string()],
            model: "model-v2".to_string(),
            provider: "ollama".to_string(),
            template: String::new(),
            url: "http://127.0.0.1:11434".to_string(),
            max_tokens: Some(512),
        }])
        .with_vector_index_dimensions(vec![crate::VectorIndexDimensionsDelta {
            name: "vec_idx".to_string(),
            dimensions: 4,
        }]);

    let bytes = serde_ipld_dagcbor::to_vec(&delta).unwrap();
    let decoded: CollectionDefinitionDeltaPayload = serde_ipld_dagcbor::from_slice(&bytes).unwrap();
    assert_eq!(decoded, delta);

    let ipld = Ipld::try_from(&delta).unwrap();
    assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), bytes);
    let restored = CollectionDefinitionDeltaPayload::try_from(&ipld).unwrap();
    assert_eq!(restored, delta);
}

#[test]
fn absent_embedding_switch_fields_are_not_serialised() {
    let delta = CollectionDefinitionDeltaPayload::new(1).with_name("Article__body_chunk");
    let bytes = serde_ipld_dagcbor::to_vec(&delta).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("embeddingGeneration"));
    assert!(!text.contains("vectorEmbeddings"));
    assert!(!text.contains("vectorIndexDimensions"));

    let ipld = Ipld::try_from(&delta).unwrap();
    assert_eq!(serde_ipld_dagcbor::to_vec(&ipld).unwrap(), bytes);
}
