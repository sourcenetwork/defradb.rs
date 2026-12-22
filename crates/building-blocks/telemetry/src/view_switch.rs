//! A view-only peer's switches, per view (`defra.view.sync.view_only.switch_status`):
//! the gauge `defradb.view.switch.pending`, 1 while a switch of the view runs
//! and 0 otherwise, and the counter `defradb.view.switch.attempts`, its pull
//! attempts.

use regolith::sync::{Atom, OnceCell};

/// One view's switch values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewSwitchSnapshot {
    /// Whether a switch of the view runs.
    pub pending: bool,
    /// Pull attempts its switches made in this process.
    pub attempts: u64,
}

type Registry = Atom<Vec<(String, ViewSwitchSnapshot)>>;

/// A change to one view's switch values.
trait SnapshotChange: Fn(&mut ViewSwitchSnapshot) {}

impl<F> SnapshotChange for F where F: Fn(&mut ViewSwitchSnapshot) {}

static SWITCHES: OnceCell<Registry> = OnceCell::new();

fn update<F>(view: &str, change: F)
where
    F: SnapshotChange,
{
    let switches = SWITCHES.get_or_init_racy(|| Atom::new(Vec::new()));
    switches.rcu(|current| {
        let mut next = current.clone();
        match next.iter_mut().find(|(name, _)| name == view) {
            Some((_, snapshot)) => change(snapshot),
            None => {
                let mut snapshot = ViewSwitchSnapshot::default();
                change(&mut snapshot);
                next.push((view.to_owned(), snapshot));
            }
        }
        next
    });
}

/// Records whether a switch of the view `view` runs.
pub fn set_view_switch_pending(view: &str, pending: bool) {
    update(view, |snapshot| snapshot.pending = pending);
}

/// Records one pull attempt of a switch of the view `view`.
pub fn record_view_switch_attempt(view: &str) {
    update(view, |snapshot| {
        snapshot.attempts = snapshot.attempts.saturating_add(1);
    });
}

/// The switch values of every view a switch ran for in this process.
pub fn view_switch_snapshots() -> Vec<(String, ViewSwitchSnapshot)> {
    SWITCHES
        .get()
        .map(|switches| switches.load_clone())
        .unwrap_or_default()
}

#[cfg(feature = "otlp")]
pub(crate) fn register(meter: &opentelemetry::metrics::Meter) {
    let _ = meter
        .u64_observable_gauge("defradb.view.switch.pending")
        .with_description("1 while a view-only peer's switch of the view runs, by view")
        .with_callback(|observer| {
            for (view, snapshot) in view_switch_snapshots() {
                let labels = [opentelemetry::KeyValue::new("view", view)];
                observer.observe(u64::from(snapshot.pending), &labels);
            }
        })
        .build();
    let _ = meter
        .u64_observable_counter("defradb.view.switch.attempts")
        .with_description("Pull attempts of view-only peers' switches, by view")
        .with_callback(|observer| {
            for (view, snapshot) in view_switch_snapshots() {
                let labels = [opentelemetry::KeyValue::new("view", view)];
                observer.observe(snapshot.attempts, &labels);
            }
        })
        .build();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_views_switch_is_pending_while_it_runs_and_counts_its_attempts() {
        let view = "a_views_switch_is_pending_while_it_runs";
        set_view_switch_pending(view, true);
        record_view_switch_attempt(view);
        record_view_switch_attempt(view);
        let snapshot = |view: &str| {
            view_switch_snapshots()
                .into_iter()
                .find(|(name, _)| name == view)
                .map(|(_, snapshot)| snapshot)
        };
        assert_eq!(
            snapshot(view),
            Some(ViewSwitchSnapshot {
                pending: true,
                attempts: 2
            })
        );
        set_view_switch_pending(view, false);
        assert_eq!(snapshot(view).map(|snapshot| snapshot.pending), Some(false));
    }
}
