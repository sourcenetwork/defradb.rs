//! A node that maintains a view takes none of its versions from other nodes
//! (`defra.view.sync.admission.maintained_refusal`): which generations take
//! them, and the receive gate's verdict on a direct push, case by case
//! against `ViewEligibilityRule`'s `receive`.

use views::generation::{Generation, GenerationRecord};
use views::role::ViewRole;
use views::sync::{maintained_here, taking_generations, Arrival, Verdict};

fn generation(id: u64, role: ViewRole) -> Generation {
    Generation {
        id,
        version_id: "bafy-a".into(),
        role,
        sources: Vec::new(),
    }
}

fn record(serving: Option<ViewRole>, building: Option<ViewRole>) -> GenerationRecord {
    GenerationRecord {
        serving: serving.map(|role| generation(1, role)),
        building: building.map(|role| generation(2, role)),
        ..Default::default()
    }
}

fn taking(record: &GenerationRecord) -> Vec<u64> {
    taking_generations(record)
        .map(|generation| generation.id)
        .collect()
}

#[test]
fn a_maintaining_node_takes_into_no_generation() {
    use ViewRole::{Maintains, ViewOnly};
    let cases = [
        (record(Some(Maintains), None), vec![], true),
        (record(None, Some(Maintains)), vec![], true),
        (record(Some(Maintains), Some(Maintains)), vec![], true),
        (record(Some(ViewOnly), None), vec![1], false),
        (record(None, Some(ViewOnly)), vec![2], false),
        (record(Some(ViewOnly), Some(ViewOnly)), vec![1, 2], false),
        (record(Some(Maintains), Some(ViewOnly)), vec![2], false),
        (record(Some(ViewOnly), Some(Maintains)), vec![1], false),
    ];
    for (record, expected, maintained) in cases {
        assert_eq!(taking(&record), expected, "{record:?}");
        for role_now in [Maintains, ViewOnly] {
            assert_eq!(maintained_here(&record, role_now), maintained, "{record:?}");
        }
    }
}

#[test]
fn with_no_generation_the_role_a_build_would_take_decides() {
    let empty = GenerationRecord::default();
    assert!(taking(&empty).is_empty());
    assert!(maintained_here(&empty, ViewRole::Maintains));
    assert!(!maintained_here(&empty, ViewRole::ViewOnly));
}

fn every_arrival() -> Vec<Arrival> {
    (0u8..32)
        .map(|bits| Arrival {
            held: bits & 1 != 0,
            eligible_here: bits & 2 != 0,
            maintained_here: bits & 4 != 0,
            served_or_building: bits & 8 != 0,
            valid: bits & 16 != 0,
        })
        .collect()
}

#[test]
fn every_arrival_gets_the_first_refusal_in_order() {
    for arrival in every_arrival() {
        let expected = if !arrival.held {
            Verdict::NotServed
        } else if !arrival.eligible_here {
            Verdict::NotSyncable
        } else if arrival.maintained_here {
            Verdict::MaintainedHere
        } else if !arrival.served_or_building {
            Verdict::NotServed
        } else if !arrival.valid {
            Verdict::Invalid
        } else {
            Verdict::Take
        };
        assert_eq!(arrival.verdict(), expected, "{arrival:?}");
    }
}

#[test]
fn a_push_is_taken_only_when_everything_holds() {
    for arrival in every_arrival() {
        let all = arrival.held
            && arrival.eligible_here
            && !arrival.maintained_here
            && arrival.served_or_building
            && arrival.valid;
        assert_eq!(arrival.verdict() == Verdict::Take, all, "{arrival:?}");
    }
}

#[test]
fn a_view_not_eligible_here_is_never_taken() {
    for arrival in every_arrival().into_iter().filter(|a| !a.eligible_here) {
        assert_ne!(arrival.verdict(), Verdict::Take, "{arrival:?}");
    }
}

#[test]
fn a_view_maintained_here_never_takes_another_nodes_version() {
    for arrival in every_arrival().into_iter().filter(|a| a.maintained_here) {
        assert_ne!(arrival.verdict(), Verdict::Take, "{arrival:?}");
        if arrival.held && arrival.eligible_here {
            assert_eq!(arrival.verdict(), Verdict::MaintainedHere, "{arrival:?}");
        }
    }
}

#[test]
fn invalid_is_given_only_under_a_served_definition_of_a_view_taken_here() {
    for arrival in every_arrival() {
        if arrival.verdict() == Verdict::Invalid {
            assert!(arrival.held && arrival.eligible_here, "{arrival:?}");
            assert!(
                !arrival.maintained_here && arrival.served_or_building,
                "{arrival:?}"
            );
            assert!(!arrival.valid, "{arrival:?}");
        }
    }
}

#[test]
fn a_view_not_held_is_always_not_served() {
    for arrival in every_arrival().into_iter().filter(|a| !a.held) {
        assert_eq!(arrival.verdict(), Verdict::NotServed, "{arrival:?}");
    }
}
