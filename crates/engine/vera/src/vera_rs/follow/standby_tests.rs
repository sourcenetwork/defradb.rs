//! A term checked on a device whose own node is a backup.

use std::sync::atomic::Ordering;

use super::fixtures::*;
use super::*;
use crate::SubjectRef;

fn block_on<F>(future: F) -> F::Output
where
    F: std::future::Future,
{
    futures::executor::block_on(future)
}

fn ignore(_: alloy_primitives::B256, _: bool) -> Result<(), ProviderError> {
    Ok(())
}

fn object(object: &str) -> ReadScope<'_> {
    ReadScope::Object {
        policy: POLICY,
        resource: "users",
        object,
    }
}

/// The deferral `outcome` reports, recorded as the follower does.
fn deferred(follow: &Follow, journal: &Journal, outcome: Reconciled) -> usize {
    let Reconciled::Deferred(deferral) = outcome else {
        panic!("a backup sends nothing again: {outcome:?}");
    };
    follow.update(journal);
    let requests = deferral.requests();
    follow.defer(deferral);
    requests
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_backup_keeps_what_a_term_voided_owed_and_sends_it_once_when_active() {
    let directory = tempfile::tempdir().unwrap();
    let reader = SubjectRef::Actor(READER.into());
    let kept = confirmed(wire(0, "kept", register()), 5);
    let registered = confirmed(wire(1, "voided", register()), 6);
    let granted = confirmed(wire(2, "voided", grant(&reader)), 7);
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    for confirmation in [&kept, &registered, &granted] {
        journal.record(confirmation).unwrap();
    }
    let deployment = Deployment::holding([&kept]);
    deployment.standby.store(true, Ordering::Relaxed);
    let follow = Follow::from_journal(&journal);

    let outcome = block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap();
    assert_eq!(deferred(&follow, &journal, outcome), 2);
    assert!(deployment.replayed().is_empty(), "a backup sends nothing");
    assert_eq!(
        journal.replaying(),
        Some(journal::Replaying { term: 1, from: 1 }),
        "what waits is marked in the journal"
    );
    assert_eq!(
        journal.handled_term(),
        0,
        "the term is not taken as checked"
    );
    assert_eq!(follow.owed_replays(), 2);
    assert!(
        matches!(follow.admit(1), Err(ProviderError::Unavailable(ref reason)) if reason.contains("backup")),
        "nothing is sent while the requests wait"
    );
    assert_eq!(
        follow.admit_read(1, &object("kept")).unwrap(),
        1,
        "a read that cannot see them is served, at the new term"
    );
    assert!(
        follow.admit_read(1, &object("voided")).is_err(),
        "a read of what they change waits"
    );
    assert!(
        follow.admit_read(2, &object("kept")).is_err(),
        "a later term is checked first"
    );
    assert_eq!(follow.epoch(), 1);

    // A restart forgets the deferral; the journal still marks what waits,
    // and the next check on the backup defers it again without sending.
    let restarted = Follow::from_journal(&journal);
    let outcome = block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap();
    assert_eq!(deferred(&restarted, &journal, outcome), 2);
    assert!(deployment.replayed().is_empty());

    // Active again: each request is sent once, in its order.
    deployment.standby.store(false, Ordering::Relaxed);
    let checked = block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap();
    let Reconciled::Checked { report } = checked else {
        panic!("the active device checks the term: {checked:?}");
    };
    assert!(report.owed.is_empty() && report.unrestorable.is_empty());
    assert_eq!(report.applied.len(), 2);
    assert_eq!(deployment.replayed(), vec![1, 2], "each sent once");
    restarted.update(&journal);
    assert_eq!(restarted.owed_replays(), 0);
    restarted.admit(1).expect("the checked term admits");
    restarted
        .admit_read(1, &object("voided"))
        .expect("and every read");
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_later_term_checks_what_an_earlier_one_left_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let kept = confirmed(wire(0, "kept", register()), 5);
    let voided = confirmed(wire(1, "voided", register()), 6);
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    journal.record(&kept).unwrap();
    journal.record(&voided).unwrap();
    let deployment = Deployment::holding([&kept]);
    deployment.standby.store(true, Ordering::Relaxed);
    let follow = Follow::from_journal(&journal);
    let outcome = block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap();
    deferred(&follow, &journal, outcome);

    // This device takes the deployment over again under term 2.
    deployment.standby.store(false, Ordering::Relaxed);
    let checked = block_on(reconcile(&mut journal, &deployment, 2, &mut ignore)).unwrap();
    assert!(matches!(checked, Reconciled::Checked { .. }), "{checked:?}");
    assert_eq!(deployment.replayed(), vec![1]);
    follow.update(&journal);
    assert!(!follow.is_deferred());
    assert_eq!(follow.admit(2).unwrap(), 2);
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_waiting_request_whose_authority_expired_is_reported_and_not_owed_again() {
    let directory = tempfile::tempdir().unwrap();
    let reader = SubjectRef::Actor(READER.into());
    let expiring = token_until(OWNER, 1_000);
    let registered = confirmed(wire(0, "voided", register()), 5);
    let granted = confirmed(wire_under(1, "voided", grant(&reader), &expiring), 6);
    let revoked = confirmed(wire(2, "voided", revoke(&reader)), 7);
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    for confirmation in [&registered, &granted, &revoked] {
        journal.record(confirmation).unwrap();
    }
    let deployment = Deployment::default().at(1_000).refuse(&granted);
    let checked = block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap();
    let Reconciled::Checked { report } = checked else {
        panic!("checked: {checked:?}");
    };
    assert_eq!(deployment.replayed(), vec![0, 1, 2]);
    let [report::Unrestorable::Expired { change, deadline }] = report.unrestorable.as_slice()
    else {
        panic!("the expired grant is reported: {:?}", report.unrestorable);
    };
    assert_eq!(*deadline, 1_000);
    assert!(matches!(
        change,
        effect::Lost::Relationship { add: true, .. }
    ));
    assert!(
        report
            .owed
            .iter()
            .all(|lost| !matches!(lost, effect::Lost::Relationship { add: true, .. })),
        "the expired grant is not owed again: {:?}",
        report.owed
    );
    assert!(
        report
            .owed
            .iter()
            .any(|lost| matches!(lost, effect::Lost::Relationship { add: false, .. })),
        "the revocation after it on the object is owed behind it: {:?}",
        report.owed
    );

    // Refused before its deadline, the same grant is owed again.
    let directory = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    journal.record(&registered).unwrap();
    journal.record(&granted).unwrap();
    let deployment = Deployment::default().at(999).refuse(&granted);
    let Reconciled::Checked { report } =
        block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap()
    else {
        panic!("checked");
    };
    assert!(report.unrestorable.is_empty());
    assert_eq!(report.owed.len(), 1);

    // A revocation refused after its deadline stays owed: dropped, it would
    // leave its reader in.
    let directory = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    let revoked = confirmed(wire_under(0, "voided", revoke(&reader), &expiring), 5);
    journal.record(&revoked).unwrap();
    let deployment = Deployment::default().at(1_000).refuse(&revoked);
    let Reconciled::Checked { report } =
        block_on(reconcile(&mut journal, &deployment, 1, &mut ignore)).unwrap()
    else {
        panic!("checked");
    };
    assert!(report.unrestorable.is_empty(), "{:?}", report.unrestorable);
    assert!(matches!(
        report.owed.as_slice(),
        [effect::Lost::Relationship { add: false, .. }]
    ));
}
