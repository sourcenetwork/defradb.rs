//! Which reads the requests waiting on a backup refuse.

use super::super::effect::{effect_of, Effect};
use super::super::fixtures::{
    archive, confirmed, grant, listed, register, revoke, token, wire, wire_in, OTHER_POLICY, OWNER,
    POLICY, READER,
};
use super::*;
use crate::SubjectRef;

fn waiting(entries: &[Vec<u8>], from: u64) -> Deferral {
    let directory = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    for (height, wire) in entries.iter().enumerate() {
        journal
            .record(&confirmed(wire.clone(), height as u64))
            .unwrap();
    }
    Deferral::of(2, &journal, from).unwrap()
}

fn of(policy: &str) -> ReadScope<'_> {
    ReadScope::Policy { policy }
}

#[test]
fn a_waiting_request_refuses_every_read_of_its_policy_and_none_of_another() {
    let reader = SubjectRef::Actor(READER.into());
    let deferral = waiting(
        &[
            wire_in(0, OTHER_POLICY, "kept", register(), &token(OWNER)),
            wire(1, "voided", register()),
            wire(2, "voided", grant(&reader)),
        ],
        1,
    );
    assert_eq!((deferral.term(), deferral.requests()), (2, 2));
    assert!(deferral.covers(&of(POLICY)));
    assert!(
        deferral.covers(&of(&format!("0x{}", POLICY.to_uppercase()))),
        "a policy ID is read in any spelling"
    );
    assert!(
        !deferral.covers(&of(OTHER_POLICY)),
        "a request the term kept waits for nothing"
    );
    assert!(!deferral.covers(&ReadScope::Unscoped));
}

#[test]
fn a_waiting_revocation_or_archive_refuses_reads_of_its_policy() {
    let reader = SubjectRef::Actor(READER.into());
    for taken_away in [wire(0, "voided", revoke(&reader)), archive(0, "voided")] {
        let deferral = waiting(&[taken_away], 0);
        assert!(deferral.covers(&of(POLICY)));
        assert!(!deferral.covers(&of(OTHER_POLICY)));
    }
    assert!(
        deferral_refusal_names_the_backup(),
        "the refusal says why the read waits"
    );
}

fn deferral_refusal_names_the_backup() -> bool {
    let deferral = waiting(&[archive(0, "voided")], 0);
    let ProviderError::Unavailable(reason) = deferral.refusal() else {
        return false;
    };
    reason.contains("backup") && reason.contains("1 requests") && reason.contains("term 2")
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_waiting_registration_list_refuses_reads_of_its_policy() {
    let list = listed(0, &["listed-a", "listed-b"]);
    assert!(matches!(
        effect_of(&list),
        Effect::Batched(ref registrations, 0) if registrations.len() == 2
    ));
    let deferral = waiting(&[list], 0);
    assert_eq!(deferral.requests(), 1);
    assert!(
        deferral.covers(&of(POLICY)),
        "a read of an object a waiting registration list registers waits"
    );
    assert!(!deferral.covers(&of(OTHER_POLICY)));
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_change_an_earlier_term_left_owed_joins_the_scope() {
    let directory = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    let reader = SubjectRef::Actor(READER.into());
    let Effect::Owed(earlier) = effect_of(&wire_in(
        0,
        OTHER_POLICY,
        "earlier",
        revoke(&reader),
        &token(OWNER),
    )) else {
        panic!("a revocation is owed");
    };
    journal.handled(1, vec![earlier]).unwrap();
    journal
        .record(&confirmed(wire(1, "voided", register()), 5))
        .unwrap();
    let deferral = Deferral::of(2, &journal, 1).unwrap();
    assert_eq!(
        deferral.requests(),
        1,
        "an owed change is no signed request"
    );
    assert!(deferral.covers(&of(POLICY)));
    assert!(
        deferral.covers(&of(OTHER_POLICY)),
        "the deployment does not hold the earlier revocation either"
    );
}
