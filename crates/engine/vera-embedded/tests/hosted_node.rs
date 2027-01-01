//! A Vera node its host starts, places and stops.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use vera::vera_rs::{NativeWorker, VeraRsProvider};
use vera::{AcpTuning, VeraProvider};
use vera_embedded::{
    Deployment, DeviceChange, DeviceRefusal, Error, HostConfig, HostError, HostedNode,
    SignedAdministrativeRequest,
};

#[path = "hosted_node/backup_owed.rs"]
mod backup_owed;
#[path = "hosted_node/backup_owed_rpc.rs"]
mod backup_owed_rpc;
#[path = "hosted_node/device_transport.rs"]
mod device_transport;
#[path = "hosted_node/idle.rs"]
mod idle;
#[path = "hosted_node/sealed_bulletin.rs"]
mod sealed_bulletin;
#[path = "support/home.rs"]
mod support;

const DEPLOYMENT: u64 = 9404;
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const POLICY: &str = "\
name: hosted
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

fn config(directory: &Path) -> HostConfig {
    HostConfig {
        transport: Default::default(),
        data_dir: directory.to_path_buf(),
        deployment: Deployment {
            blocks_per_epoch: None,
            sealed_bulletin: false,
            chain_id: DEPLOYMENT,
            threshold: 1,
            operator_keys: vec![ACCOUNT_KEY.to_string()],
            created: now(),
            policies: Vec::new(),
            devices: Vec::new(),
        },
        device: vera_embedded::HostDevice::Alone,
        listen: edge::testing::reserved_loopback(),
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(30),
    }
}

#[nuclei::test]
async fn once_the_node_stops_the_provider_verifies_no_new_decision() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(config(&directory.path().join("vera")), &edge)
        .await
        .expect("hosted node");
    assert_eq!(node.chain_id(), DEPLOYMENT);

    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker =
        NativeWorker::open(&directory.path().join("worker"), &keyring, DEPLOYMENT).expect("worker");
    let provider = VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        node.home_trust().expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        worker,
        &tuning,
        None,
        &edge,
    )
    .await
    .expect("provider");
    let policy = provider.create_policy(POLICY, None).await.expect("policy");
    let owner = provider.self_did().expect("actor DID");
    let delegation = provider
        .create_bearer_token(&owner)
        .await
        .expect("delegation");
    provider
        .register_object(&delegation, &policy, "document", "first", &[])
        .await
        .expect("registration");
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .expect("permission proof"));

    node.stop().await.expect("stop");

    // The owner was admitted a moment ago. With the node gone the provider
    // has nothing to verify a decision against and reads none. What document
    // ACP may still repeat from memory is covered by the Vera trust period scenario.
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .is_err());
}

#[nuclei::test]
async fn a_stopped_nodes_deployment_is_reopened_by_the_next() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let first = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let genesis = first.genesis_id();
    // A transport that outlives the node does not keep its directory.
    let transport = first.transport(Duration::from_secs(5));
    first.stop().await.expect("stop");
    assert!(matches!(
        vera::vera_rs::RpcTransport::call(
            &transport,
            "vera_nodeStatus",
            serde_json::json!([]),
            4096
        )
        .await,
        Err(vera::ProviderError::Client(
            vera::vera_rs::ClientError::Transport {
                retryable: false,
                ..
            }
        ))
    ));

    let second = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("reopened node");
    assert_eq!(second.genesis_id(), genesis);
    second.stop().await.expect("stop");
}

#[nuclei::test]
async fn a_start_over_a_held_directory_fails_at_its_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let first = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");

    let mut held = config(directory.path());
    held.start_deadline = Duration::from_secs(2);
    let refused = HostedNode::start(held, &edge).await;
    assert!(
        matches!(
            &refused,
            Err(vera_embedded::Error::Host(vera_embedded::HostError::StartElapsed { directory: named, .. }))
                if named == directory.path()
        ),
        "a start over a held directory fails at its deadline, got {refused:?}"
    );

    // The start that gave up left nothing behind: once the first node lets
    // go, the directory opens again.
    first.stop().await.expect("stop");
    let third = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("the directory is free again");
    third.stop().await.expect("stop");
}

