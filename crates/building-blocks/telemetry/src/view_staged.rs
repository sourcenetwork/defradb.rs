//! Staged view versions (`defra.view.sync.admission.staged_reclaim`): the
//! gauge `defradb.view.staged`, the versions of a view received and not yet
//! admitted, and the counter `defradb.view.staged.dropped`, the versions
//! reclaimed, by case (`definition`, `ancestor`, `abandoned`).

use regolith::sync::{Atom, OnceCell};

/// Why a staged version was reclaimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedDrop {
    /// Its definition is neither served nor built here any more.
    Definition,
    /// It became an ancestor of an admitted version everywhere it goes.
    Ancestor,
    /// Nothing brings it in any more: no peer serves it.
    Abandoned,
}

impl StagedDrop {
    /// The case's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Ancestor => "ancestor",
            Self::Abandoned => "abandoned",
        }
    }
}

/// The staged counts by view, and the drops by case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewStagedSnapshot {
    /// Each view's staged versions.
    pub staged: Vec<(String, u64)>,
    /// Versions dropped in this process, by case label.
    pub dropped: Vec<(&'static str, u64)>,
}

static STAGED: OnceCell<Atom<ViewStagedSnapshot>> = OnceCell::new();

fn registry() -> &'static Atom<ViewStagedSnapshot> {
    STAGED.get_or_init_racy(|| Atom::new(ViewStagedSnapshot::default()))
}

/// Records that the view `view` has `count` staged versions.
pub fn set_view_staged(view: &str, count: u64) {
    registry().rcu(|current| {
        let mut next = current.clone();
        match next.staged.iter_mut().find(|(name, _)| name == view) {
            Some((_, staged)) => *staged = count,
            None => next.staged.push((view.to_owned(), count)),
        }
        next
    });
}

/// Records one staged version dropped for `case`.
pub fn record_view_staged_dropped(case: StagedDrop) {
    let label = case.label();
    registry().rcu(|current| {
        let mut next = current.clone();
        match next.dropped.iter_mut().find(|(name, _)| *name == label) {
            Some((_, dropped)) => *dropped = dropped.saturating_add(1),
            None => next.dropped.push((label, 1)),
        }
        next
    });
}

/// The staged counts and drops recorded in this process.
pub fn view_staged_snapshot() -> ViewStagedSnapshot {
    STAGED
        .get()
        .map(|staged| staged.load_clone())
        .unwrap_or_default()
}

#[cfg(feature = "otlp")]
pub(crate) fn register(meter: &opentelemetry::metrics::Meter) {
    let _ = meter
        .u64_observable_gauge("defradb.view.staged")
        .with_description("View versions received and not yet admitted, by view")
        .with_callback(|observer| {
            for (view, count) in view_staged_snapshot().staged {
                observer.observe(count, &[opentelemetry::KeyValue::new("view", view)]);
            }
        })
        .build();
    let _ = meter
        .u64_observable_counter("defradb.view.staged.dropped")
        .with_description("Staged view versions reclaimed, by case")
        .with_callback(|observer| {
            for (case, count) in view_staged_snapshot().dropped {
                observer.observe(count, &[opentelemetry::KeyValue::new("case", case)]);
            }
        })
        .build();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_views_staged_count_and_its_drops_by_case_are_recorded() {
        let view = "a_views_staged_count_and_its_drops_by_case_are_recorded";
        set_view_staged(view, 2);
        let before = view_staged_snapshot();
        let dropped = |snapshot: &ViewStagedSnapshot| {
            snapshot
                .dropped
                .iter()
                .find(|(case, _)| *case == "ancestor")
                .map_or(0, |(_, count)| *count)
        };
        record_view_staged_dropped(StagedDrop::Ancestor);
        set_view_staged(view, 1);
        let after = view_staged_snapshot();
        assert!(dropped(&after) > dropped(&before));
        assert!(after.staged.contains(&(view.to_owned(), 1)));
    }
}
