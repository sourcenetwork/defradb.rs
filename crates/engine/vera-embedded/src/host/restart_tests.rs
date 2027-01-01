use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use alloy_primitives::B256;
use vera_client::HybridRpcEndpoint;
use vera_crypto::mldsa65::SigningKey;
use vera_domain::{HybridDeviceApproval, HybridTermCertificate};
use vera_node::{DeviceKey, Switching, TransportSeed};

use super::config;
use crate::{Error, HostDevice, HostError, HostedNode};

/// Renew the creator's term with two enrolled devices. Both approvals use
/// the real cut, so the restarted node can sign a route as the term holder.
pub(in crate::host) async fn stopped_hybrid_holder(
    directory: &Path,
    edge: &edge::Edge,
) -> HostedNode {
    let creator = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let creator_seed = TransportSeed::generate().unwrap();
    let other_seed = TransportSeed::generate().unwrap();
    let mut settings = config(directory);
    settings.deployment.devices = vec![creator.public_key(), other.public_key()];
    settings.device = HostDevice::Active {
        record: None,
        switching: Some(Switching::new(creator.clone(), Vec::new())),
    };
    settings.transport.device = Some(creator_seed.clone());
    let host = HostedNode::start_serving(settings, Some(edge::testing::reserved_loopback()), edge)
        .await
        .expect("active host");

    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 300;
    let mut enrolled = Vec::new();
    for (identity, seed) in [(&creator, &creator_seed), (&other, &other_seed)] {
        let device: [u8; 32] = identity.public_key().as_ref().try_into().unwrap();
        let context = host.device_transport_context(device).await.unwrap();
        let enrollment = seed
            .device_enrollment(
                &context.genesis_id,
                context.sequence,
                device,
                context.admission,
            )
            .unwrap();
        let request = host
            .device_transport_request(&enrollment, expires)
            .await
            .unwrap();
        let mut secret = [0; 32];
        secret[31] = 1;
        let account = vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap();
        let approval =
            vera_client::administration::approve_administration(&request, 0, &account).unwrap();
        host.administer(&crate::SignedAdministrativeRequest {
            request,
            approvals: vec![approval],
        })
        .await
        .expect("certified device enrollment");
        enrolled.push((B256::from(device), context.admission, identity, seed));
    }

    let change = host
        .hand_over(&creator.public_key())
        .await
        .expect("freeze the cut");
    enrolled.sort_by_key(|(device, ..)| *device);
    assert!(matches!(
        host.approve_term(&change).await,
        Err(Error::Host(error)) if matches!(error.term_refusal(), Some(vera_node::TermRefusal::Policy(_)))
    ));
    let mut foreign_cut = change;
    foreign_cut.cut.block ^= B256::repeat_byte(1);
    assert!(host
        .hybrid_term_evidence(&foreign_cut, &[change.holder.0])
        .await
        .is_err());
    let unlisted = DeviceKey::generate().unwrap().public_key();
    assert!(host
        .hybrid_term_evidence(&change, &[unlisted.as_ref().try_into().unwrap()])
        .await
        .is_err());
    let mut approvals = Vec::new();
    for (device, admission, identity, seed) in &enrolled {
        let approval = if *device == change.holder {
            let evidence = host
                .hybrid_term_evidence(&change, &[device.0])
                .await
                .unwrap();
            host.approve_hybrid_term(&change, evidence).await.unwrap()
        } else {
            HybridDeviceApproval::sign(
                identity
                    .encode()
                    .as_slice()
                    .try_into()
                    .expect("32-byte device seed"),
                &change,
                *admission,
                &SigningKey::from_seed(&seed.encode()),
                &mut rand::rngs::SysRng,
            )
            .unwrap()
        };
        host.verify_hybrid_approval(&change, &approval)
            .await
            .unwrap();
        approvals.push(approval);
    }
    let mut wrong_admission = approvals[0].clone();
    wrong_admission.admission += 1;
    assert!(host
        .verify_hybrid_approval(&change, &wrong_admission)
        .await
        .is_err());
    assert!(host
        .certify_hybrid_term(HybridTermCertificate {
            change,
            devices: vec![approvals[0].clone()],
        })
        .await
        .is_err());
    approvals.reverse();
    let authorization = host
        .certify_hybrid_term(HybridTermCertificate {
            change,
            devices: approvals,
        })
        .await
        .expect("certified hybrid quorum");
    assert!(authorization.rpc.is_none());
    host.take_over(authorization)
        .await
        .expect("accepted hybrid term");
    assert_eq!(host.accepted_term_change().await.unwrap(), Some(change));
    assert!(host.term_certificate().await.unwrap().is_none());
    assert_eq!(host.accepted_holder().await.unwrap(), Some(change.holder));
    assert_eq!(host.term().await.unwrap(), change.term);
    let node = host.held.replace().await.node.take().expect("active slot");
    node.stop().await.expect("stop the old node");
    host
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn a_device_with_no_enrolled_transport_can_still_approve_a_classical_term() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let creator = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let mut settings = config(directory.path());
    settings.deployment.devices = vec![creator.public_key()];
    settings.device = HostDevice::Active {
        record: None,
        switching: Some(Switching::new(creator.clone(), Vec::new())),
    };
    let host = HostedNode::start(settings, &edge).await.unwrap();
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 300;
    let request = host
        .device_request(crate::DeviceChange::Add(other.public_key()), expires)
        .await
        .unwrap();
    let mut secret = [0; 32];
    secret[31] = 1;
    let account = vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap();
    let approval =
        vera_client::administration::approve_administration(&request, 0, &account).unwrap();
    host.administer(&crate::SignedAdministrativeRequest {
        request,
        approvals: vec![approval],
    })
    .await
    .unwrap();
    let change = host.hand_over(&creator.public_key()).await.unwrap();
    let device = creator.public_key();
    assert!(!host
        .device_transport_enrolled_at_least(&device.as_ref().try_into().unwrap(), change.cut.height)
        .await
        .unwrap());
    // A future cut has no proof on this idle home. Refusal must not
    // consume the vote for the same term at the certified cut.
    let mut unavailable = change;
    unavailable.cut.height += 1;
    assert!(matches!(
        host.approve_term(&unavailable).await,
        Err(Error::Host(HostError::Administration(message)))
            if message.starts_with("vera_getCurrentRecordProof:")
    ));
    let approval = host.approve_term(&change).await.unwrap();
    assert_eq!(host.approve_term(&change).await.unwrap(), approval);
    let mut conflicting = change;
    conflicting.cut.height -= 1;
    assert!(matches!(host.approve_term(&conflicting).await,
        Err(Error::Host(error)) if matches!(error.term_refusal(), Some(vera_node::TermRefusal::Approved(approved)) if **approved == change)
    ));
    host.stop().await.unwrap();
}