#[test]
fn an_operator_policy_the_node_would_refuse_fails_the_start() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut config = config(directory.path());
    config.deployment.threshold = 2;
    let refused = edge
        .block_on(HostedNode::start(config, &edge))
        .expect("the network runtime runs the start");
    assert!(matches!(
        refused,
        Err(vera_embedded::Error::Host(vera_embedded::HostError::Start(
            _
        )))
    ));
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

#[nuclei::test]
async fn a_dropped_provider_lets_go_of_its_worker_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(config(&directory.path().join("vera")), &edge)
        .await
        .expect("hosted node");
    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker_dir = directory.path().join("worker");
    let provider = VeraRsProvider::with_transition(
        transport.clone(),
        transport.clone(),
        node.home_trust().expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        NativeWorker::open(&worker_dir, &keyring, DEPLOYMENT).expect("worker"),
        &tuning,
        None,
        &edge,
    )
    .await
    .expect("provider");
    provider.create_policy(POLICY, None).await.expect("policy");
    drop(provider);

    // No task the provider started may still hold the worker: the next
    // provider opens its directory straight away.
    let worker = NativeWorker::open(&worker_dir, &keyring, DEPLOYMENT)
        .expect("the dropped provider let go of its worker");
    assert_eq!(worker.next_sequence(), 1);
    node.stop().await.expect("stop");
}

/// A node asked for port 0 reports the port the system chose, which no
/// other node can then bind; a lone validator, started without switching,
/// admits no device.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn a_node_on_port_zero_reports_the_port_it_bound() {
    let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let edge = edge::testing::edge();
    let mut asked = config(directories[0].path());
    asked.listen = "127.0.0.1:0".parse().expect("address");
    let node = HostedNode::start(asked, &edge).await.expect("hosted node");
    let address = node.consensus_addr();
    assert_ne!(address.port(), 0, "the port the system chose");

    let mut taken = config(directories[1].path());
    taken.listen = address;
    let refused = HostedNode::start(taken, &edge)
        .await
        .expect_err("the address is the first node's");
    assert!(
        matches!(&refused, Error::Host(error) if error.is_p2p_bind()),
        "{refused}"
    );

    node.set_devices(Vec::new())
        .await
        .expect("an empty list changes nothing");
    let device = vera_embedded::Device {
        key: vera_embedded::DeviceKey::generate()
            .expect("transport key")
            .public_key(),
        address: "127.0.0.1:1".parse().expect("address"),
    };
    let refused = node
        .set_devices(vec![device])
        .await
        .expect_err("a lone validator does not switch");
    assert!(
        matches!(
            &refused,
            Error::Host(HostError::Devices(DeviceRefusal::NotSwitching))
        ),
        "{refused}"
    );
    assert!(matches!(&refused, Error::Host(error) if error.node_runs()));
    node.stop().await.expect("stop");
    assert!(matches!(
        node.set_devices(Vec::new()).await,
        Err(Error::Host(HostError::NotRunning))
    ));
}

/// An active device that passes no switching is a lone validator: it
/// refuses any device listed at runtime and goes on serving the same
/// deployment.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn a_host_held_lone_validator_refuses_devices_and_runs_on() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut config = config(directory.path());
    config.device = vera_embedded::HostDevice::Active {
        record: None,
        switching: None,
    };
    let node = HostedNode::start(config, &edge).await.expect("hosted node");
    let genesis = node.genesis_id();

    let device = vera_embedded::Device {
        key: vera_embedded::DeviceKey::generate()
            .expect("transport key")
            .public_key(),
        address: "127.0.0.1:1".parse().expect("address"),
    };
    let refused = node
        .set_devices(vec![device])
        .await
        .expect_err("a lone validator does not switch");
    assert!(
        matches!(
            &refused,
            Error::Host(HostError::Devices(DeviceRefusal::NotSwitching))
        ),
        "{refused}"
    );
    assert!(matches!(&refused, Error::Host(error) if error.node_runs()));

    let transport = node.transport(Duration::from_secs(5));
    vera::vera_rs::RpcTransport::call(&transport, "vera_nodeStatus", serde_json::json!([]), 4096)
        .await
        .expect("the node serves on");
    assert_eq!(node.genesis_id(), genesis);
    node.stop().await.expect("stop");
}

