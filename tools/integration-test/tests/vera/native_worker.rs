use std::time::Duration;

use alloy_sol_types::SolCall;
use keyring::{FileKeyring, Keyring};
use vera::vera_rs::NativeWorker;
use vera_client::{VeraClient, ACP_ADDRESS};
use vera_domain::{ConsensusPublicKey, NativeTx, ReceiptResponse};
use vera_modules::acp::abi::IAcp;

async fn confirmed(
    client: &VeraClient,
    wire: &[u8],
    trusted: &ConsensusPublicKey,
) -> ReceiptResponse {
    let hash = NativeTx::decode_wire(wire).unwrap().tx_id().0;
    nuclei::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(response) = client.read_receipt(hash, trusted).await.unwrap() {
                return response;
            }
            nuclei::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap()
}

#[nuclei::test]
#[serial_test::serial]
async fn native_worker_recovers_pending_and_rejected_submissions() {
    edge::compat(async {
        let mut hub = super::helpers::start_hub_cluster().await;
        let trusted = *vera_harness::cluster::KeySet::builder()
            .nodes(1)
            .seed(0)
            .build()
            .unwrap()
            .epoch_info()
            .output
            .public()
            .public();
        let client = VeraClient::new(hub.node(0).rpc_url());
        let root = tempfile::tempdir().unwrap();
        let keyring = FileKeyring::open(root.path().join("keys"), b"test-password").unwrap();
        let directory = root.path().join("worker");
        let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
        let did = worker.did().to_owned();
        let payload = IAcp::createPolicyCall {
            policy: b"name: worker\nresources:\n  - name: document\n"
                .to_vec()
                .into(),
            marshalType: 1,
            nonce: Default::default(),
        }
        .abi_encode();
        let wire = worker
            .prepare(ACP_ADDRESS, payload.clone().into())
            .unwrap()
            .to_vec();
        drop(worker);
        let worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
        assert_eq!(worker.pending().unwrap(), wire);
        client.send_native_tx(&wire).await.unwrap();
        let proof = confirmed(&client, &wire, &trusted).await;
        drop(worker);

        hub.restart_node(0).unwrap();
        hub.wait_ready(Duration::from_secs(30)).await.unwrap();
        let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
        assert_eq!(worker.did(), did);
        assert_eq!(worker.next_sequence(), 0);
        assert_eq!(
            worker.prepare(ACP_ADDRESS, payload.clone().into()).unwrap(),
            wire
        );
        let mut altered = proof.clone();
        altered.receipts[0].success = false;
        assert!(worker.acknowledge(&altered, &trusted).is_err());
        assert_eq!(worker.pending().unwrap(), wire);
        let recovered = confirmed(&client, &wire, &trusted).await;
        assert!(worker.acknowledge(&recovered, &trusted).unwrap().success());
        assert_eq!(worker.next_sequence(), 1);
        assert!(worker.pending().is_none());

        let rejected = worker
            .prepare(ACP_ADDRESS, vec![1, 2, 3, 4].into())
            .unwrap()
            .to_vec();
        let mut other = NativeWorker::open(&root.path().join("other"), &keyring, 9001).unwrap();
        assert_ne!(worker.did(), other.did());
        let independent = other.prepare(ACP_ADDRESS, payload.into()).unwrap().to_vec();
        let (first, second) = nuclei::join!(
            client.send_native_tx(&rejected),
            client.send_native_tx(&independent)
        );
        first.unwrap();
        second.unwrap();
        let (failed, succeeded) = nuclei::join!(
            confirmed(&client, &rejected, &trusted),
            confirmed(&client, &independent, &trusted)
        );
        assert!(worker.acknowledge(&proof, &trusted).is_err());
        assert_eq!(worker.pending().unwrap(), rejected);

        let state = directory.join("state.json");
        std::fs::rename(&state, directory.join("saved.json")).unwrap();
        std::fs::create_dir(&state).unwrap();
        assert!(worker.acknowledge(&failed, &trusted).is_err());
        assert_eq!(worker.next_sequence(), 1);
        assert!(worker.pending().is_none());
        std::fs::remove_dir(&state).unwrap();
        std::fs::rename(directory.join("saved.json"), &state).unwrap();
        drop(worker);
        let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
        assert_eq!(worker.pending().unwrap(), rejected);
        assert!(!worker.acknowledge(&failed, &trusted).unwrap().success());
        assert!(other.acknowledge(&succeeded, &trusted).unwrap().success());
        drop(worker);
        let worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
        assert_eq!(worker.did(), did);
        assert_eq!(worker.next_sequence(), 2);
        assert!(worker.pending().is_none());
        assert_eq!(other.next_sequence(), 1);
        assert_eq!(keyring.list().unwrap().len(), 2);
        for worker in [&worker, &other] {
            let proof = client
                .read_current_record(
                    vera_domain::ModuleId::NativeNonce,
                    &vera_modules::native_account::keys::native_nonce_key(worker.did()),
                    failed.revision.height.max(succeeded.revision.height),
                    &trusted,
                    vera_client::RECORD_PROOF_BYTES,
                )
                .await
                .unwrap();
            let bytes = proof.record.value.unwrap();
            assert_eq!(
                u64::from_le_bytes(bytes.as_ref().try_into().unwrap()),
                worker.next_sequence()
            );
        }
    })
    .await;
}

