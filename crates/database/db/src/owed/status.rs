//! How owed work stands: what waits, and whether it is failing.

use std::sync::Arc;

use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::Atom;

use super::{Owed, Target};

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

/// What the last tries of one target left failing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Failing {
    #[default]
    Nothing,
    /// The whole turn.
    Target(Option<String>),
    /// These items.
    Items(Vec<u64>, Option<String>),
}

impl Status {
    /// Both lanes as one.
    pub(crate) fn join(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self.0.sort_by_key(|(kind, _)| *kind);
        self
    }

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
    /// The items failing on each target whose turn itself ran.
    pub(crate) stuck: Vec<(Target, Vec<u64>)>,
}

pub(crate) fn failing(board: &Board, target: Target) -> Failing {
    let view = board.load();
    let Some((_, error)) = view.failing.iter().find(|(failed, _)| *failed == target) else {
        return Failing::Nothing;
    };
    match view.stuck.iter().find(|(stuck, _)| *stuck == target) {
        Some((_, items)) => Failing::Items(items.clone(), error.clone()),
        None => Failing::Target(error.clone()),
    }
}

/// How lanes stand, added up.
#[derive(Default)]
pub(crate) struct Tally {
    waiting: RapidHashSet<Target>,
    kinds: RapidHashMap<&'static str, KindStatus>,
    failing: Vec<(Target, Option<String>)>,
}

impl Tally {
    /// The requests commits made since, with what the lane published.
    pub(crate) fn add(&mut self, lane: &Owed) {
        let (view, asked) = lane.board.with(|| lane.requests.asked());
        self.waits(asked);
        self.waits(view.draining.iter().copied());
        self.waits(view.failing.iter().map(|(target, _)| *target));
        self.waits(view.seen.iter().map(|(target, _)| *target));
        for (target, seen) in &view.seen {
            self.kinds.entry(target.kind).or_default().items += seen;
        }
        self.failing.extend(view.failing.iter().cloned());
    }

    pub(crate) fn waits<I>(&mut self, targets: I)
    where
        I: IntoIterator<Item = Target>,
    {
        self.waiting.extend(targets);
    }

    pub(crate) fn status(mut self) -> Status {
        for target in &self.waiting {
            self.kinds.entry(target.kind).or_default().waiting += 1;
        }
        self.failing.sort_by_key(|(target, _)| *target);
        for (target, error) in self.failing {
            let status = self.kinds.entry(target.kind).or_default();
            status.failing = true;
            if status.last_error.is_none() {
                status.last_error = error;
            }
        }
        let mut kinds: Vec<_> = self.kinds.into_iter().collect();
        kinds.sort_by_key(|(kind, _)| *kind);
        Status(kinds)
    }
}
