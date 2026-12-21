use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;
use vera::VeraProvider;
use vera_embedded::{DeviceKey, HostDevice, HostedNode, Switching, TermCertificate};

use super::support::{config, operator, provider, POLICY};

#[derive(Clone, Debug, Serialize)]
pub(super) struct PublishedTerm;

impl Action for PublishedTerm {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let edge = edge::testing::edge();
            let device = DeviceKey::generate().unwrap();
            let mut settings = config(&directory.path().join("vera"));
            settings.deployment.devices = vec![device.public_key()];
            settings.device = HostDevice::Active {
                record: None,
                switching: Some(Switching::new(device.clone(), Vec::new())),
            };
            let node = HostedNode::start(settings, &edge).await.unwrap();
            let before = provider(&node, &directory.path().join("before"), &edge).await;
            before.create_policy(POLICY, None).await.unwrap();
            drop(before);
            let change = node.hand_over(&device.public_key()).await.unwrap();
            let certificate = TermCertificate::by_operators(
                change,
                vec![vera_client::term::approve_term(&change, 0, &operator()).unwrap()],
            );
            node.take_over(certificate).await.unwrap();
            assert_eq!(
                node.home_trust().unwrap().home_terms().newest(),
                Some(&change)
            );
            let after = provider(&node, &directory.path().join("after"), &edge).await;
            let id = after.create_policy(POLICY, None).await.unwrap();
            assert!(after.query_policy_current(&id).await.unwrap().is_some());
            drop(after);
            node.stop().await.unwrap();
        });
    }
}
