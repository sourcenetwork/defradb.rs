use futures::executor::block_on;
use views::switch_wait::SwitchWaits;

const VIEW: &str = "bafy-view";

#[test]
fn a_start_heard_after_its_end_finds_the_switch_ended() {
    block_on(async {
        let waits = SwitchWaits::new();
        let mark = waits.mark(VIEW);
        waits.end(VIEW, 7, Ok(()));
        waits.started(VIEW, 7, "bafy-def", "replaced");
        let wait = waits.waited_on(VIEW, mark).expect("the switch is known");
        assert_eq!(wait.generation(), 7);
        wait.outcome().await.unwrap();
    });
}

#[test]
fn an_older_start_never_replaces_a_newer_switch() {
    let waits = SwitchWaits::new();
    waits.started(VIEW, 9, "bafy-new", "replaced");
    waits.started(VIEW, 8, "bafy-old", "replaced");
    let wait = waits.running(VIEW).unwrap();
    assert_eq!((wait.generation(), wait.ended()), (9, false));
}

#[test]
fn a_newer_start_fails_the_older_switchs_waiters() {
    block_on(async {
        let waits = SwitchWaits::new();
        waits.started(VIEW, 1, "bafy-a", "replaced");
        let first = waits.running(VIEW).unwrap();
        waits.started(VIEW, 2, "bafy-b", "definition bafy-b was activated");
        let error = first.outcome().await.unwrap_err().to_string();
        assert!(error.contains("definition bafy-b was activated"), "{error}");
        assert!(!waits.running(VIEW).unwrap().ended());
    });
}

#[test]
fn an_abandoned_switch_still_fails_a_refresh_that_looks_after_it_ended() {
    block_on(async {
        let waits = SwitchWaits::new();
        let mark = waits.mark(VIEW);
        waits.started(VIEW, 3, "bafy-a", "replaced");
        waits.end(VIEW, 3, Err("definition bafy-b was activated".into()));
        let wait = waits.waited_on(VIEW, mark).expect("the refresh's switch");
        assert!(wait.outcome().await.is_err());
    });
}

#[test]
fn a_switch_that_ended_before_the_refresh_is_not_waited_on() {
    let waits = SwitchWaits::new();
    waits.started(VIEW, 4, "bafy-a", "replaced");
    waits.end(VIEW, 4, Err("abandoned".into()));
    let mark = waits.mark(VIEW);
    assert!(waits.waited_on(VIEW, mark).is_none());
    waits.end(VIEW, 3, Ok(()));
    assert_eq!(waits.running(VIEW).unwrap().generation(), 4);
}
