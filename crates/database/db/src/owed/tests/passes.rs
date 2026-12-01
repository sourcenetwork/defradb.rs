//! What the drain task remembers after a pass, with a kind whose pages are
//! written out by the test (`proofs/tla/OwedHealth.tla`).

use std::collections::VecDeque;
use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use regolith::sync::Atom;
use storage::RegolithStore;

use super::super::health::Health;
use super::super::pass::{pass, Passed, Scope};
use super::super::{Drive, Driven, Kind, KindStatus, Page, Planned, Target, Worked};
use super::target;
use crate::database::DB;
use crate::index::error::Error;

const KIND: &str = "scripted";

/// What a page finds.
#[derive(Clone)]
enum Step {
    /// The log is empty.
    Empty,
    /// The page cannot run.
    Broken,
    /// The page did `moved` and left `failed` owed.
    Page { moved: Vec<u64>, failed: Vec<u64> },
}

/// The pages to come and the targets to list, read by the running pass.
#[derive(Default)]
struct Script {
    steps: Atom<VecDeque<Step>>,
    targets: Atom<Vec<Target>>,
}

struct Scripted(Arc<Script>);

impl Kind<RegolithStore> for Scripted {
    type Plan = ();
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    fn targets(&self, _db: &DB<RegolithStore>) -> Result<Vec<(String, Target)>, Error> {
        let targets = self.0.targets.load_clone();
        Ok(targets.iter().map(|t| (t.id.to_string(), *t)).collect())
    }

    async fn plan(
        &self,
        _db: &DB<RegolithStore>,
        _label: &str,
        _target: Target,
        _page: &Page,
    ) -> Result<Planned<(), Error>, Error> {
        let mut steps = self.0.steps.load_clone();
        let step = steps.pop_front();
        self.0.steps.store(steps);
        match step {
            None | Some(Step::Empty) => Ok(Planned::Nothing),
            Some(Step::Broken) => Err(Error::Other("the page broke".into())),
            Some(Step::Page { moved, failed }) => Ok(Planned::Done(Worked {
                progressed: !moved.is_empty(),
                carried: !failed.is_empty(),
                moved,
                failed: failed
                    .into_iter()
                    .map(|item| (item, Error::Other(format!("item {item} broke"))))
                    .collect(),
                full: false,
            })),
        }
    }

    fn apply<'t>(
        &'t self,
        _txn: &'t mut BasicTxn,
        _plan: &'t (),
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>, Error>> {
        Box::pin(async { Ok(Worked::default()) })
    }

    fn failed(&self, _label: &str, _target: Target, source: Error) -> Error {
        source
    }
}

struct Task {
    db: DB<RegolithStore>,
    kinds: Vec<Box<dyn Drive<RegolithStore>>>,
    health: Health,
    script: Arc<Script>,
}

impl Task {
    fn new(targets: &[Target]) -> Self {
        let script = Arc::new(Script::default());
        script.targets.store(targets.to_vec());
        Self {
            db: DB::new(RegolithStore::in_memory().unwrap()).unwrap(),
            kinds: vec![Box::new(Driven(Arc::new(Scripted(Arc::clone(&script)))))],
            health: Health::default(),
            script,
        }
    }

    async fn pass(&mut self, scope: Scope, steps: &[Step]) -> Passed {
        self.script.steps.store(steps.iter().cloned().collect());
        pass(
            &self.db,
            &self.db.owed,
            &self.kinds,
            &mut self.health,
            scope,
        )
        .await
    }

    /// The retry a timer of `passed` fires.
    async fn retry(&mut self, passed: &Passed, steps: &[Step]) -> Passed {
        let [arm] = passed.arms.as_slice() else {
            panic!("one retry timer: {}", passed.arms.len());
        };
        let (target, generation) = (arm.target, arm.generation);
        assert!(self.health.fired(target, generation));
        self.pass(Scope::Retry(target), steps).await
    }

    fn status(&self) -> KindStatus {
        self.db.owed_work_status().kind(KIND)
    }
}

fn failing(item: u64) -> Step {
    Step::Page {
        moved: Vec::new(),
        failed: vec![item],
    }
}

fn moving(item: u64) -> Step {
    Step::Page {
        moved: vec![item],
        failed: Vec::new(),
    }
}

