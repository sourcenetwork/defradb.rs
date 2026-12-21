use std::time::Duration;

use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;
use vera::VeraProvider;
use vera_embedded::HostedNode;

use super::support::{config, provider, POLICY};

#[derive(Clone, Debug, Serialize)]
pub(super) struct IdleHome;

impl Action for IdleHome {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let edge = edge::testing::edge();
            let node = HostedNode::start(config(&directory.path().join("vera")), &edge)
                .await
                .unwrap();
            let provider = provider(&node, directory.path(), &edge).await;
            let policy = provider.create_policy(POLICY, None).await.unwrap();
            let owner = provider.self_did().unwrap();
            let token = provider.create_bearer_token(&owner).await.unwrap();
            provider
                .register_object(&token, &policy, "document", "first", &[])
                .await
                .unwrap();
            let height = provider.acp_light_client_status().unwrap().height;
            edge.sleep(Duration::from_secs(17)).await;
            assert!(
                provider.decision_state().is_none(),
                "no idle heartbeat renews this head"
            );
            assert!(provider
                .query_policy_current(&policy)
                .await
                .unwrap()
                .is_some());
            assert!(provider
                .verify_access(&policy, "document", "first", "read", &owner)
                .await
                .unwrap());
            assert!(!provider
                .verify_access(
                    &policy,
                    "document",
                    "first",
                    "read",
                    "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH"
                )
                .await
                .unwrap());
            assert_eq!(provider.acp_light_client_status().unwrap().height, height);
            drop(provider);
            node.stop().await.unwrap();
        });
    }
}