/// A restart listens where the first node bound, not where the host was
/// configured to listen. A port-0 configuration would otherwise bind a new
/// port on every switch, leaving the account's other devices dialing the old
/// one.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn a_restart_binds_the_first_nodes_address_when_configured_for_port_zero() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut host = stopped_hybrid_holder(directory.path(), &edge).await;
    let first = host.consensus_addr();
    assert_ne!(first.port(), 0, "the first node bound a port");
    // A host whose first node was asked for port 0 keeps that configuration,
    // while the address it bound is concrete. The restart must use the bound
    // address, not bind another port.
    host.config.listen = "127.0.0.1:0".parse().expect("address");
    let restarted = host.complete_switch().await;
    let rebound = host.consensus_addr();
    host.stop().await.expect("stop");
    restarted.expect("restart the hybrid term");
    assert_eq!(rebound, first);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn a_restart_publishes_the_reopened_nodes_terms() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut host = stopped_hybrid_holder(directory.path(), &edge).await;
    host.finality = crate::host::finality::HomeFinality::new(
        crate::host::voter::trust(&host.record, host.genesis_id).unwrap(),
    );
    assert!(host.home_trust().unwrap().home_terms().newest().is_none());
    host.complete_switch().await.unwrap();
    assert_eq!(
        host.home_trust()
            .unwrap()
            .home_terms()
            .newest()
            .unwrap()
            .term,
        host.term().await.unwrap()
    );
    host.stop().await.unwrap();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_hybrid_route")]
