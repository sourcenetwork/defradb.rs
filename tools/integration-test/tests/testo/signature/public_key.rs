use integration_test::actions::shared::KeyType;
use integration_test::actions::{NewNode, VerifyBlockSignature};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.signature.public_key_preview")]
fn invalid_hex_reports_a_whole_character_prefix() {
    let prefix = "a".repeat(63);
    let verify = VerifyBlockSignature {
        public_key: Some((format!("{prefix}€"), KeyType::Ed25519)),
        cid: "bafyreichuvsbsr3oo4xeqfi55mrh4us77z2bg2foemuzhn5idomya6epl4".into(),
        expected_error: Some("invalid public key: crypto error: invalid hex string".into()),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        // Go reports a different parse error and does not include the preview.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            NewNode::default().into(),
            verify.clone().into(),
            VerifyBlockSignature {
                expected_error: Some(format!("input: {prefix}...(truncated, length: 66)")),
                ..verify.clone()
            }
            .into(),
            VerifyBlockSignature {
                public_key: Some(("-abc".into(), KeyType::Ed25519)),
                expected_error: Some("input: -abc".into()),
                ..verify
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.signature.ed25519_strict")]
fn small_order_ed25519_public_keys_are_refused() {
    // The eight points of order dividing eight, as their one encoding each.
    const SMALL_ORDER_POINTS: [&str; 8] = [
        "0100000000000000000000000000000000000000000000000000000000000000",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000080",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
    ];
    let mut actions = vec![NewNode::default().into()];
    for point in SMALL_ORDER_POINTS {
        actions.push(
            VerifyBlockSignature {
                public_key: Some((point.into(), KeyType::Ed25519)),
                cid: "bafyreichuvsbsr3oo4xeqfi55mrh4us77z2bg2foemuzhn5idomya6epl4".into(),
                expected_error: Some(
                    "invalid public key: public key is not a valid Ed25519 key".into(),
                ),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