/// The account key, whose public key is [`ACCOUNT_KEY`].
fn account() -> vera_client::Secp256k1SigningKey {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).expect("account key")
}

/// `request` approved by the account key.
fn approved(request: vera_embedded::AdministrativeRequest) -> SignedAdministrativeRequest {
    let approval = vera_client::administration::approve_administration(&request, 0, &account())
        .expect("approval");
    SignedAdministrativeRequest {
        request,
        approvals: vec![approval],
    }
}

/// Whether `node`'s state lists `key` and has not removed it.
async fn lists(node: &HostedNode, key: &vera_embedded::PublicKey) -> bool {
    let listed = <[u8; 32]>::try_from(key.as_ref()).expect("transport key");
    node.devices()
        .await
        .is_ok_and(|devices| devices.listed().any(|device| device == listed))
}

/// A host that crashed or dropped its wait after sending a device change
/// sends it again. The first send applied and took the request's
/// administrative sequence, so Vera refuses the second; the device list
/// shows the change, and the resend returns as applied. A refused request
/// whose change the list does not show still fails, also a removal of a
/// device the list never held.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
async fn a_device_change_sent_again_after_it_applied_returns_as_applied() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let key = vera_embedded::DeviceKey::generate()
        .expect("transport key")
        .public_key();
    let request = node
        .device_request(DeviceChange::Add(key.clone()), now() + 300)
        .await
        .expect("request");
    let added = approved(request.clone());

    // The first send's wait is dropped once the change is visible, as a
    // host that stopped waiting does; it may also have returned first.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let visible = async {
        while !lists(&node, &key).await {
            assert!(std::time::Instant::now() < deadline, "the device is listed");
            edge.sleep(Duration::from_millis(50)).await;
        }
    };
    futures::future::select(
        std::pin::pin!(node.administer(&added)),
        std::pin::pin!(visible),
    )
    .await;
    assert!(lists(&node, &key).await);

    node.administer(&added)
        .await
        .expect("a resend of an applied change returns as applied");
    assert!(lists(&node, &key).await);

    // A removal under the sequence the addition took is refused, and the
    // list, which still holds the device, does not show it.
    let removal = approved(vera_embedded::AdministrativeRequest {
        command: vera_embedded::AdministrativeCommand::RemoveDevice(
            <[u8; 32]>::try_from(key.as_ref()).expect("transport key"),
        ),
        ..request.clone()
    });
    let refused = node
        .administer(&removal)
        .await
        .expect_err("a removal at a taken sequence");
    assert!(
        matches!(refused, Error::Host(HostError::AdministrationRefused(_))),
        "{refused}"
    );
    assert!(lists(&node, &key).await);

    // Nor is a removal, under that sequence, of a device the list never
    // held: the list does not hold it, but nothing removed it.
    let never = vera_embedded::DeviceKey::generate()
        .expect("transport key")
        .public_key();
    let unlisted = approved(vera_embedded::AdministrativeRequest {
        command: vera_embedded::AdministrativeCommand::RemoveDevice(
            <[u8; 32]>::try_from(never.as_ref()).expect("transport key"),
        ),
        ..request
    });
    let refused = node
        .administer(&unlisted)
        .await
        .expect_err("a removal of a device never listed, at a taken sequence");
    assert!(
        matches!(refused, Error::Host(HostError::AdministrationRefused(_))),
        "{refused}"
    );
    node.stop().await.expect("stop");
}

#[nuclei::test]
async fn sealed_bulletin_opt_in_survives_a_hosted_restart() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut sealed = config(directory.path());
    sealed.deployment.sealed_bulletin = true;
    let first = HostedNode::start(sealed.clone(), &edge).await.unwrap();
    let genesis = first.genesis_id();
    first.stop().await.unwrap();

    assert!(matches!(
        HostedNode::start(config(directory.path()), &edge).await,
        Err(Error::Host(HostError::Start(
            vera_node::EmbedError::Deployment(vera_node::SoloError::Mismatch(
                "sealed bulletin setting"
            ))
        )))
    ));
    let reopened = HostedNode::start(sealed, &edge).await.unwrap();
    assert_eq!(reopened.genesis_id(), genesis);
    reopened.stop().await.unwrap();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_hybrid_worker_signing")]
