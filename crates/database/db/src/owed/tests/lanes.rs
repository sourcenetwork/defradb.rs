//! Lanes of their own for targets that wait on the network, with a kind whose
//! turns are written out by the test (`proofs/tla/OwedLanes.tla`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::Atom;
use storage::RegolithStore;

use super::super::crowd::Router;
use super::super::health::Health;
use super::super::pass::{pass, Scope};
use super::super::{Drive, Driven, Failing, Kind, Page, Planned, Target, Timer, Worked};
use super::target;
use crate::database::DB;
use crate::index::error::Error;

const KIND: &str = "remote";

/// What a target's turns do, the first one first; the last one repeats.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Works,
    Breaks,
    Hangs,
}

/// What the listing does once when it leaves a target out.
type Dropped = fn(&DB<RegolithStore>, &Script, Target);

#[derive(Default)]
struct Script {
    listed: Atom<Vec<Target>>,
    turns: Atom<RapidHashMap<Target, Vec<Turn>>>,
    /// Every turn made, in order.
    visits: Atom<Vec<Target>>,
    dropped: Atom<Option<Dropped>>,
    /// How many targets the status showed waiting at each look.
    shown: Atom<Vec<usize>>,
}

impl Script {
    fn list(&self, targets: &[Target]) {
        self.listed.store(targets.to_vec());
    }

    fn turns(&self, target: Target, turns: &[Turn]) {
        let mut all = self.turns.load_clone();
        all.insert(target, turns.to_vec());
        self.turns.store(all);
    }

    fn visits(&self, target: Target) -> usize {
        let visits = self.visits.load_clone();
        visits.iter().filter(|visit| **visit == target).count()
    }

    fn look(&self, db: &DB<RegolithStore>) {
        let mut shown = self.shown.load_clone();
        shown.push(db.remote_owed.status().kind(KIND).waiting);
        self.shown.store(shown);
    }
}

struct Scripted(Arc<Script>);

impl Kind<RegolithStore> for Scripted {
    type Plan = ();
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    fn targets(&self, db: &DB<RegolithStore>) -> Result<Vec<(String, Target)>, Error> {
        self.0.look(db);
        let targets = self.0.listed.load_clone();
        if targets.is_empty() {
            if let Some(dropped) = self.0.dropped.load_clone() {
                self.0.dropped.store(None);
                dropped(db, &self.0, target(KIND, 1));
            }
        }
        Ok(targets.iter().map(|t| (t.id.to_string(), *t)).collect())
    }

