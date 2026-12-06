//! One pass of the drain task over the targets it should visit.

use rapidhash::RapidHashSet;
use storage::corekv::Store;

use super::health::{Arm, Health};
use super::turn::Progress;
use super::{Drive, Owed, Page, Target};
use crate::database::DB;

/// How many pages a target does in one pass before the others get a turn.
const TURN: usize = 4;

/// Which targets a pass visits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Every target, trying every item.
    Sweep,
    /// The targets asked for, leaving failing ones and failing items alone.
    Requests,
    /// One target whose backoff is due, trying every item.
    Retry(Target),
}

/// What a pass did.
#[derive(Default)]
pub(crate) struct Passed {
    /// How many targets had work.
    pub(crate) worked: usize,
    /// Retry timers to start.
    pub(crate) arms: Vec<Arm>,
}

/// Runs one pass. Each target runs on its own, so one that fails does not
/// stop the others, and one that fails is kept for its retry and the sweep.
pub(crate) async fn pass<S>(
    db: &DB<S>,
    owed: &Owed,
    kinds: &[Box<dyn Drive<S>>],
    health: &mut Health,
    scope: Scope,
) -> Passed
where
    S: Store + 'static,
{
    let requests = &owed.requests;
    let show = |targets: &RapidHashSet<Target>| {
        owed.board.publish(health.view(sorted(targets)));
    };
    let (requested, mut draining) = match scope {
        Scope::Retry(target) => {
            let draining = RapidHashSet::from_iter([target]);
            show(&draining);
            (requests.take_one(target), draining)
        }
        Scope::Sweep | Scope::Requests => {
            let requested = requests.take(show);
            (requested.clone(), requested)
        }
    };
    let mut passed = Passed::default();
    for kind in kinds {
        let targets = match kind.targets(db) {
            Ok(targets) => targets,
            Err(error) => {
                tracing::warn!(kind = kind.name(), %error, "owed work could not list its targets; the next sweep retries");
                for target in requested.iter().filter(|target| target.kind == kind.name()) {
                    requests.defer(*target);
                }
                continue;
            }
        };
        // Dropped while it failed: nothing will visit it again.
        let listed = targets.iter().map(|(_, target)| *target).collect();
        for target in health.forget_absent(kind.name(), &listed) {
            requests.take_one(target);
        }
        for (label, target) in targets {
            let all = match scope {
                Scope::Sweep => true,
                Scope::Retry(due) if due == target => true,
                Scope::Retry(_) => continue,
                Scope::Requests if !requested.contains(&target) => continue,
                Scope::Requests if health.backing_off(target) => {
                    requests.defer(target);
                    continue;
                }
                Scope::Requests => false,
            };
            let stuck = health.stuck(target, all);
            let retried = health.retried(target, all);
            let report = kind
                .turn(
                    db,
                    &label,
                    target,
                    TURN,
                    Page {
                        size: health.size(target),
                        skip: stuck,
                        retried,
                    },
                )
                .await;
            health.turned(&label, target, &report);
            match report.progress {
                Progress::Idle => {}
                Progress::Drained => passed.worked += 1,
                Progress::More => {
                    passed.worked += 1;
                    requests.request(target);
                }
            }
            // Owed again, kept for the sweep without a wake.
            if (report.carried || report.broke.is_some()) && report.progress != Progress::More {
                requests.defer(target);
            }
            passed.arms.extend(health.arm(target));
            health.tidy(target);
            draining.remove(&target);
            owed.board.publish(health.view(sorted(&draining)));
        }
    }
    owed.board.publish(health.view(Vec::new()));
    passed
}

fn sorted(targets: &RapidHashSet<Target>) -> Vec<Target> {
    let mut targets: Vec<Target> = targets.iter().copied().collect();
    targets.sort_unstable();
    targets
}
