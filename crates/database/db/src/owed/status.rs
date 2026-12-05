//! How owed work stands: what waits, and whether it is failing.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use regolith::sync::Atom;

use super::{Requests, Target};

/// How one kind of owed work stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KindStatus {
    /// Targets that owe work: asked for, being worked on, or failing.
    pub waiting: usize,
    /// Log entries those targets are known to still owe: a lower bound, since
    /// entries no turn has reached yet are not counted.
    pub items: u64,
    /// Whether a target or an item failed its latest try.
    pub failing: bool,
    /// Why, for the first failing target.
    pub last_error: Option<String>,
}

/// How each kind of owed work stands, by kind name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status(Vec<(&'static str, KindStatus)>);

impl Status {
    /// The kind's status. A kind with nothing waiting has the default one.
    pub fn kind(&self, name: &str) -> KindStatus {
        self.0
            .iter()
            .find(|(kind, _)| *kind == name)
            .map(|(_, status)| status.clone())
            .unwrap_or_default()
    }

    /// Every kind with something waiting, by name.
    pub fn kinds(&self) -> impl Iterator<Item = (&'static str, &KindStatus)> {
        self.0.iter().map(|(kind, status)| (*kind, status))
    }
}

/// What the drain task last published, read without waiting on it.
#[derive(Clone)]
pub(crate) struct Board(Arc<Atom<Arc<View>>>);

impl Default for Board {
    fn default() -> Self {
        Self(Arc::new(Atom::new(Arc::new(View::default()))))
    }
}

impl Board {
    pub(crate) fn publish(&self, view: View) {
        self.0.store(Arc::new(view));
    }

    fn load(&self) -> Arc<View> {
        self.0.load_clone()
    }

    /// The view with what `read` returns, read while that view stayed published.
    /// Mixing two views could miss a target that moved between them and `read`.
    pub(crate) fn with<T, F>(&self, mut read: F) -> (Arc<View>, T)
    where
        F: ReadBoardInput<T>,
    {
        loop {
            let view = self.load();
            let value = read();
            if Arc::ptr_eq(&view, &self.load()) {
                return (view, value);
            }
        }
    }
}

pub(crate) trait ReadBoardInput<T>: FnMut() -> T {}

impl<F, T> ReadBoardInput<T> for F where F: FnMut() -> T + ?Sized {}

/// The drain task's side of the status.
#[derive(Debug, Default)]
pub(crate) struct View {
    /// Targets a running pass took from the requests and has not visited.
    pub(crate) draining: Vec<Target>,
    /// Targets whose last turn failed or left items failing, with why.
    pub(crate) failing: Vec<(Target, Option<String>)>,
    /// Log entries each target was known to still owe when the drain last looked.
    pub(crate) seen: Vec<(Target, u64)>,
}

/// The requests a commit made since, with what the task published.
pub(crate) fn status(requests: &Requests, board: &Board) -> Status {
    let (view, asked) = board.with(|| requests.asked());
    let mut waiting: RapidHashSet<Target> = RapidHashSet::new();
    waiting.extend(asked);
    waiting.extend(view.draining.iter().copied());
    waiting.extend(view.failing.iter().map(|(target, _)| *target));
    waiting.extend(view.seen.iter().map(|(target, _)| *target));
    let mut kinds: RapidHashMap<&'static str, KindStatus> = RapidHashMap::default();
    for target in &waiting {
        kinds.entry(target.kind).or_default().waiting += 1;
    }
    for (target, seen) in &view.seen {
        kinds.entry(target.kind).or_default().items += seen;
    }
    let mut failing = view.failing.clone();
    failing.sort_by_key(|(target, _)| *target);
    for (target, error) in failing {
        let status = kinds.entry(target.kind).or_default();
        status.failing = true;
        if status.last_error.is_none() {
            status.last_error = error;
        }
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(kind, _)| *kind);
    Status(kinds)
}
