use events::{Bus, ChannelBus, EventName};
use futures::{future::pending, StreamExt};
use query::executor::{QueryRequest, QueryResponse};

use super::{graphql, DeliveryFrame, DeliveryQuery, SubscriptionRequest};
use defra_core::thread_bounds::MaybeBoxFuture;

struct UnexpectedQuery;

impl DeliveryQuery for UnexpectedQuery {
    fn run(&self, _: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        panic!("an unsupported root must be refused before query execution")
    }
}

#[test]
fn unsupported_roots_send_one_graphql_error_then_complete_without_a_query() {
    workers::block_on(async {
        for (root, query) in [
            ("COUNT", "subscription { COUNT(User: {}) }"),
            ("_cursor", "subscription { _cursor { User { name } } }"),
            (
                "encrypted_User",
                "subscription { encrypted_User { docIDs } }",
            ),
        ] {
            let bus = ChannelBus::new();
            let events = bus.subscribe_closing_on_overflow(&[EventName::Update]);
            let frames = graphql(
                events,
                SubscriptionRequest {
                    query: query.into(),
                    operation_name: None,
                    variables: None,
                    identity: None,
                    context: Default::default(),
                    limits: Default::default(),
                    collection_id: None,
                },
                pending(),
                UnexpectedQuery,
            )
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