async fn a_restart_restores_the_shared_endpoint_on_the_new_node() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = stopped_hybrid_holder(directory.path(), &edge).await;
    let endpoint = HybridRpcEndpoint::new("http://127.0.0.1:1/", host.genesis_id().into()).unwrap();
    let host = host.with_hybrid_rpc(endpoint.clone());

    host.complete_switch()
        .await
        .expect("restart the hybrid term");
    assert_eq!(host.term().await.unwrap(), 1);
    assert_eq!(host.accepted_term_change().await.unwrap().unwrap().term, 1);
    let listener = host.rpc_addr().expect("RPC listener");
    assert_eq!(endpoint.url().as_str(), format!("http://{listener}/"));
    host.stop().await.expect("stop");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_hybrid_route")]
async fn a_failed_route_restore_stops_the_restarted_node() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = stopped_hybrid_holder(directory.path(), &edge).await;
    let other_genesis = B256::from(host.genesis_id()) ^ B256::repeat_byte(1);
    let endpoint = HybridRpcEndpoint::new("http://127.0.0.1:1/", other_genesis).unwrap();
    let host = host.with_hybrid_rpc(endpoint);

    let error = host
        .complete_switch()
        .await
        .expect_err("refuse the foreign route");
    assert!(
        matches!(&error, Error::Host(start @ HostError::Start(_)) if !start.node_runs()),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("RPC route names another deployment"),
        "{error}"
    );
    assert!(host.held.read().await.node.is_none());
    edge.timeout(
        std::time::Duration::from_secs(10),
        super::super::release::released(directory.path(), &edge),
    )
    .await
    .expect("the stopped node released its directory")
    .expect("the directory claim can be probed");
    host.stop().await.expect("stop");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn account_takeover_after_a_hybrid_term() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = stopped_hybrid_holder(directory.path(), &edge).await;
    host.complete_switch().await.unwrap();
    let change = host
        .hand_over(&host.config.deployment.devices[0])
        .await
        .unwrap();
    let mut secret = [0; 32];
    secret[31] = 1;
    let key = vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap();
    let approval = vera_client::term::approve_term(&change, 0, &key).unwrap();
    host.take_over(vera_domain::TermCertificate::by_operators(
        change,
        vec![approval],
    ))
    .await
    .unwrap();
    assert_eq!(host.accepted_term_change().await.unwrap(), Some(change));
    host.stop().await.unwrap();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn stopping_interrupts_administrative_catch_up() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start_serving(config(directory.path()), None, &edge)
        .await
        .unwrap();
    let rpc = host.rpc().await.unwrap();
    let held = host.held.replace().await;
    let catch_up = host.catch_up_for_administration(&rpc);
    futures::pin_mut!(catch_up);
    assert!(futures::poll!(&mut catch_up).is_pending());
    host.stopping.set();
    assert!(matches!(
        catch_up.await,
        Err(Error::Host(HostError::NotRunning))
    ));
    drop(held);
    host.stop().await.unwrap();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn administrative_catch_up_observes_the_start_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut host = HostedNode::start_serving(config(directory.path()), None, &edge)
        .await
        .unwrap();
    let rpc = host.rpc().await.unwrap();
    host.start_deadline = std::time::Duration::from_millis(100);
    let held = host.held.replace().await;
    assert!(matches!(host.catch_up_for_administration(&rpc).await,
        Err(Error::Host(HostError::Trust(reason))) if reason.contains("did not catch up")));
    drop(held);
    host.stop().await.unwrap();
}
