//! Exercise durable application handoffs against a real Vera receipt service.

use acp::{
    AcpObject, AppAttemptId, DocumentACP, ViewRegistrationAttempt, ViewRegistrationHandoff,
    ViewRegistrationLookup,
};
use identity::Did;

use super::switching::{approved_by, device, listing, pair, until_settled, vera as hosted};
use super::{node, POLICY};
use defra_node::EmbeddedVeraDevice;

fn id(byte: u8) -> AppAttemptId {
    AppAttemptId::from_bytes([byte; 16])
}

struct Dispatch;

#[async_trait::async_trait]
impl acp::ViewRegistrationDispatch for Dispatch {
    async fn release(
        &self,
        attempt: AppAttemptId,
        journal: acp::ViewJournalId,
    ) -> acp::Result<acp::ViewRegistrationPermit> {
        Ok(acp::ViewRegistrationPermit { attempt, journal })
    }
}

async fn register(
    acp: &dyn DocumentACP,
    owner: &Did,
    policy: &str,
    name: &str,
    id: AppAttemptId,
) -> ViewRegistrationHandoff {
    let (answer, handoffs) = acp
        .register_bound_view_objects(
            owner,
            &[AcpObject::new(policy, "users", name)],
            &[ViewRegistrationAttempt {
                id,
                start: 0,
                len: 1,
            }],
            &Dispatch,
        )
        .await;
    answer.result.expect("registration");
    assert_eq!(answer.created, vec![0]);
    let [handoff] = handoffs.as_slice() else {
        panic!("the hosted provider must return exactly one certified handoff");
    };
    assert_eq!(handoff.id, id);
    assert!(handoff.created);
    assert!(handoff.receipt.execution_block.is_some());
    assert_eq!(answer.receipts, vec![(0, handoff.receipt)]);
    *handoff
}

#[test]
fn certified_handoffs_survive_reopen_and_acknowledge_independently() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let (first, unrelated) = {
            let node = node(directory.path()).await;
            let vera = node.vera_acp().unwrap();
            let owner = Did::new(vera.self_did().unwrap()).unwrap();
            let policy = vera.add_policy(owner.as_str(), POLICY, None).await.unwrap();
            let acp = node.document_acp();
            let first = register(acp.as_ref(), &owner, &policy, "first", id(1)).await;
            let unrelated = register(acp.as_ref(), &owner, &policy, "second", id(2)).await;
            assert!(unrelated.receipt.revision > first.receipt.revision);
            let worker = directory.path().join("worker");
            assert!(!worker.join("application-preparation.json").exists());
            assert!(!worker.join("application-preparation.json.new").exists());
            for expected in [first, unrelated] {
                let path = worker.join(format!(
                    "application-handoff-{}.json",
                    hex::encode(expected.id.as_bytes())
                ));
                let stored: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(stored["version"], 1);
                assert!(stored["record"]["request_digest"].is_string());
                assert!(stored["record"].get("calldata").is_none());
            }
            drop(acp);
            node.shutdown().await.unwrap();
            (first, unrelated)
        };

        let node = node(directory.path()).await;
        let acp = node.document_acp();
        for expected in [first, unrelated] {
            assert!(matches!(
                acp.view_registration_outcome(expected.id).await.unwrap(),
                ViewRegistrationLookup::Settled(found) if found == expected
            ));
        }
        let mut wrong = first;
        wrong.receipt.revision = unrelated.receipt.revision;
        assert!(acp.acknowledge_view_registration(wrong).await.is_err());
        let mut same_height = first;
        same_height.receipt.execution_block = unrelated.receipt.execution_block;
        assert!(acp
            .acknowledge_view_registration(same_height)
            .await
            .is_err());
        acp.acknowledge_view_registration(first).await.unwrap();
        assert!(matches!(
            acp.view_registration_outcome(first.id).await.unwrap(),
            ViewRegistrationLookup::Unbound
        ));
        assert!(matches!(
            acp.view_registration_outcome(unrelated.id).await.unwrap(),
            ViewRegistrationLookup::Settled(found) if found == unrelated
        ));
        acp.acknowledge_view_registration(unrelated).await.unwrap();
        drop(acp);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_later_term_certifies_its_own_receipt_without_changing_a_retained_execution() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [first_device, next_device] = pair();
        let deployment = listing(&[&first_device.key, &next_device.key])
            .deal(first_device.listen)
            .unwrap();
        let first = device(
            directories[0].path(),
            42,
            first_device.listen,
            EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment.clone()),
                switching: first_device.switching(),
            },
        )
        .await;
        let next = device(
            directories[1].path(),
            43,
            next_device.listen,
            EmbeddedVeraDevice::Backup {
                record: deployment.record().to_vec(),
                active: first_device.listen,
                switching: next_device.switching(),
            },
        )
        .await;
        let provider = first.vera_acp().unwrap();
        let owner = Did::new(provider.self_did().unwrap()).unwrap();
        let policy = provider
            .add_policy(owner.as_str(), POLICY, None)
            .await
            .unwrap();
        let first_acp = first.document_acp();
        let before = register(first_acp.as_ref(), &owner, &policy, "before", id(3)).await;

        let successor = next_device.key.public_key();
        let change = until_settled(|| hosted(&first).hand_over(&successor)).await;
        let certificate = approved_by(change, &[&first, &next]).await;
        hosted(&next)
            .take_over(deployment.keys().clone(), certificate.clone())
            .await
            .unwrap();
        let discarded = hosted(&first).follow(certificate).await.unwrap();
        assert!(
            discarded.is_empty(),
            "the handover keeps the first execution"
        );
        assert_eq!(hosted(&next).term().await.unwrap(), 1);
        assert_eq!(hosted(&first).term().await.unwrap(), 1);

        let next_owner = Did::new(next.vera_acp().unwrap().self_did().unwrap()).unwrap();
        let next_acp = next.document_acp();
        let after = register(next_acp.as_ref(), &next_owner, &policy, "after", id(4)).await;
        assert!(after.receipt.revision > before.receipt.revision);
        assert!(matches!(
            first_acp.view_registration_outcome(before.id).await.unwrap(),
            ViewRegistrationLookup::Settled(found) if found == before
        ));
        first_acp
            .acknowledge_view_registration(before)
            .await
            .unwrap();
        next_acp.acknowledge_view_registration(after).await.unwrap();
        drop(first_acp);
        drop(next_acp);
        first.shutdown().await.unwrap();
        next.shutdown().await.unwrap();
    })
    .unwrap();
}
