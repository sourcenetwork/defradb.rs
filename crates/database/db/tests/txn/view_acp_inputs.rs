use super::{RegistrationMarker, ViewAcpRegistrationInput};
use crate::txn::{view_acp_cleanup_token, view_acp_cleanup_value, view_acp_durable_token};

fn input(id: &str, marker: u64) -> ViewAcpRegistrationInput {
    let mut schemas = query::parse_sdl("type View { name: String }").unwrap();
    schemas[0].collection_id = id.into();
    ViewAcpRegistrationInput {
        schemas,
        markers: vec![RegistrationMarker {
            collection_id: id.into(),
            value: Some(format!("cleaned:{marker}").into()),
        }],
    }
}

#[test]
fn only_the_latest_answer_for_each_registration_request_is_retained() {
    let mut inputs = Vec::new();
    input("other", 3).replace_in(&mut inputs);
    for marker in 0..100 {
        let latest = input("view", marker);
        let expected = latest.markers.clone();
        latest.replace_in(&mut inputs);
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[1].markers, expected);
    }
    assert_eq!(inputs[0].markers, input("other", 3).markers);
}

#[test]
fn durable_tokens_round_trip_without_colliding_with_legacy_tokens() {
    for id in [0, 1, u64::MAX] {
        let token = view_acp_durable_token(id);
        assert!(token > u128::from(u64::MAX));
        assert_eq!(
            view_acp_cleanup_token(&view_acp_cleanup_value(token)),
            Some(token)
        );
        assert_eq!(
            view_acp_cleanup_token(&view_acp_cleanup_value(u128::from(id))),
            Some(u128::from(id))
        );
    }
    assert_eq!(view_acp_cleanup_token(b"cleaning:not-a-token"), None);
    assert_eq!(view_acp_cleanup_token(b"cleaning:\xff"), None);
}