async fn staged_hybrid_worker_activates_only_after_certified_enrollment() {
    Box::pin(staged_hybrid_worker_lifecycle()).await;
}

async fn staged_hybrid_worker_lifecycle() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(config(&directory.path().join("vera")), &edge)
        .await
        .expect("hosted node");
    let keyring = Arc::new(
        keyring::FileKeyring::open(directory.path().join("keys"), b"test-password").unwrap(),
    );
    let worker_dir = directory.path().join("worker");
    let open_worker =
        || NativeWorker::open_with_keyring(&worker_dir, keyring.clone(), DEPLOYMENT).unwrap();
    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let connect = |worker| {
        VeraRsProvider::with_transition(
            transport.clone(),
            transport.clone(),
            node.home_trust().expect("home trust"),
            std::sync::Arc::new(
                vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
            ),
            worker,
            &tuning,
            None,
            &edge,
        )
    };
    let provider = Arc::new(
        connect(open_worker())
            .await
            .expect("provider before staging"),
    );
    let document_acp = vera::VeraDocumentACP::new(provider.clone());
    let change = document_acp.stage_hybrid_worker().await.unwrap();
    drop(document_acp);
    drop(provider);

    let provider = Arc::new(
        connect(open_worker())
            .await
            .expect("provider before enrollment"),
    );
    let document_acp = vera::VeraDocumentACP::new(provider.clone());
    let repeated = document_acp.stage_hybrid_worker().await.unwrap();
    assert_eq!(repeated.public_key, change.public_key);
    provider.create_policy(POLICY, None).await.unwrap();
    drop(document_acp);
    drop(provider);

    let mut rotation = change.clone();
    rotation.expected_generation = 1;
    assert!(node
        .hybrid_enrollment_request(rotation, now() + 300)
        .await
        .is_err());
    let expires_at = now() + 300;
    let request = node
        .hybrid_enrollment_request(change.clone(), expires_at)
        .await
        .expect("enrollment request");
    assert_eq!(request.genesis_id, node.genesis_id());
    assert_eq!(request.expires_at, expires_at);
    let sequence = request.sequence;
    node.administer(&approved(request))
        .await
        .expect("operator enrollment");
    let refreshed = node
        .hybrid_enrollment_request(change, expires_at)
        .await
        .expect("next administrative sequence");
    assert_eq!(refreshed.sequence, sequence + 1);

    let provider = connect(open_worker())
        .await
        .expect("provider after enrollment");
    provider
        .create_policy(&POLICY.replace("name: hosted", "name: hybrid"), None)
        .await
        .expect("approved hybrid write");
    let document_acp = vera::VeraDocumentACP::new(Arc::new(provider));
    let first_generation = std::num::NonZeroU64::MIN;
    let rotation = document_acp
        .stage_hybrid_worker_rotation(first_generation)
        .await
        .unwrap();
    assert_eq!(rotation.expected_generation, 1);
    assert_ne!(rotation.public_key, repeated.public_key);
    drop(document_acp);

    let provider = Arc::new(
        connect(open_worker())
            .await
            .expect("reopen before rotation"),
    );
    let document_acp = vera::VeraDocumentACP::new(provider.clone());
    let restaged = document_acp
        .stage_hybrid_worker_rotation(first_generation)
        .await
        .unwrap();
    assert_eq!(restaged.public_key, rotation.public_key);
    let mut wrong_replacement = rotation.clone();
    wrong_replacement.public_key = repeated.public_key;
    assert!(document_acp
        .rotate_hybrid_worker(&wrong_replacement)
        .await
        .is_err());
    provider
        .create_policy(
            &POLICY.replace("name: hosted", "name: before_rotation"),
            None,
        )
        .await
        .expect("first key still signs after staging its replacement");
    document_acp
        .rotate_hybrid_worker(&rotation)
        .await
        .expect("certified rotation");
    document_acp
        .rotate_hybrid_worker(&rotation)
        .await
        .expect("recover the applied rotation");
    drop(document_acp);
    drop(provider);

    let provider = Arc::new(
        connect(open_worker())
            .await
            .expect("activate the certified replacement"),
    );
    let document_acp = vera::VeraDocumentACP::new(provider.clone());
    assert!(document_acp
        .stage_hybrid_worker_rotation(first_generation)
        .await
        .is_err());
    provider
        .create_policy(
            &POLICY.replace("name: hosted", "name: after_rotation"),
            None,
        )
        .await
        .expect("generation two signs after restart");
    drop(document_acp);
    drop(provider);
    use keyring::Keyring as _;
    let staged_name = keyring
        .list()
        .unwrap()
        .into_iter()
        .find(|name| name.starts_with("vera-mldsa65-") && name.ends_with("-2"))
        .expect("staged generation two key");
    keyring.set(&staged_name, &[0x55; 32]).unwrap();
    assert!(matches!(
        connect(open_worker()).await,
        Err(vera::ProviderError::Unavailable(message))
            if message.contains("does not match its certified binding")
    ));

    node.stop().await.unwrap();
}

