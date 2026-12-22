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