/// An item a turn did before a later page broke is no longer failing.
#[test]
fn an_item_done_before_a_later_page_breaks_is_not_failing() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        let left = task.pass(Scope::Sweep, &[failing(7)]).await;
        assert!(task.status().failing);

        let left = task.retry(&left, &[moving(7), Step::Broken]).await;
        assert_eq!(
            task.status().last_error.as_deref(),
            Some("the page broke"),
            "the turn still failed"
        );
        let left = task.retry(&left, &[Step::Empty]).await;

        assert_eq!(task.status(), KindStatus::default());
        assert!(left.arms.is_empty(), "nothing is left to retry");
    })
    .unwrap();
}

/// Of two failing items, the one done before a later page broke is dropped
/// and the other stays.
#[test]
fn a_broken_turn_keeps_only_the_items_still_owed() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        let left = task
            .pass(
                Scope::Sweep,
                &[Step::Page {
                    moved: Vec::new(),
                    failed: vec![7, 8],
                }],
            )
            .await;
        let left = task
            .retry(
                &left,
                &[
                    Step::Page {
                        moved: vec![7],
                        failed: vec![8],
                    },
                    Step::Broken,
                ],
            )
            .await;
        task.retry(&left, &[failing(8)]).await;

        let status = task.status();
        assert!(status.failing);
        assert_eq!(status.items, 1, "{status:?}");
    })
    .unwrap();
}

/// An item someone else did is no longer failing once the log is empty.
#[test]
fn an_empty_log_leaves_no_item_failing() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        let left = task.pass(Scope::Sweep, &[failing(7)]).await;

        let left = task.retry(&left, &[Step::Empty]).await;

        assert_eq!(task.status(), KindStatus::default());
        assert!(left.arms.is_empty(), "nothing is left to retry");
    })
    .unwrap();
}

/// A target dropped while it fails is no longer reported, whichever pass
/// finds it gone.
#[test]
fn a_target_dropped_while_failing_is_forgotten() {
    for scope in [
        Scope::Sweep,
        Scope::Requests,
        Scope::Retry(target(KIND, 1)),
        Scope::Retry(target(KIND, 2)),
    ] {
        workers::block_on(async move {
            let kept = target(KIND, 2);
            let mut task = Task::new(&[target(KIND, 1), kept]);
            task.pass(Scope::Sweep, &[Step::Broken, Step::Empty]).await;
            assert_eq!(task.status().waiting, 1);

            task.script.targets.store(vec![kept]);
            task.pass(scope, &[Step::Empty]).await;

            assert_eq!(task.status(), KindStatus::default(), "{scope:?}");
        })
        .unwrap();
    }
}

/// A kind whose targets are all gone is clean, and a target of another kind
/// is left alone.
#[test]
fn forgetting_dropped_targets_leaves_other_kinds_alone() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        task.pass(Scope::Sweep, &[Step::Broken]).await;
        let other = target("other", 1);
        task.health.failed("other", other, "down".into());

        task.script.targets.store(Vec::new());
        task.pass(Scope::Sweep, &[]).await;

        assert_eq!(task.status(), KindStatus::default());
        assert!(task.health.backing_off(other));
    })
    .unwrap();
}

/// Entries a turn moved are not shown as owed, though its last page leaves
/// the log empty without seeing it.
#[test]
fn a_turn_whose_last_page_empties_the_log_shows_no_entry_owed() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        let pages = [moving(1), moving(2), moving(3), moving(4)];

        task.pass(Scope::Sweep, &pages).await;

        let status = task.status();
        assert_eq!((status.waiting, status.items), (1, 0), "{status:?}");
        task.pass(Scope::Requests, &[Step::Empty]).await;
        assert_eq!(task.status(), KindStatus::default());
    })
    .unwrap();
}

/// A turn that ends with more to do shows the items it left failing.
#[test]
fn a_turn_with_more_to_do_shows_the_items_it_left_failing() {
    workers::block_on(async {
        let mut task = Task::new(&[target(KIND, 1)]);
        let mixed = Step::Page {
            moved: vec![1],
            failed: vec![8, 9],
        };

        task.pass(Scope::Sweep, &[mixed, moving(2), moving(3), moving(4)])
            .await;

        let status = task.status();
        assert_eq!((status.waiting, status.items), (1, 2), "{status:?}");
    })
    .unwrap();
}