/// A backup the account key listed enrolls the voter key it generated in its
/// own directory, and its active device applies the enrollment. No key
/// moves: the active device keeps its own voter key and the backup holds
/// one seed. Within the epoch of the enrollment the key does not count yet,
/// so a takeover is refused with `NotListed` and the backup runs on.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
async fn a_listed_backup_enrolls_its_own_voter_key() {
    use vera_embedded::{DeviceKey, HostDevice, Switching, TermRefusal};

    let active_dir = tempfile::tempdir().unwrap();
    let backup_dir = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let creator = DeviceKey::generate().unwrap();
    let joining = DeviceKey::generate().unwrap();

    let mut settings = config(active_dir.path());
    settings.deployment.devices.push(creator.public_key());
    settings.device = HostDevice::Active {
        record: None,
        switching: Some(Switching::new(creator.clone(), Vec::new())),
    };
    let active = HostedNode::start(settings, &edge).await.unwrap();
    let request = active
        .device_request(DeviceChange::Add(joining.public_key()), now() + 300)
        .await
        .unwrap();
    active.administer(&approved(request)).await.unwrap();
    active
        .set_devices(vec![vera_embedded::Device {
            key: joining.public_key(),
            address: "127.0.0.1:1".parse().unwrap(),
        }])
        .await
        .unwrap();

    let mut settings = config(backup_dir.path());
    settings.device = HostDevice::Backup {
        record: active.record().to_vec(),
        active: active.consensus_addr(),
        switching: Some(Switching::new(
            joining.clone(),
            vec![vera_embedded::Device {
                key: creator.public_key(),
                address: active.consensus_addr(),
            }],
        )),
    };
    let backup = HostedNode::start(settings, &edge).await.unwrap();
    let listed = <[u8; 32]>::try_from(joining.public_key().as_ref()).unwrap();
    let request = loop {
        // The backup signs against the admission its own state holds.
        match backup.voter_enrollment_request(now() + 300).await {
            Ok(request) => break request,
            Err(_)
                if !backup
                    .devices()
                    .await
                    .is_ok_and(|set| set.listed().any(|d| d == listed)) =>
            {
                edge.sleep(Duration::from_millis(100)).await;
            }
            Err(error) => panic!("{error}"),
        }
    };
    let sequence = request.sequence;
    assert_eq!(
        active.device_voter_status(&listed).await.unwrap(),
        (sequence, false)
    );
    active.administer(&approved(request)).await.unwrap();
    assert_eq!(
        active.device_voter_status(&listed).await.unwrap(),
        (sequence + 1, true)
    );

    let seeds = |directory: &Path| {
        std::fs::read_dir(directory.join("mldsa65-voters"))
            .map(Iterator::count)
            .unwrap_or(0)
    };
    assert_eq!(seeds(backup_dir.path()), 1);
    assert_eq!(seeds(active_dir.path()), 1);

    let change = backup.takeover_change().await.unwrap();
    let certificate = vera_embedded::TermCertificate::by_operators(
        change,
        vec![vera_client::term::approve_term(&change, 0, &account()).unwrap()],
    );
    let refused = backup
        .take_over(certificate)
        .await
        .expect_err("the key counts from the next epoch");
    let Error::Host(refused) = refused else {
        panic!("expected a host error, got {refused}");
    };
    assert!(
        matches!(refused.term_refusal(), Some(TermRefusal::NotListed { .. })),
        "{refused}"
    );
    assert!(refused.node_runs());
    assert!(!backup.is_active().await);

    backup.stop().await.unwrap();
    active.stop().await.unwrap();
}

