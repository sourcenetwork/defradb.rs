//! How many threads a DiskANN merge runs on, and how a database's close waits
//! for them (`proofs/tla/DiskAnnMergeThreads.tla`).

use std::fmt;
use std::num::NonZeroUsize;
use std::str::FromStr;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use threads::{MergeThreads, StopOnDrop};

/// The most threads [`VectorMergeWorkers::Auto`] gives a merge.
#[cfg(not(target_arch = "wasm32"))]
const AUTO_MOST: usize = 8;

/// The threads one DiskANN merge runs on, the node's
/// `datastore.vector_merge_workers`. What a merge commits does not depend on
/// it. A browser build merges on its one thread whatever it says.
///
/// More than one thread are threads of their own, which may run on every CPU
/// the node's worker pool holds, the request workers' among them, at a
/// priority below them ([`workers::ThreadClass::IndexMerge`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VectorMergeWorkers {
    /// A quarter of the node's worker pool, at least one and at most eight.
    #[default]
    Auto,
    /// Exactly this many; one merges on the sweep's own worker.
    Count(NonZeroUsize),
}

impl VectorMergeWorkers {
    /// The threads a merge runs on beside a pool of `workers`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn threads(self, workers: usize) -> usize {
        match self {
            Self::Auto => (workers / 4).clamp(1, AUTO_MOST),
            Self::Count(count) => count.get(),
        }
    }
}

impl FromStr for VectorMergeWorkers {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "auto" => Ok(Self::Auto),
            count => count
                .parse()
                .map(Self::Count)
                .map_err(|_| refused(&format_args!("{value:?}"))),
        }
    }
}

fn refused(value: &dyn fmt::Display) -> String {
    format!("vector merge workers {value} is not one of: auto, or a count of at least 1")
}

impl fmt::Display for VectorMergeWorkers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Count(count) => count.fmt(f),
        }
    }
}

impl serde::Serialize for VectorMergeWorkers {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Count(count) => serializer.serialize_u64(count.get() as u64),
        }
    }
}

impl<'de> serde::Deserialize<'de> for VectorMergeWorkers {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Written;
        impl serde::de::Visitor<'_> for Written {
            type Value = VectorMergeWorkers;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("auto, or a count of at least 1")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                value.parse().map_err(E::custom)
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                usize::try_from(value)
                    .ok()
                    .and_then(NonZeroUsize::new)
                    .map(VectorMergeWorkers::Count)
                    .ok_or_else(|| E::custom(refused(&value)))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                match u64::try_from(value) {
                    Ok(value) => self.visit_u64(value),
                    Err(_) => Err(E::custom(refused(&value))),
                }
            }
        }
        deserializer.deserialize_any(Written)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod threads {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// The merges one database runs on threads of their own, and the flag
    /// that tells them it is closing. A merge is counted from before its
    /// transaction opens until its thread holds nothing of the store.
    #[derive(Debug, Default)]
    pub(crate) struct MergeThreads {
        closing: Arc<AtomicBool>,
        running: AtomicUsize,
        ended: regolith::sync::Notify,
    }

    /// One counted merge; dropping it counts it ended.
    pub(crate) struct Running(Arc<MergeThreads>);

    impl Drop for Running {
        fn drop(&mut self) {
            if self.0.running.fetch_sub(1, Ordering::SeqCst) == 1 {
                self.0.ended.notify_waiters();
            }
        }
    }

    impl MergeThreads {
        pub(crate) fn enter(self: &Arc<Self>) -> Running {
            self.running.fetch_add(1, Ordering::SeqCst);
            Running(Arc::clone(self))
        }

        /// Whether a merge is counted as running.
        pub(crate) fn running(&self) -> bool {
            self.running.load(Ordering::SeqCst) != 0
        }

        /// Tells every merge running to stop.
        pub(crate) fn close(&self) {
            self.closing.store(true, Ordering::SeqCst);
        }

        pub(crate) fn closing(&self) -> Arc<AtomicBool> {
            Arc::clone(&self.closing)
        }

        /// Done once no counted merge is running.
        pub(crate) async fn ended(&self) {
            loop {
                let ended = self.ended.notified();
                if self.running.load(Ordering::SeqCst) == 0 {
                    return;
                }
                ended.await;
            }
        }
    }

    /// Sets its flag when dropped, which stops the merge watching it: the
    /// sweep holds one while it waits, so a sweep that is aborted or dropped
    /// stops its merge.
    pub(crate) struct StopOnDrop(pub(crate) Arc<AtomicBool>);

    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}
