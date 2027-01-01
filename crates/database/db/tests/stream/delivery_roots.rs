use futures::StreamExt;

use super::{refused_open, DeliveryFrame};
use query::QueryLimits;

#[test]
fn unsupported_roots_are_refused_with_one_graphql_error_then_complete() {
    workers::block_on(async {
        for (root, query) in [
            ("COUNT", "subscription { COUNT(User: {}) }"),
            ("_cursor", "subscription { _cursor { User { name } } }"),
            (
                "encrypted_User",
                "subscription { encrypted_User { docIDs } }",
            ),
            (
                "COUNT",
                "subscription Watch { User { name } } subscription Bad { COUNT(User: {}) }",
            ),
        ] {
            let frames = refused_open(query, None, None, QueryLimits::default())
                .unwrap_or_else(|| panic!("{root} must be refused"))
                .collect::<Vec<_>>()
                .await;
            let [DeliveryFrame::Error(response), DeliveryFrame::Complete] = frames.as_slice()
            else {
                panic!("unexpected frames for {root}: {frames:?}");
            };
            assert!(response.data.is_none());
            assert_eq!(response.errors.len(), 1);
            assert_eq!(
                response.errors[0].message,
                format!("Cannot query field \"{root}\" on type \"Subscription\".")
            );
        }
    })
    .unwrap();
}

#[test]
fn a_supported_root_is_not_refused() {
    assert!(refused_open(
        "subscription { User { name } }",
        None,
        None,
        QueryLimits::default()
    )
    .is_none());
}
