//! The refreshes waiting on view-only peers' switches in this process
//! (`defra.view.sync.view_only.refresh`): a refresh that starts or joins a
//! switch returns once the switch completes, and fails once another
//! activation, a refresh's rebuild or a truncate replaces it
//! (`defra.view.sync.view_only.second_activation`).

use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{Event, HopscotchMap, OnceCell};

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

/// The running switches of every view, keyed by the view's collection ID.
pub struct SwitchWaits {
    running: HopscotchMap<String, Arc<SwitchWait>, RandomState>,
}

impl Default for SwitchWaits {
    fn default() -> Self {
        Self {
            running: HopscotchMap::with_hasher(RandomState::new()),
        }
    }
}

impl SwitchWaits {
    /// No switch runs.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Records that the switch filling `generation`, to `definition`, runs
    /// for the view `view`, once the transaction that started or joined it committed. A
    /// switch of another generation recorded before it was replaced, and its
    /// waiters fail with `replaced`.
    pub fn started(&self, view: &str, generation: u64, definition: &str, replaced: &str) {
        if let Some(current) = self.running.get(view) {
            if current.generation == generation {
                return;
            }
        }
        let wait = SwitchWait::new(generation, definition);
        if let Some(old) = self.running.insert(view.to_owned(), wait) {
            if old.generation != generation {
                old.finish(Err(replaced.to_owned()));
            }
        }
    }

    /// The switch running for the view `view`, if one does.
    pub fn running(&self, view: &str) -> Option<Arc<SwitchWait>> {
        self.running.get(view)
    }

    /// Ends the switch filling `generation` of the view `view`: its waiters
    /// return `outcome`. A switch of another generation is left running.
    pub fn end(&self, view: &str, generation: u64, outcome: Result<(), String>) {
        let Some(current) = self.running.get(view) else {
            return;
        };
        if current.generation != generation {
            return;
        }
        match self.running.remove(view) {
            Some(removed) if removed.generation != generation => {
                self.running.insert_if_absent(view.to_owned(), removed);
            }
            _ => {}
        }
        current.finish(outcome);
    }
}
