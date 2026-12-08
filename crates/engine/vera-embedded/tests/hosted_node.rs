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
#[path = "hosted_node/sealed_bulletin.rs"]
mod sealed_bulletin;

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
            sealed_bulletin: false,
            chain_id: DEPLOYMENT,
            threshold: 1,
            operator_keys: vec![ACCOUNT_KEY.to_string()],
            created: now(),
            policies: Vec::new(),
            devices: Vec::new(),
        },
        device: vera_embedded::HostDevice::Alone,
        listen: "127.0.0.1:0".parse().expect("address"),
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
    let provider = VeraRsProvider::with_transport(
        transport.clone(),
        transport,
        node.consensus_key(),
        vera::vera_rs::GenesisSource::Hosted(node.genesis_id()),
        &[42; 32],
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
    // ACP may still repeat from memory is `stopped_node_decisions.rs`'s.
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .is_err());
}

#[nuclei::test]
async fn a_retirement_wait_does_not_block_an_ordinary_stop() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    assert!(node.is_active().await);
    assert_eq!(node.planned_retirement(), None);

    let thread_watch = node.retirement_watch().expect("watch for the active node");
    let waiting = node.wait_for_planned_retirement();
    let (retired, stopped) = edge
        .timeout(Duration::from_secs(10), async {
            futures::join!(waiting, node.stop())
        })
        .await
        .expect("ordinary stop must not wait on the retirement watcher");
    assert_eq!(retired, None);
    stopped.expect("stop");
    assert_eq!(thread_watch.wait().await, None);
    assert!(node.retirement_watch().is_none());
    assert!(!node.is_active().await);
    assert!(node.complete_switch().await.is_err());
}

