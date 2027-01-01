//! Refused view pushes (`defra.view.sync.push.refusal`): the counter
//! `defradb.view.push.refused`, by view and by the reason the receiver gave.

use regolith::sync::{Atom, OnceCell};

type Registry = Atom<Vec<((String, String), u64)>>;

static REFUSED: OnceCell<Registry> = OnceCell::new();

/// Counts one direct push of a version of the view `view` that a receiver
/// refused with `reason`.
pub fn record_view_push_refused(view: &str, reason: &str) {
    let refused = REFUSED.get_or_init_racy(|| Atom::new(Vec::new()));
    refused.rcu(|current| {
        let mut next = current.clone();
        match next
            .iter_mut()
            .find(|((name, why), _)| name == view && why == reason)
        {
            Some((_, count)) => *count = count.saturating_add(1),
            None => next.push(((view.to_owned(), reason.to_owned()), 1)),
        }
        next
    });
}

/// Every view and reason a push was refused with in this process, with its
/// count.
pub fn view_push_refusals() -> Vec<((String, String), u64)> {
    REFUSED
        .get()
        .map(|refused| refused.load_clone())
        .unwrap_or_default()
}

#[cfg(feature = "otlp")]
pub(crate) fn register(meter: &opentelemetry::metrics::Meter) {
    let _ = meter
        .u64_observable_counter("defradb.view.push.refused")
        .with_description("Direct view pushes a receiver refused, by view and reason")
        .with_callback(|observer| {
            for ((view, reason), count) in view_push_refusals() {
                let labels = [
                    opentelemetry::KeyValue::new("view", view),
                    opentelemetry::KeyValue::new("reason", reason),
                ];
                observer.observe(count, &labels);
            }
        })
        .build();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_refusal_counts_once_under_its_view_and_reason() {
        let view = "each_refusal_counts_once";
        record_view_push_refused(view, "ViewMaintainedHere");
        record_view_push_refused(view, "ViewMaintainedHere");
        record_view_push_refused(view, "ViewNotSyncable");
        let count = |reason: &str| {
            view_push_refusals()
                .into_iter()
                .find(|((name, why), _)| name == view && why == reason)
                .map(|(_, count)| count)
        };
        assert_eq!(count("ViewMaintainedHere"), Some(2));
        assert_eq!(count("ViewNotSyncable"), Some(1));
        assert_eq!(count("ViewBlockInvalid"), None);
    }
}