#[nuclei::test]
#[serial_test::serial]
async fn native_provider_recovers_pending_before_concurrent_requests() {
    edge::compat(async {
        use commonware_codec::Encode as _;
        use vera::{AcpTuning, VeraRsProvider};

        let hub = super::helpers::start_hub_cluster().await;
        let trusted = *vera_harness::cluster::KeySet::builder()
            .nodes(1)
            .seed(0)
            .build()
            .unwrap()
            .epoch_info()
            .output
            .public()
            .public();
        let consensus_key = format!("0x{}", hex::encode(trusted.encode()));
        let actor = super::helpers::funded_identity();
        let private_key = hex::decode(actor.private_key_hex).unwrap();
        let rpc_url = hub.node(0).rpc_url();
        provider_recovers_pending(&rpc_url, |worker| {
            let (rpc_url, consensus_key, private_key) =
                (rpc_url.clone(), consensus_key.clone(), private_key.clone());
            async move {
                VeraRsProvider::new(
                    rpc_url,
                    &consensus_key,
                    vera::vera_rs::GenesisSource::Unnamed,
                    &private_key,
                    worker,
                    &AcpTuning::default(),
                    None,
                    &edge::testing::edge(),
                )
                .await
            }
        })
        .await;
    })
    .await;
}

/// A provider opened over a worker with a pending rejected request settles
/// it before it serves, and its worker's sequence survives a reopen. The
/// rejected request is sent to the node at `rpc_url` behind the provider's
/// back; `connect` builds the provider under test over a worker.
pub(super) async fn provider_recovers_pending<C, P>(rpc_url: &str, connect: C)
where
    C: ProviderRecoversPendingCallback<P>,
    P: std::future::Future<Output = Result<vera::VeraRsProvider, vera::ProviderError>>,
{
    use vera::VeraProvider;

    let root = tempfile::tempdir().unwrap();
    let keys = FileKeyring::open(root.path().join("keys"), b"test-password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keys, 9001).unwrap();
    let did = worker.did().to_owned();
    let rejected = worker
        .prepare(ACP_ADDRESS, vec![1, 2, 3, 4].into())
        .unwrap()
        .to_vec();
    let client = VeraClient::new(rpc_url.to_owned());
    client.send_native_tx(&rejected).await.unwrap();
    drop(worker);

    let provider = connect(NativeWorker::open(&directory, &keys, 9001).unwrap())
        .await
        .expect("startup resolves the pending rejected request");
    assert_eq!(provider.authorized_account(), did);
    assert_ne!(provider.self_did().unwrap(), did);
    let (first, second) = nuclei::join!(
        provider.create_policy(integration_test::USER_ACP_POLICY, None),
        provider.create_policy(integration_test::USER_ACP_POLICY, None),
    );
    let first = first.unwrap();
    assert_ne!(first, second.unwrap());
    drop(provider);

    let worker = NativeWorker::open(&directory, &keys, 9001).unwrap();
    assert_eq!(worker.did(), did);
    assert_eq!(worker.next_sequence(), 3);
    assert!(worker.pending().is_none());
    let provider = connect(worker).await.unwrap();
    let token = provider
        .create_bearer_token(&provider.self_did().unwrap())
        .await
        .unwrap();
    provider
        .register_object(&token, &first, "users", "after-reopen", &[])
        .await
        .unwrap();
    assert!(provider
        .verify_access(
            &first,
            "users",
            "after-reopen",
            "owner",
            &provider.self_did().unwrap()
        )
        .await
        .unwrap());
    drop(provider);
    let worker = NativeWorker::open(&directory, &keys, 9001).unwrap();
    assert_eq!(worker.next_sequence(), 4);
    assert!(worker.pending().is_none());
}

pub(super) trait ProviderRecoversPendingCallback<P>: Fn(NativeWorker) -> P
where
    P: std::future::Future<Output = Result<vera::VeraRsProvider, vera::ProviderError>>,
{
}

impl<CallbackImplementation, P> ProviderRecoversPendingCallback<P> for CallbackImplementation
where
    P: std::future::Future<Output = Result<vera::VeraRsProvider, vera::ProviderError>>,
    CallbackImplementation: Fn(NativeWorker) -> P + ?Sized,
{
}
