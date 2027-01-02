use std::sync::Arc;

use futures::executor::block_on;
use views::switch_wait::SwitchWaits;

const VIEW: &str = "bafy-view";

#[test]
fn a_start_heard_after_its_end_finds_the_switch_ended() {
    block_on(async {
        let waits = SwitchWaits::new();
        waits.end(VIEW, 7, Ok(()));
        let wait = waits.started(VIEW, 7, "bafy-def", "replaced");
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
fn a_refresh_that_looks_after_another_activation_still_hears_its_own_switch() {
    block_on(async {
        let waits = SwitchWaits::new();
        let own = waits.started(VIEW, 5, "bafy-a", "replaced");
        waits.started(VIEW, 7, "bafy-b", "definition bafy-b was activated");
        waits.end(VIEW, 7, Ok(()));
        let error = own.outcome().await.unwrap_err().to_string();
        assert!(error.contains("definition bafy-b was activated"), "{error}");
    });
}

#[test]
fn a_join_shares_the_running_switchs_wait() {
    let waits = SwitchWaits::new();
    let started = waits.started(VIEW, 5, "bafy-a", "replaced");
    let joined = waits.started(VIEW, 5, "bafy-a", "replaced");
    assert!(Arc::ptr_eq(&started, &joined));
}

#[test]
fn an_older_switchs_start_returns_a_wait_that_has_failed() {
    block_on(async {
        let waits = SwitchWaits::new();
        waits.started(VIEW, 9, "bafy-new", "replaced");
        let late = waits.started(VIEW, 8, "bafy-old", "replaced");
        assert_eq!(late.generation(), 8);
        let error = late.outcome().await.unwrap_err().to_string();
        assert!(error.contains("bafy-new"), "{error}");
    });
}

#[test]
fn an_end_of_an_older_switch_leaves_the_latest_known() {
    let waits = SwitchWaits::new();
    waits.started(VIEW, 4, "bafy-a", "replaced");
    waits.end(VIEW, 3, Ok(()));
    let latest = waits.running(VIEW).unwrap();
    assert_eq!((latest.generation(), latest.ended()), (4, false));
}
