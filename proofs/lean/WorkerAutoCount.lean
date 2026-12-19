/-!
# WorkerAutoCount: hybrid worker sizing

The story, in plain words. A pool chooses how many workers to start. Every core
kind the detector can report is an input. When the topology has performance
cores, it starts one worker per performance core, except for set-aside cores the
efficiency cores cannot hold. A topology with no performance core starts one
worker per CPU it may use, less the set-aside. Either result is capped by the
positive CPU quota after that set-aside is subtracted, and every architecture
starts at least one worker. Cores of unknown kind only count toward the total.

What must never happen: the quota does not cap the result, efficiency cores
fail to absorb a set-aside they can hold, a hybrid topology starts more workers
than it has performance cores, or the result falls to zero. When efficiency
falls short, performance must give up exactly the uncovered share before the
quota cap and floor. When there are no performance cores, the count is exactly
the usable CPUs less the set-aside, with a floor of one.

Every count here is in units as `auto_count` counts them: one per core, or the
core's logical CPUs when SMT siblings are used.

Rust anchor: `crates/foundation/workers/src/placement/mod.rs auto_count`.
-/

namespace WorkerAutoCount

-- The CPUs allowed by a positive quota, or all CPUs when the quota is at least all of them.
def usable (all quota : Nat) : Nat :=
  -- Take the smaller of the machine's CPUs and the quota.
  Nat.min all quota

-- Set-aside cores the efficiency cores can hold.
def keptFromEfficiency (efficiency setAside : Nat) : Nat :=
  -- At most the efficiency count, and at most the set-aside count.
  Nat.min efficiency setAside

-- Set-aside cores left for performance cores to absorb.
def keptFromPerformance (efficiency setAside : Nat) : Nat :=
  -- Subtract the efficiency share, stopping at zero.
  setAside - keptFromEfficiency efficiency setAside

-- All CPUs the topology reports, of every kind.
def all (performance efficiency unknown : Nat) : Nat :=
  -- Sum the three core kinds the detector reports.
  performance + efficiency + unknown

-- The candidate worker count before quota and the minimum-one floor.
def candidate (performance efficiency unknown setAside : Nat) : Nat :=
  -- A hybrid topology starts from its performance cores; an unknown topology uses all.
  if performance > 0 then
    performance - keptFromPerformance efficiency setAside
  else
    all performance efficiency unknown - setAside

-- The pool's automatic worker count.
def count (performance efficiency unknown quota setAside : Nat) : Nat :=
  -- Cap the candidate by the quota left after set-aside, then keep at least one.
  Nat.max 1
    (Nat.min
      (candidate performance efficiency unknown setAside)
      (usable (all performance efficiency unknown) quota - setAside))

-- Promise: no topology, quota and set-aside can choose zero workers.
theorem never_zero (performance efficiency unknown quota setAside : Nat) :
    1 <= count performance efficiency unknown quota setAside := by
  -- The final maximum imposes the lower bound.
  unfold count
  exact Nat.le_max_left 1 _

-- Promise: no topology, quota and set-aside can choose more workers than the quota leaves after the set-aside, or one when that is zero.
theorem within_usable (performance efficiency unknown quota setAside : Nat) :
    count performance efficiency unknown quota setAside <=
      Nat.max 1 (usable (all performance efficiency unknown) quota - setAside) := by
  -- The candidate is capped by the quota-bound term; only the floor may exceed it.
  unfold count
  exact Nat.max_le.2
    ⟨Nat.le_max_left 1 _,
     Nat.le_trans (Nat.min_le_right _ _) (Nat.le_max_right 1 _)⟩

-- Promise: a hybrid topology never starts more workers than it has performance cores.
theorem at_most_performance (performance efficiency unknown quota setAside : Nat)
    (hybrid : 0 < performance) :
    count performance efficiency unknown quota setAside <= performance := by
  -- The candidate is the performance cores less a non-negative share.
  unfold count candidate keptFromPerformance keptFromEfficiency
  simp only [hybrid, if_true]
  have bounded :
      Nat.min (performance - (setAside - Nat.min efficiency setAside))
          (usable (all performance efficiency unknown) quota - setAside) <= performance :=
    Nat.le_trans (Nat.min_le_left _ _) (Nat.sub_le _ _)
  exact Nat.max_le.2 ⟨hybrid, bounded⟩