#[nuclei::test]
async fn a_stopped_nodes_deployment_is_reopened_by_the_next() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let first = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let key = first.consensus_key().to_owned();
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
    assert_eq!(second.consensus_key(), key);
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
    let provider = VeraRsProvider::with_transport(
        transport.clone(),
        transport.clone(),
        node.consensus_key(),
        vera::vera_rs::GenesisSource::Hosted(node.genesis_id()),
        &[42; 32],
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
    let node = HostedNode::start(config(directories[0].path()), &edge)
        .await
        .expect("hosted node");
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

/// An active device whose host holds the key material and passes no
/// switching is a lone validator: it refuses any device listed at runtime
/// and goes on serving, under the same consensus key.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn a_host_held_lone_validator_refuses_devices_and_runs_on() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut config = config(directory.path());
    let deployment = config.deployment.deal(config.listen).expect("deployment");
    config.device = vera_embedded::HostDevice::Active {
        deployment: Box::new(deployment),
        switching: None,
    };
    let node = HostedNode::start(config, &edge).await.expect("hosted node");
    let key = node.consensus_key().to_owned();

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
    assert_eq!(node.consensus_key(), key);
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
async fn staged_hybrid_worker_activates_only_after_certified_enrollment() {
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
        VeraRsProvider::with_transport(
            transport.clone(),
            transport.clone(),
            node.consensus_key(),
            vera::vera_rs::GenesisSource::Hosted(node.genesis_id()),
            &[42; 32],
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

#[nuclei::test]
async fn a_hybrid_backup_stages_and_reissues_a_distinct_finality_voter_key() {
    use commonware_codec::{Copying, DecodeExt as _};
    use vera_embedded::{DeviceKey, HostDevice, TransportSeed};

    let active_dir = tempfile::tempdir().unwrap();
    let backup_dir = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let device = DeviceKey::generate().unwrap();
    let listed: [u8; 32] = device.public_key().as_ref().try_into().unwrap();

    let validator = TransportSeed::generate().unwrap();
    let mut settings = config(active_dir.path());
    settings.deployment.devices.push(device.public_key());
    let deployment = settings
        .deployment
        .deal_with_transport(settings.listen, Some(&validator))
        .unwrap();
    settings.transport.validator = Some(validator);
    settings.device = HostDevice::Active {
        deployment: Box::new(deployment.clone()),
        switching: Some(vera_embedded::Switching::new(
            DeviceKey::generate().unwrap(),
            Vec::new(),
        )),
    };
    let active = HostedNode::start_serving(settings, Some("127.0.0.1:0".parse().unwrap()), &edge)
        .await
        .unwrap();

    let joining_seed = TransportSeed::generate().unwrap();
    let challenge = active.device_transport_context(listed).await.unwrap();
    assert_eq!(challenge.genesis_id, active.genesis_id());
    assert_eq!(challenge.device, listed);
    let enrollment = joining_seed
        .device_enrollment(
            &challenge.genesis_id,
            challenge.sequence,
            challenge.device,
            challenge.admission,
        )
        .unwrap();
    let request = active
        .device_transport_request(&enrollment, now() + 300)
        .await
        .unwrap();
    active.administer(&approved(request)).await.unwrap();
    let bytes = hex::decode(active.consensus_key()).unwrap();
    let trusted = vera_domain::ConsensusPublicKey::decode(Copying(bytes.as_slice())).unwrap();
    let evidence = active
        .device_transport_evidence(&listed, 0, &trusted)
        .await
        .unwrap();

    let mut settings = config(backup_dir.path());
    settings.device = HostDevice::Backup {
        record: deployment.record().to_vec(),
        active: active.consensus_addr(),
        switching: Some(vera_embedded::Switching::new(device, Vec::new())),
    };
    let joining_public = joining_seed.public_key();
    settings.transport.device = Some(joining_seed);
    settings.transport.proof_rpc = Some(format!("http://{}", active.rpc_addr().unwrap()));
    let backup = HostedNode::start(settings, &edge).await.unwrap();
    let proof = backup
        .device_transport_evidence(&listed, evidence.height(), &trusted)
        .await
        .unwrap();
    assert!(proof.height() >= evidence.height());

    let tuning = AcpTuning::default();
    let route = format!("http://{}", active.rpc_addr().unwrap());
    assert!(matches!(
        active.stage_voter_key(&route, None, &tuning, None).await,
        Err(vera_embedded::Error::Host(HostError::VoterStaging(reason)))
            if reason.contains("must be an embedded backup")
    ));
    let initial_sequence = active
        .device_transport_context(listed)
        .await
        .unwrap()
        .sequence;
    let staged = backup
        .stage_voter_key(&route, None, &tuning, None)
        .await
        .unwrap();
    let identity = deployment.keys().public_key();
    let identity_bytes: [u8; 32] = identity.as_ref().try_into().unwrap();
    let address = vera_node::validator_address(&identity);
    assert_eq!(staged.enrollment.identity, identity_bytes);
    assert_ne!(staged.enrollment.identity, listed);
    assert_ne!(staged.enrollment.public_key, joining_public);
    assert_eq!(staged.enrollment.address, address.0);
    assert_eq!(
        active
            .device_transport_context(listed)
            .await
            .unwrap()
            .sequence,
        initial_sequence
    );

    let other = DeviceKey::generate().unwrap().public_key();
    let change = active
        .device_request(DeviceChange::Add(other), now() + 300)
        .await
        .unwrap();
    active.administer(&approved(change)).await.unwrap();
    let reissued = backup
        .stage_voter_key(&route, None, &tuning, Some(staged.key_id.0))
        .await
        .unwrap();
    assert_eq!(reissued.key_id, staged.key_id);
    assert_eq!(reissued.enrollment.public_key, staged.enrollment.public_key);
    assert_eq!(reissued.enrollment.admission, staged.enrollment.admission);
    assert_eq!(
        active
            .device_transport_context(listed)
            .await
            .unwrap()
            .sequence,
        initial_sequence + 1
    );

    let seeds = backup_dir.path().join("mldsa65-voters");
    assert_eq!(std::fs::read_dir(&seeds).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let path = seeds.join(format!("{}.seed", hex::encode(staged.key_id)));
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(!active_dir.path().join("mldsa65-voters").exists());

    assert!(!active_dir.path().join("mldsa65-transport").exists());
    assert!(!backup_dir.path().join("mldsa65-transport").exists());
    backup.stop().await.unwrap();
    active.stop().await.unwrap();
}
