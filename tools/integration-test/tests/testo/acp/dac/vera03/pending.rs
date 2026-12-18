use std::sync::Arc;

use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;
use vera::{VeraDocumentACP, VeraProvider};
use vera_embedded::HostedNode;

use super::support::{approved, config, now, provider, POLICY};

#[derive(Clone, Debug, Serialize)]
pub(super) struct HybridPending;

impl Action for HybridPending {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let edge = edge::testing::edge();
            let node = HostedNode::start(config(&directory.path().join("vera")), &edge)
                .await
                .unwrap();
            let first = Arc::new(provider(&node, directory.path(), &edge).await);
            let acp = VeraDocumentACP::new(first.clone());
            let change = acp.stage_hybrid_worker().await.unwrap();
            drop(acp);
            drop(first);
            let request = node
                .hybrid_enrollment_request(change, now() + 300)
                .await
                .unwrap();
            node.administer(&approved(request)).await.unwrap();
            let provider = provider(&node, directory.path(), &edge).await;
            let rotation = provider
                .stage_hybrid_worker_rotation(std::num::NonZeroU64::MIN)
                .await
                .expect("the reconnected worker is actively signing at hybrid generation one");
            assert_eq!(rotation.expected_generation, 1);
            let nonce = acp::PolicyNonce([9; 32]);
            let id = provider.predict_policy_id(POLICY, nonce).unwrap();
            node.fail_next_submissions(usize::MAX);
            assert!(provider.create_policy(POLICY, Some(nonce)).await.is_err());
            assert!(
                provider.create_policy_pending(&id).await.unwrap(),
                "hybrid create stays pending, not unsupported"
            );
            let other = if id == "0".repeat(64) {
                "1".repeat(64)
            } else {
                "0".repeat(64)
            };
            assert!(!provider.create_policy_pending(&other).await.unwrap());
            drop(provider);
            node.fail_next_submissions(0);
            node.stop().await.unwrap();
        });
    }
}
