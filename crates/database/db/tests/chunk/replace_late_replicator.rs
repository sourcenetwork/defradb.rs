use super::decode_replicator_collections;

const VALID_AND_INVALID_CASES: &[&[u8]] = &[
    br#"{"ID":"peer-1","Addresses":[],"CollectionIDs":["col-a","col-b"],"Status":0,"LastStatusChange":"0001-01-01T00:00:00Z"}"#,
    br#"{"ID":"peer-1","Addresses":null,"CollectionIDs":null}"#,
    br#"{"ID":"peer-1","CollectionIDs":[]}"#,
    br#"{"ID":"peer-1"}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"Filters":{"col-a":{"predicate":{"kind":{"_eq":"public"}}}}}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"Filters":{"col-a":{"Field":"kind","Value":"public"}}}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"Filters":{"col-a":{"acp":{"relation":"reader"}}}}"#,
    br#"{"CollectionIDs":["col-a"]}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"Status":99}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"LastStatusChange":null}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"LastStatusChange":"not-a-timestamp"}"#,
    br#"{"ID":"peer-1","Addresses":[123],"CollectionIDs":["col-a"]}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"Filters":{"col-a":42}}"#,
    br#"{"ID":"peer-1","CollectionIDs":["col-a"],"ChunkSources":{"chunk":123}}"#,
    b"not json",
];

#[test]
fn decodes_replicator_collection_ids_matching_wire_format() {
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[0]),
        Some(vec!["col-a".to_owned(), "col-b".to_owned()])
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[1]),
        Some(Vec::new())
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[2]),
        Some(Vec::new())
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[3]),
        Some(Vec::new())
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[4]),
        Some(vec!["col-a".to_owned()])
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[5]),
        Some(vec!["col-a".to_owned()])
    );
    assert_eq!(
        decode_replicator_collections(VALID_AND_INVALID_CASES[6]),
        Some(vec!["col-a".to_owned()])
    );
    for invalid in &VALID_AND_INVALID_CASES[7..] {
        assert_eq!(
            decode_replicator_collections(invalid),
            None,
            "expected rejection for {}",
            String::from_utf8_lossy(invalid)
        );
    }
}

#[cfg(feature = "p2p")]
#[test]
fn matches_p2p_replicator_info_acceptance_and_bytes() {
    let info = p2p::ReplicatorInfo::from_raw(
        "peer-1".to_owned(),
        vec!["col-a".to_owned(), "col-b".to_owned()],
        vec!["127.0.0.1:9171".to_owned()],
    );
    let bytes = info.to_bytes().unwrap();
    assert_eq!(
        decode_replicator_collections(&bytes),
        Some(info.collections)
    );

    for case in VALID_AND_INVALID_CASES {
        let decoded = decode_replicator_collections(case);
        let p2p_decoded = p2p::ReplicatorInfo::from_bytes(case)
            .ok()
            .map(|record| record.collections);
        assert_eq!(
            decoded,
            p2p_decoded,
            "parity mismatch for {}",
            String::from_utf8_lossy(case)
        );
    }
}
