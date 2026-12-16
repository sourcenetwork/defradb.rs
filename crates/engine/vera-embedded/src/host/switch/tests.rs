//! Which switch the node a switch did not return has made.

use vera_domain::{TermChange, TermCut};

use super::super::HostDevice;
use super::committed;

fn change(term: u64) -> TermChange {
    TermChange {
        genesis_id: [1; 32].into(),
        term,
        holder: [2; 32].into(),
        cut: TermCut {
            height: 7,
            block: [3; 32].into(),
        },
    }
}

fn active() -> HostDevice {
    HostDevice::Active {
        record: None,
        switching: None,
    }
}

fn backup() -> HostDevice {
    HostDevice::Backup {
        record: Vec::new(),
        active: "127.0.0.1:1".parse().expect("address"),
        switching: None,
    }
}

#[test]
fn a_refused_certificate_of_an_earlier_term_is_no_commit() {
    // A device active in term 2 refuses a take-over certificate of term 1:
    // its term is above the certificate's and its role is the one the
    // take-over heads to, but the slot must keep the role it last accepted.
    assert!(!committed(Some(&change(2)), false, &change(1), &active()));
    assert!(!committed(Some(&change(2)), true, &change(1), &backup()));
}

#[test]
fn the_accepted_certificate_in_the_role_it_names_is_a_commit() {
    assert!(committed(Some(&change(2)), false, &change(2), &active()));
    assert!(committed(Some(&change(2)), true, &change(2), &backup()));
    assert!(committed(
        Some(&change(2)),
        false,
        &change(2),
        &HostDevice::Alone
    ));
}

#[test]
fn the_accepted_certificate_in_the_other_role_is_no_commit() {
    assert!(!committed(Some(&change(2)), true, &change(2), &active()));
    assert!(!committed(Some(&change(2)), false, &change(2), &backup()));
}

#[test]
fn a_node_without_a_certificate_has_made_no_switch() {
    assert!(!committed(None, false, &change(1), &active()));
    assert!(!committed(None, true, &change(1), &backup()));
}

#[test]
fn an_accepted_change_at_a_different_cut_is_no_commit() {
    let accepted = change(2);
    let mut attempted = accepted;
    attempted.cut.block = [4; 32].into();

    assert!(!committed(Some(&accepted), false, &attempted, &active()));
    assert!(!committed(Some(&accepted), true, &attempted, &backup()));
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
async fn a_cancelled_switch_publishes_the_running_nodes_terms() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let mut host =
        crate::host::tests::restart::stopped_hybrid_holder(directory.path(), &edge).await;
    host.complete_switch().await.unwrap();
    host.finality = crate::host::finality::HomeFinality::new(
        crate::host::voter::trust(&host.record, host.genesis_id).unwrap(),
    );
    let slot = host.held.replace().await;
    let device = slot.device.clone();
    let accepted = slot.node.as_ref().unwrap().accepted_term_change().unwrap();
    drop(super::Settling::new(
        slot,
        device,
        accepted,
        &host.link,
        &host.bound,
        &host.finality,
    ));
    assert_eq!(
        host.home_trust()
            .unwrap()
            .home_terms()
            .newest()
            .unwrap()
            .term,
        accepted.term
    );
    host.stop().await.unwrap();
}
