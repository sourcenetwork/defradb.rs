//! Which reads the requests waiting on a backup refuse.

use super::super::fixtures::{archive, confirmed, grant, register, revoke, wire, POLICY, READER};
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

fn object(object: &str) -> ReadScope<'_> {
    ReadScope::Object {
        policy: POLICY,
        resource: "users",
        object,
    }
}

#[test]
fn a_waiting_request_refuses_reads_of_its_object_and_no_other() {
    let reader = SubjectRef::Actor(READER.into());
    let deferral = waiting(
        &[
            wire(0, "kept", register()),
            wire(1, "voided", register()),
            wire(2, "voided", grant(&reader)),
        ],
        1,
    );
    assert_eq!((deferral.term(), deferral.requests()), (2, 2));
    assert!(deferral.covers(&object("voided")));
    assert!(
        deferral.covers(&ReadScope::Object {
            policy: &format!("0x{}", POLICY.to_uppercase()),
            resource: "users",
            object: "voided",
        }),
        "a policy ID is read in any spelling"
    );
    assert!(
        !deferral.covers(&object("kept")),
        "a request the term kept waits for nothing"
    );
    assert!(!deferral.covers(&ReadScope::Unscoped));
    assert!(deferral.covers(&ReadScope::Policy { policy: POLICY }));
    assert!(
        !deferral.covers(&ReadScope::Resource {
            policy: POLICY,
            resource: "users",
        }),
        "a waiting registration or grant only leaves an object out of a set"
    );
}

#[test]
fn a_waiting_revocation_or_archive_refuses_set_reads_of_its_resource() {
    let reader = SubjectRef::Actor(READER.into());
    for taken_away in [wire(0, "voided", revoke(&reader)), archive(0, "voided")] {
        let deferral = waiting(&[taken_away], 0);
        assert!(deferral.covers(&ReadScope::Resource {
            policy: POLICY,
            resource: "users",
        }));
        assert!(!deferral.covers(&ReadScope::Resource {
            policy: POLICY,
            resource: "groups",
        }));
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