#[nuclei::test]
#[ignore = "Finalizes 65 short epochs; nightly Vera feature tests"]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
async fn a_cold_host_verifies_committee_history_before_its_first_device_change() {
    use vera_embedded::{DeviceKey, HostDevice, Switching};
    use vera_node::{EmbeddedNode, SoloGenesis};

    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let creator = DeviceKey::generate().unwrap();
    let mut settings = config(directory.path());
    let identity = SoloGenesis {
        blocks_per_epoch: support::BLOCKS_PER_EPOCH,
        sealed_bulletin: false,
        chain_id: DEPLOYMENT,
        operators: serde_json::from_value(serde_json::json!({
            "threshold": 1,
            "keys": [ACCOUNT_KEY],
        }))
        .unwrap(),
        timestamp: settings.deployment.created,
        policies: Vec::new(),
        devices: vec![creator.public_key()],
    };
    let record = support::home(&identity, &[directory.path()]);
    let switching = Switching::new(creator, Vec::new());
    let mut seed = support::validating(directory.path(), &record, settings.listen);
    seed.switching = Some(switching.clone());
    seed.pacing = None;
    let node = EmbeddedNode::start(seed).await.unwrap();
    let rpc = node.rpc();
    edge.timeout(Duration::from_secs(1_200), async {
        let mut headers = rpc
            .subscribe("vera_subscribeHeaders", Vec::new(), 128)
            .await
            .expect("finalized header subscription");
        loop {
            let status: vera_jsonrpc::NodeStatus = rpc.call_empty("vera_nodeStatus").await.unwrap();
            if status.finalized_epoch.is_some_and(|epoch| epoch >= 65) {
                break;
            }
            headers
                .next::<vera_domain::GossipHeader>()
                .await
                .expect("finalized header stream ended")
                .expect("finalized header");
        }
    })
    .await
    .expect("65 epochs finalized");
    let genesis = node.genesis_id().0;
    node.stop().await.unwrap();

    settings.device = HostDevice::Active {
        record: Some(record),
        switching: Some(switching),
    };
    let host = HostedNode::start(settings, &edge).await.unwrap();
    assert_eq!(host.genesis_id(), genesis);
    let joining = DeviceKey::generate().unwrap().public_key();
    let request = host
        .device_request(DeviceChange::Add(joining.clone()), now() + 300)
        .await
        .unwrap();
    host.administer(&approved(request)).await.unwrap();
    assert!(lists(&host, &joining).await);
    host.stop().await.unwrap();
}

async fn idle_provider(node: &HostedNode, directory: &Path, edge: &edge::Edge) -> VeraRsProvider {
    open_idle(node, directory, edge, None).await
}