    async fn plan(
        &self,
        _db: &DB<RegolithStore>,
        _label: &str,
        target: Target,
        _page: &Page,
    ) -> Result<Planned<(), Error>, Error> {
        let turns = self.0.turns.load_clone();
        let turns = turns.get(&target).cloned().unwrap_or_default();
        let visit = self.0.visits(target);
        let mut visits = self.0.visits.load_clone();
        visits.push(target);
        self.0.visits.store(visits);
        match turns.get(visit).or(turns.last()) {
            Some(Turn::Hangs) => std::future::pending().await,
            Some(Turn::Breaks) => Err(Error::Other("the remote is down".into())),
            Some(Turn::Works) | None => Ok(Planned::Nothing),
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

/// Retries are due at once, sweeps never.
#[derive(Clone)]
struct RetriesOnly;

impl Timer for RetriesOnly {
    type Sleep = Pin<Box<dyn Future<Output = ()>>>;

    fn sleep(&mut self, after: Duration) -> Option<Self::Sleep> {
        match after < Duration::from_secs(1) {
            true => Some(Box::pin(std::future::ready(()))),
            false => Some(Box::pin(std::future::pending())),
        }
    }
}

/// What the test waits for the lanes to do.
trait Holds: Fn() -> bool {}

impl<F> Holds for F where F: Fn() -> bool {}

/// Runs the lanes of `script` until `until` holds, for a bounded time.
async fn run_until<U>(db: &Arc<DB<RegolithStore>>, script: &Arc<Script>, until: U) -> bool
where
    U: Holds,
{
    let kinds: Vec<Box<dyn Drive<RegolithStore>>> =
        vec![Box::new(Driven(Arc::new(Scripted(Arc::clone(script)))))];
    let handle = Arc::clone(db);
    let timer = || {
        // The router takes one for each lane it opens, in the middle of a handover.
        script.look(db);
        RetriesOnly
    };
    let lanes = Router::run(move || Some(Arc::clone(&handle)), timer, kinds);
    let watch = async {
        for _ in 0..10_000 {
            if until() {
                return true;
            }
            workers::yield_now().await;
        }
        false
    };
    let (lanes, watch) = (std::pin::pin!(lanes), std::pin::pin!(watch));
    match futures::future::select(lanes, watch).await {
        futures::future::Either::Left(_) => false,
        futures::future::Either::Right((held, _)) => held,
    }
}

fn db() -> Arc<DB<RegolithStore>> {
    Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap())
}

fn targets<const N: usize>(ids: [u32; N]) -> [Target; N] {
    ids.map(|id| target(KIND, id))
}

/// A pass of the local lane that lists none of its targets any more forgets
/// them, and nothing that another lane was asked or remembers.
#[test]
fn a_lane_takes_and_forgets_nothing_of_another_lane() {
    workers::block_on(async {
        let db = db();
        let script = Arc::new(Script::default());
        let [failing, asked] = targets([1, 2]);
        script.list(&[failing, asked]);
        script.turns(failing, &[Turn::Breaks, Turn::Hangs]);
        assert!(run_until(&db, &script, || script.visits(failing) == 2).await);
        db.remote_owed.requests.request(asked);
        assert_ne!(db.remote_owed.failing(failing), Failing::Nothing);
        let before = db.remote_owed.status();

        let empty = Arc::new(Script::default());
        let kinds: Vec<Box<dyn Drive<RegolithStore>>> =
            vec![Box::new(Driven(Arc::new(Scripted(empty))))];
        let mut health = Health::default();
        for scope in [Scope::Sweep, Scope::Requests, Scope::Retry(failing)] {
            pass(&db, &db.owed, &kinds, &mut health, scope).await;
        }

        assert_eq!(db.remote_owed.status(), before);
        let requested: RapidHashSet<Target> = db.remote_owed.requests.take(|_| {});
        assert!(requested.contains(&asked));
    })
    .unwrap();
}

#[test]
fn a_target_that_hangs_holds_up_no_other() {
    workers::block_on(async {
        let (db, script) = (db(), Arc::new(Script::default()));
        let [hangs, works] = targets([1, 2]);
        script.list(&[hangs, works]);
        script.turns(hangs, &[Turn::Hangs]);
        script.turns(works, &[Turn::Works]);

        assert!(
            run_until(&db, &script, || script.visits(hangs) == 1
                && script.visits(works) == 1)
            .await
        );
    })
    .unwrap();
}

/// Targets that failed and now hang hold two slots at most, however many they
/// are, so a target asked for after them still gets one.
#[test]
fn hanging_targets_leave_slots_for_the_others() {
    workers::block_on(async {
        let (db, script) = (db(), Arc::new(Script::default()));
        let hanging = targets([1, 2, 3, 4, 5]);
        let works = target(KIND, 6);
        script.list(&hanging);
        for target in hanging {
            script.turns(target, &[Turn::Breaks, Turn::Hangs]);
        }
        let stuck = || {
            hanging
                .iter()
                .filter(|target| script.visits(**target) == 2)
                .count()
        };
        let asked = std::cell::Cell::new(false);

        let held = run_until(&db, &script, || {
            if stuck() == 2 && !asked.replace(true) {
                script.list(&[&hanging[..], &[works]].concat());
                db.remote_owed.requests.request(works);
            }
            script.visits(works) == 1
        })
        .await;

        assert!(held);
        assert_eq!(stuck(), 2, "the others wait for a slot of their own");
    })
    .unwrap();
}

/// A lane that finds its target dropped ends. What it was asked meanwhile is
/// not lost when the target comes back.
#[test]
fn a_request_for_a_target_that_comes_back_is_not_lost() {
    workers::block_on(async {
        let (db, script) = (db(), Arc::new(Script::default()));
        let [target] = targets([1]);
        script.list(&[target]);
        let step = std::cell::Cell::new(0);

        let held = run_until(&db, &script, || {
            if step.get() == 0 && script.visits(target) == 1 {
                step.set(1);
                // It comes back, and is asked for, while its lane finds it gone.
                script.dropped.store(Some(|db, script, target| {
                    script.list(&[target]);
                    let lane = db.remote_owed.lanes.get(&target).unwrap();
                    lane.owed.requests.request(target);
                }));
                script.list(&[]);
                db.remote_owed.requests.request(target);
            }
            script.visits(target) == 2
        })
        .await;

        assert!(held, "{} visits", script.visits(target));
    })
    .unwrap();
}

/// A target asked for waits in the status until its first turn, also while the
/// router opens its lane, which looks for it once and turns once.
#[test]
fn a_target_waits_while_its_lane_opens() {
    workers::block_on(async {
        let (db, script) = (db(), Arc::new(Script::default()));
        let [target] = targets([1]);
        let asked = std::cell::Cell::new(false);
        let after = std::cell::Cell::new(0);

        let held = run_until(&db, &script, || {
            if !asked.replace(true) {
                script.list(&[target]);
                script.shown.store(Vec::new());
                db.remote_owed.requests.request(target);
            }
            after.set(after.get() + script.visits(target));
            after.get() > 100
        })
        .await;

        assert!(held);
        assert_eq!(script.shown.load_clone(), [1, 1], "as it opens and lists");
        assert_eq!(script.visits(target), 1);
    })
    .unwrap();
}

/// A request whose target comes back while its new lane lists it is kept.
#[test]
fn a_request_for_a_target_that_comes_back_as_its_lane_opens_is_not_lost() {
    workers::block_on(async {
        let (db, script) = (db(), Arc::new(Script::default()));
        let [target] = targets([1]);
        let asked = std::cell::Cell::new(false);

        let held = run_until(&db, &script, || {
            if !asked.replace(true) {
                script.dropped.store(Some(|db, script, target| {
                    script.list(&[target]);
                    db.remote_owed.requests.request(target);
                }));
                db.remote_owed.requests.request(target);
            }
            script.visits(target) == 1
        })
        .await;

        assert!(held, "{} visits", script.visits(target));
    })
    .unwrap();
}
