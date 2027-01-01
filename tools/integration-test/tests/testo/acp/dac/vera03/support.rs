use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vera::vera_rs::{NativeWorker, Secp256k1Signer, VeraRsProvider};
use vera::AcpTuning;
use vera_embedded::{Deployment, HostConfig, HostDevice, HostedNode, SignedAdministrativeRequest};

pub(super) const DEPLOYMENT: u64 = 9497;
pub(super) const POLICY: &str = "\
name: local-home
resources:
  - name: document
    permissions:
      - name: read
        expr: reader
    relations:
      - name: reader
        types:
          - actor
";

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub(super) fn config(directory: &Path) -> HostConfig {
    HostConfig {
        transport: Default::default(),
        data_dir: directory.to_owned(),
        deployment: Deployment {
            blocks_per_epoch: None,
            sealed_bulletin: false,
            chain_id: DEPLOYMENT,
            threshold: 1,
            operator_keys: vec![
                "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798".into(),
            ],
            created: now(),
            policies: Vec::new(),
            devices: Vec::new(),
        },
        device: HostDevice::Active {
            record: None,
            switching: None,
        },
        listen: edge::testing::reserved_loopback(),
        dialable: None,
        start_deadline: Duration::from_secs(90),
        stop_deadline: Duration::from_secs(30),
    }
}

pub(super) fn operator() -> vera_client::Secp256k1SigningKey {
    let mut secret = [0; 32];
    secret[31] = 1;
    vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap()
}

pub(super) fn approved(
    request: vera_embedded::AdministrativeRequest,
) -> SignedAdministrativeRequest {
    let approval =
        vera_client::administration::approve_administration(&request, 0, &operator()).unwrap();
    SignedAdministrativeRequest {
        request,
        approvals: vec![approval],
    }
}

pub(super) async fn provider(
    node: &HostedNode,
    directory: &Path,
    edge: &edge::Edge,
) -> VeraRsProvider {
    let tuning = AcpTuning {
        trust_period: Duration::from_secs(15),
        receipt_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let keys =
        Arc::new(keyring::FileKeyring::open(directory.join("keys"), b"test-password").unwrap());
    let worker =
        NativeWorker::open_with_keyring(&directory.join("worker"), keys, DEPLOYMENT).unwrap();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        node.home_trust().unwrap(),
        Arc::new(Secp256k1Signer::from_slice(&[42; 32]).unwrap()),
        worker,
        &tuning,
        None,
        edge,
    )
    .await
    .expect("verified local-home provider")
}