async fn open_idle(
    node: &HostedNode,
    directory: &Path,
    edge: &edge::Edge,
    proofs: Option<Arc<dyn vera::vera_rs::AcpTransport>>,
) -> VeraRsProvider {
    let tuning = AcpTuning {
        trust_period: Duration::from_secs(15),
        ..Default::default()
    };
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let keyring =
        keyring::FileKeyring::open(directory.join("keys"), b"test-password").expect("keyring");
    let worker =
        NativeWorker::open(&directory.join("worker"), &keyring, DEPLOYMENT).expect("worker");
    VeraRsProvider::with_transition(
        transport.clone(),
        proofs.unwrap_or(transport),
        node.home_trust().expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        worker,
        &tuning,
        None,
        edge,
    )
    .await
    .expect("provider")
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
async fn idle_local_home_refreshes_without_finalizing_a_block() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut host = config(&directory.path().join("vera"));
    host.device = vera_embedded::HostDevice::Active {
        record: None,
        switching: None,
    };
    let node = HostedNode::start(host.clone(), &edge).await.unwrap();
    assert_eq!(node.chain_id(), DEPLOYMENT);
    let provider = idle_provider(&node, directory.path(), &edge).await;
    let policy = provider.create_policy(POLICY, None).await.expect("policy");
    let owner = provider.self_did().expect("actor DID");
    let delegation = provider
        .create_bearer_token(&owner)
        .await
        .expect("delegation");
    provider
        .register_object(&delegation, &policy, "document", "first", &[])
        .await
        .expect("registration");
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .expect("permission proof"));

    let height = provider.acp_light_client_status().unwrap().height;
    edge.sleep(Duration::from_secs(17)).await;
    assert!(provider.decision_state().is_none());
    assert!(provider
        .query_policy_current(&policy)
        .await
        .unwrap()
        .is_some());
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .unwrap());
    assert_eq!(provider.acp_light_client_status().unwrap().height, height);
    drop(provider);
    node.stop().await.unwrap();
    drop(node);

    let node = HostedNode::start(host, &edge).await.unwrap();
    let holder = Arc::new(idle::StartingHolder {
        transport: node.transport(AcpTuning::default().request_timeout),
        challenges: Default::default(),
    });
    let provider = open_idle(&node, directory.path(), &edge, Some(holder.clone())).await;
    assert!(holder.challenges.load(std::sync::atomic::Ordering::Relaxed) >= 2);
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .unwrap());
    assert_eq!(provider.acp_light_client_status().unwrap().height, height);
    node.stop().await.unwrap();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
async fn idle_backup_refreshes_a_verified_read_through_the_holder() {
    use vera_embedded::{Device, DeviceKey, HostDevice, Switching};
    let edge = edge::testing::edge();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    let addresses = [
        edge::testing::reserved_loopback(),
        edge::testing::reserved_loopback(),
    ];
    let identity = vera_node::SoloGenesis {
        blocks_per_epoch: support::BLOCKS_PER_EPOCH,
        sealed_bulletin: false,
        chain_id: DEPLOYMENT,
        operators: serde_json::from_value(serde_json::json!({"threshold":1,"keys":[ACCOUNT_KEY]}))
            .unwrap(),
        timestamp: now(),
        policies: Vec::new(),
        devices: keys.iter().map(DeviceKey::public_key).collect(),
    };
    let record = support::home(&identity, &[first.path(), second.path()]);
    let switching = |i: usize| {
        let mut settings = Switching::new(
            keys[i].clone(),
            vec![Device {
                key: keys[1 - i].public_key(),
                address: addresses[1 - i],
            }],
        );
        settings.freshness = Duration::from_secs(10);
        Some(settings)
    };
    let mut host = config(first.path());
    host.listen = addresses[0];
    host.device = HostDevice::Active {
        record: Some(record.clone()),
        switching: switching(0),
    };
    let active = HostedNode::start(host, &edge).await.unwrap();
    let writer = idle_provider(&active, first.path(), &edge).await;
    let policy = writer.create_policy(POLICY, None).await.unwrap();
    let owner = writer.self_did().unwrap();
    let token = writer.create_bearer_token(&owner).await.unwrap();
    writer
        .register_object(&token, &policy, "document", "shared", &[])
        .await
        .unwrap();

    let mut host = config(second.path());
    host.listen = addresses[1];
    host.device = HostDevice::Backup {
        record,
        active: addresses[0],
        switching: switching(1),
    };
    let backup = HostedNode::start(host, &edge).await.unwrap();
    let reader = idle_provider(&backup, second.path(), &edge).await;
    let read = async || {
        reader
            .verify_access(&policy, "document", "shared", "read", &owner)
            .await
            .unwrap()
    };
    assert!(read().await);
    let tip = reader.acp_light_client_status().unwrap().height;
    edge.sleep(Duration::from_secs(17)).await;
    assert!(reader.decision_state().is_none());
    assert!(reader
        .query_policy_current(&policy)
        .await
        .unwrap()
        .is_some());
    assert!(read().await);
    assert_eq!(reader.acp_light_client_status().unwrap().height, tip);
    backup.stop().await.unwrap();
    active.stop().await.unwrap();
}
