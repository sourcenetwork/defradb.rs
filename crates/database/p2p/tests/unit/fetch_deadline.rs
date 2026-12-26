use super::*;

/// A configured timeout the clock cannot represent must not panic the fetch:
/// its window becomes a deadline thirty years out, while a wait the clock does
/// hold is placed exactly, however far past thirty years it is.
#[test]
fn an_unrepresentable_block_sync_timeout_places_a_reachable_deadline() {
    let now = crate::rt::time::Instant::now();
    assert_eq!(
        deadline_after(now, BLOCK_SYNC_COMPLETION_WATCHDOG),
        now.checked_add(BLOCK_SYNC_COMPLETION_WATCHDOG)
            .expect("the default watchdog is representable")
    );
    for timeout in [
        Duration::from_secs(300),
        Duration::MAX,
        Duration::from_secs(u64::MAX),
    ] {
        let wait = timeout.saturating_add(Duration::from_secs(5));
        let deadline = deadline_after(now, wait);
        // Inside the clock's range by construction: an unrepresentable wait
        // falls back to the furthest deadline the runtime places, not to a
        // panicking `Instant + Duration`.
        assert!(deadline > now, "{wait:?}");
        assert!(
            deadline <= now + MAX_DEADLINE_AHEAD,
            "{wait:?} placed a deadline past the representable range"
        );
    }
    // A wait the clock holds is placed in full: the fallback is not a cap.
    let forty_years = Duration::from_secs(86_400 * 365 * 40);
    assert_eq!(
        deadline_after(now, forty_years),
        now.checked_add(forty_years)
            .expect("forty years is representable")
    );
    // Well past any test's runtime, so a fetch bounded by it is unbounded in
    // practice rather than refused.
    assert!(
        deadline_after(now, Duration::MAX) > now + MAX_DEADLINE_AHEAD / 2,
        "an unrepresentable timeout keeps a far deadline"
    );
}
