//! The refreshes waiting on view-only peers' switches in this process
//! (`defra.view.sync.view_only.refresh`): a refresh that starts or joins a
//! switch returns once the switch completes, and fails once another
//! activation, a refresh's rebuild, a truncate, a delete or a deactivation of
//! the view ends it (`defra.view.sync.view_only.second_activation`,
//! `defra.view.refresh`).
//!
//! Each view keeps the latest switch it has heard of, ended or not. Its
//! start, its end and a refresh's lookup can arrive in any order: a switch's
//! generation IDs only grow (they come from `Db::allocate`), so a start or
//! an end of an older generation than the one kept changes nothing, an end
//! heard before its start is kept, ended, for the start to find, and a
//! refresh tells a switch it started or joined from one that ended before it
//! by the [`SwitchMark`] it took first.

use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{Atom, Event, HopscotchMap, OnceCell};

/// One switch's outcome, shared by every refresh that waits on it.
pub struct SwitchWait {
    generation: u64,
    definition: String,
    done: Event,
    outcome: OnceCell<Result<(), String>>,
}

impl SwitchWait {
    fn new(generation: u64, definition: &str) -> Arc<Self> {
        Arc::new(Self {
            generation,
            definition: definition.to_owned(),
            done: Event::new(),
            outcome: OnceCell::new(),
        })
    }

    /// The generation the switch fills.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The view CID of the definition it switches to.
    pub fn definition(&self) -> &str {
        &self.definition
    }

    /// Whether the switch has ended, completed or abandoned.
    pub fn ended(&self) -> bool {
        self.outcome.get().is_some()
    }

    /// Ends the switch with `outcome`, unless it has ended already: the
    /// first outcome stands.
    fn finish(&self, outcome: Result<(), String>) {
        let _ = self.outcome.set(outcome);
        self.done.set();
    }

    /// Waits for the switch to end: `Ok` once it completed, or why it was
    /// abandoned.
    pub async fn outcome(&self) -> crate::Result<()> {
        self.done.wait().await;
        self.outcome
            .get()
            .cloned()
            .unwrap_or_else(|| Err("the switch ended without an outcome".into()))
            .map_err(crate::Error::BuildFailed)
    }
}

/// What a view's switches looked like when a refresh began: the latest
/// switch's generation and whether it had ended. A switch the mark shows
/// ended is not the refresh's to wait on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchMark(Option<(u64, bool)>);

/// The latest switch of one view.
type Latest = Atom<Option<Arc<SwitchWait>>>;

/// The switches of every view, keyed by the view's collection ID.
pub struct SwitchWaits {
    views: HopscotchMap<String, Arc<Latest>, RandomState>,
}

impl Default for SwitchWaits {
    fn default() -> Self {
        Self {
            views: HopscotchMap::with_hasher(RandomState::new()),
        }
    }
}

impl SwitchWaits {
    /// No switch runs.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn latest(&self, view: &str) -> Arc<Latest> {
        match self.views.get(view) {
            Some(latest) => latest,
            None => self
                .views
                .get_or_insert(view.to_owned(), Arc::new(Atom::new(None))),
        }
    }

    /// Records that the switch filling `generation`, to `definition`, runs
    /// for the view `view`, once the transaction that started or joined it
    /// committed. The older switch it replaced ends, and its waiters fail
    /// with `replaced`. A start of a switch the view already knows, or of an
    /// older one than it knows, changes nothing.
    pub fn started(&self, view: &str, generation: u64, definition: &str, replaced: &str) {
        let wait = SwitchWait::new(generation, definition);
        let mut displaced = None;
        self.latest(view).rcu(|current| {
            displaced = None;
            match current {
                Some(known) if known.generation >= generation => current.clone(),
                _ => {
                    displaced = current.clone();
                    Some(Arc::clone(&wait))
                }
            }
        });
        if let Some(old) = displaced {
            old.finish(Err(replaced.to_owned()));
        }
    }

    /// The latest switch of the view `view` this process heard of, ended or
    /// not.
    pub fn running(&self, view: &str) -> Option<Arc<SwitchWait>> {
        self.views.get(view).and_then(|latest| latest.load_clone())
    }

    /// What the view's switches look like now, for a refresh about to start
    /// or join one.
    pub fn mark(&self, view: &str) -> SwitchMark {
        SwitchMark(
            self.running(view)
                .map(|wait| (wait.generation, wait.ended())),
        )
    }

    /// The switch a refresh that took `mark` first waits on: the view's
    /// latest, unless it had ended before the mark was taken.
    pub fn waited_on(&self, view: &str, mark: SwitchMark) -> Option<Arc<SwitchWait>> {
        self.running(view)
            .filter(|wait| mark.0 != Some((wait.generation, true)))
    }

    /// Ends the switch filling `generation` of the view `view`: its waiters
    /// return `outcome`. An end of an older switch than the view knows
    /// changes nothing; an end heard before the switch's start is kept, so
    /// the start finds the switch ended.
    pub fn end(&self, view: &str, generation: u64, outcome: Result<(), String>) {
        let ended = SwitchWait::new(generation, "");
        let mut displaced = None;
        self.latest(view).rcu(|current| {
            displaced = None;
            match current {
                Some(known) if known.generation >= generation => current.clone(),
                _ => {
                    displaced = current.clone();
                    Some(Arc::clone(&ended))
                }
            }
        });
        if let Some(old) = displaced {
            old.finish(Err(format!(
                "the switch to definition {} was replaced by a later one",
                old.definition
            )));
        }
        if let Some(current) = self.running(view) {
            if current.generation == generation {
                current.finish(outcome);
            }
        }
    }
    /// Ends the latest switch of `view`, if it runs, for `reason`: once the
    /// view has no active version, nothing else ends it
    /// (`proofs/tla/ViewSwitchWait.tla`).
    pub fn end_latest(&self, view: &schema::CollectionVersion, reason: crate::AbandonReason) {
        if let Some(running) = self.running(&view.collection_id) {
            running.finish(Err(crate::Error::Abandoned {
                view: view.name.clone(),
                reason,
            }
            .to_string()));
        }
    }
}