-- Promise: when the efficiency cores cover the set-aside and the quota still leaves the performance cores, all of them work.
theorem efficiency_absorbs (performance efficiency unknown quota setAside : Nat)
    (hybrid : 0 < performance) (covers : setAside <= efficiency)
    (fits : performance + setAside <= usable (all performance efficiency unknown) quota) :
    count performance efficiency unknown quota setAside = performance := by
  -- The quota leaves every performance core, and the efficiency cores take the whole set-aside.
  have left : performance <= usable (all performance efficiency unknown) quota - setAside :=
    Nat.le_sub_of_add_le fits
  unfold count candidate keptFromPerformance keptFromEfficiency
  have absorbed : (if performance > 0 then performance - (setAside - Nat.min efficiency setAside)
      else all performance efficiency unknown - setAside) = performance := by
    -- The efficiency cores hold the set-aside, so no performance core is taken.
    simp [hybrid, Nat.min_eq_right covers]
  rw [absorbed]
  show Nat.max 1 (Nat.min performance
      (usable (all performance efficiency unknown) quota - setAside)) = performance
  -- The quota cap leaves the count, and the floor leaves a positive count.
  simp only [Nat.min_eq_left left]
  exact Nat.max_eq_right hybrid

-- Promise: efficiency takes the set-aside even when the quota caps the result.
theorem efficiency_covers (performance efficiency unknown quota setAside : Nat)
    (hybrid : 0 < performance) (covers : setAside <= efficiency) :
    count performance efficiency unknown quota setAside =
      Nat.max 1 (Nat.min performance
        (usable (all performance efficiency unknown) quota - setAside)) := by
  -- Absorbing the full set-aside leaves the performance candidate unchanged.
  simp [count, candidate, keptFromPerformance, keptFromEfficiency,
    hybrid, Nat.min_eq_right covers]

-- Promise: when efficiency cores cannot cover the set-aside, performance gives up exactly the rest before the quota cap and the floor of one.
theorem performance_gives_rest (performance efficiency unknown quota setAside : Nat)
    (hybrid : 0 < performance) (shortfall : efficiency < setAside) :
    count performance efficiency unknown quota setAside =
      Nat.max 1
        (Nat.min (performance - (setAside - efficiency))
          (usable (all performance efficiency unknown) quota - setAside)) := by
  -- Efficiency contributes every core; the cap and floor then act on the exact remainder.
  unfold count candidate keptFromPerformance keptFromEfficiency
  simp only [hybrid, if_true, Nat.min_eq_left (Nat.le_of_lt shortfall)]

-- Promise: with no performance core the count is the usable CPUs less the set-aside, with a floor of one as on the homogeneous path.
theorem no_performance (efficiency unknown quota setAside : Nat) :
    count 0 efficiency unknown quota setAside =
      Nat.max 1 (usable (all 0 efficiency unknown) quota - setAside) := by
  -- With no performance core the candidate is all CPUs less the set-aside, so only the quota can bind.
  unfold count candidate keptFromPerformance keptFromEfficiency usable all
  simp only [Nat.lt_irrefl, if_false, Nat.zero_add]
  show Nat.max 1
      (Nat.min (efficiency + unknown - setAside)
        (Nat.min (efficiency + unknown) quota - setAside)) =
    Nat.max 1 (Nat.min (efficiency + unknown) quota - setAside)
  -- The quota leaves no more than the machine does.
  simp only [Nat.min_eq_right (Nat.sub_le_sub_right (Nat.min_le_left (efficiency + unknown) quota) setAside)]

#print axioms never_zero
#print axioms within_usable
#print axioms at_most_performance
#print axioms efficiency_absorbs
#print axioms efficiency_covers
#print axioms performance_gives_rest
#print axioms no_performance

end WorkerAutoCount
