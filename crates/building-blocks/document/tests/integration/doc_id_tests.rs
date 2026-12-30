//! Integration tests for DocID type

use cid::Cid;
use defra_core::SHA2_256_CODE;
use document::{DocID, DOC_ID_V0, SDN_NAMESPACE_V0};
use multihash::Multihash;
use rapidhash::RapidHashMap;
use sha2::{Digest, Sha256};

/// Raw binary codec identifier (multicodec 0x55)
const RAW_CODEC: u64 = 0x55;

fn test_cid() -> Cid {
    let mut hasher = Sha256::new();
    hasher.update(b"test document content");
    let hash_bytes = hasher.finalize();
    let mh: Multihash<64> = Multihash::wrap(SHA2_256_CODE, &hash_bytes).unwrap();
    Cid::new_v1(RAW_CODEC, mh)
}

#[test]
fn test_sdn_namespace_matches_go() {
    // Verify the namespace UUID matches Go's SDNNamespaceV0
    assert_eq!(
        SDN_NAMESPACE_V0.to_string(),
        "c94acbfa-dd53-40d0-97f3-29ce16c333fc"
    );
}

#[test]
fn test_new_v0() {
    let cid = test_cid();
    let doc_id = DocID::new_v0(cid);

    assert_eq!(doc_id.version(), DOC_ID_V0);
    assert_eq!(doc_id.cid(), Some(&cid));
    assert!(!doc_id.uuid().is_nil());
}

#[test]
fn test_deterministic_uuid_from_cid() {
    let cid = test_cid();
    let doc_id1 = DocID::new_v0(cid);
    let doc_id2 = DocID::new_v0(cid);

    // Same CID should produce same UUID
    assert_eq!(doc_id1.uuid(), doc_id2.uuid());
}

#[test]
fn test_different_cids_produce_different_uuids() {
    let mut hasher1 = Sha256::new();
    hasher1.update(b"document 1");
    let hash1 = hasher1.finalize();
    let mh1: Multihash<64> = Multihash::wrap(SHA2_256_CODE, &hash1).unwrap();

    let mut hasher2 = Sha256::new();
    hasher2.update(b"document 2");
    let hash2 = hasher2.finalize();
    let mh2: Multihash<64> = Multihash::wrap(SHA2_256_CODE, &hash2).unwrap();

    let cid1 = Cid::new_v1(RAW_CODEC, mh1);
    let cid2 = Cid::new_v1(RAW_CODEC, mh2);

    let doc_id1 = DocID::new_v0(cid1);
    let doc_id2 = DocID::new_v0(cid2);

    assert_ne!(doc_id1.uuid(), doc_id2.uuid());
}

#[test]
fn test_string_roundtrip() {
    let cid = test_cid();
    let doc_id = DocID::new_v0(cid);
    let s = doc_id.to_string();

    let parsed = DocID::from_string(&s).unwrap();
    assert_eq!(doc_id.version(), parsed.version());
    assert_eq!(doc_id.uuid(), parsed.uuid());
    assert_eq!(doc_id, parsed);
    assert!(parsed.cid().is_none());
}

#[test]
fn test_bytes_roundtrip() {
    let cid = test_cid();
    let doc_id = DocID::new_v0(cid);
    let bytes = doc_id.to_bytes();

    let parsed = DocID::from_bytes(&bytes).unwrap();
    assert_eq!(doc_id.version(), parsed.version());
    assert_eq!(doc_id.uuid(), parsed.uuid());
    assert_eq!(doc_id, parsed);
    assert!(parsed.cid().is_none());
}

#[mantra_macros::req_test("defra.document.id.key")]
#[test]
fn test_doc_id_roundtrips_share_one_map_key() {
    let cid = test_cid();
    let original = DocID::new_v0(cid);
    let from_string = DocID::from_string(&original.to_string()).unwrap();
    let from_bytes = DocID::from_bytes(&original.to_bytes()).unwrap();
    assert_eq!(original.cid(), Some(&cid));
    assert_eq!(from_string.cid(), None);
    assert_eq!(from_bytes.cid(), None);
    assert_eq!(original, from_string);
    assert_eq!(original, from_bytes);

    let other = DocID::new_v0_from_seed("another document");
    assert_ne!(original, other);

    let mut documents = RapidHashMap::default();
    documents.insert(original, "first");
    assert_eq!(documents.get(&from_string), Some(&"first"));
    assert_eq!(documents.get(&from_bytes), Some(&"first"));
    assert_eq!(documents.insert(from_string, "updated"), Some("first"));
    assert_eq!(documents.len(), 1);
    assert_eq!(documents.insert(other, "second"), None);
    assert_eq!(documents.get(&from_bytes), Some(&"updated"));
}

#[test]
fn test_from_str_impl() {
    let cid = test_cid();
    let doc_id = DocID::new_v0(cid);
    let s = doc_id.to_string();

    let parsed: DocID = s.parse().unwrap();
    assert_eq!(doc_id.uuid(), parsed.uuid());
}

#[test]
fn test_invalid_string_no_separator() {
    let result = DocID::from_string("nodash");
    assert!(result.is_err());
}

#[test]
fn test_invalid_string_bad_uuid() {
    let result = DocID::from_string("bae-not-a-uuid");
    assert!(result.is_err());
}

// === Error path tests ===

#[test]
fn test_from_bytes_too_short_empty() {
    let result = DocID::from_bytes(&[]);
    assert!(result.is_err());
}

#[test]
fn test_from_bytes_too_short_partial() {
    // Only 10 bytes (need at least 17: 1 version + 16 uuid)
    let result = DocID::from_bytes(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    assert!(result.is_err());
}

#[test]
fn test_from_bytes_invalid_version() {
    // Version 0x02 is invalid (only 0x01 is valid)
    let mut bytes = vec![0x02];
    bytes.extend_from_slice(&[0x00; 16]); // 16 bytes for UUID
    let result = DocID::from_bytes(&bytes);
    assert!(result.is_err());
}

#[test]
fn test_from_bytes_version_zero_invalid() {
    // Version 0x00 is also invalid
    let mut bytes = vec![0x00];
    bytes.extend_from_slice(&[0x00; 16]);
    let result = DocID::from_bytes(&bytes);
    assert!(result.is_err());
}

#[test]
fn test_from_string_empty_version() {
    // Empty version part "-uuid-here"
    let result = DocID::from_string("-c94acbfa-dd53-40d0-97f3-29ce16c333fc");
    assert!(result.is_err());
}

#[test]
fn test_from_string_invalid_base32_version() {
    // Invalid base32 characters in version
    let result = DocID::from_string("!!!-c94acbfa-dd53-40d0-97f3-29ce16c333fc");
    assert!(result.is_err());
}
