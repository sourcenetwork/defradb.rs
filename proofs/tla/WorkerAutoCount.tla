---- MODULE WorkerAutoCount ----
\* The story: a pool picks its automatic worker count from the CPU topology.
\* Every core kind the detector can report is an input: performance cores
\* supply the base on a hybrid chip, efficiency cores first absorb the
\* set-aside cores the pool's other threads need, and cores of unknown kind
\* only count toward the total. The positive CPU quota then caps what remains,
\* and the count never falls below one.
\*
\* What must never happen: the count is zero, it exceeds what the quota leaves
\* after the set-aside (or one if nothing is left), a hybrid chip starts more
\* workers than it has performance cores, or efficiency cores fail to absorb
\* a set-aside they can hold. On an efficiency shortfall, performance cores
\* must give up exactly the uncovered share before the cap and floor. A chip
\* with no performance cores must use the homogeneous count.
\*
\* The configuration bounds every input to a small range, so TLC checks these
\* promises over every small topology, quota and set-aside in that range, not
\* over one example. One constant switches a planted bug on; a RED
\* configuration sets it and expects the invariant it breaks to fail.
\*
\* Every count here is in units as `auto_count` counts them: one per core, or
\* the core's logical CPUs when SMT siblings are used. Which unit applies is
\* fixed per run, so the arithmetic is the same.
\*
\* Correspondence: crates/foundation/workers/src/placement/mod.rs auto_count.
EXTENDS Naturals

\* The smaller of two numbers.
Min(a, b) == IF a <= b THEN a ELSE b
\* The larger of two numbers.
Max(a, b) == IF a >= b THEN a ELSE b
\* The difference of two numbers, stopping at zero as unsigned CPU counts do.
Sub(a, b) == IF a >= b THEN a - b ELSE 0

\* The largest count of each core kind, the largest quota and the largest
\* set-aside the configuration checks, and the bug it plants ("none" keeps
\* every guard).
CONSTANTS MaxPerformance, MaxEfficiency, MaxUnknown, MaxQuota, MaxSetAside, Bug

\* One CPU topology's inputs and the count chosen for it, and nothing else:
\* this is a pure calculation, so time only stutters.
VARIABLES performance, efficiency, unknown, quota, setAside, count
\* Every input and the count, for a stuttering step.
vars == <<performance, efficiency, unknown, quota, setAside, count>>

\* All CPUs the topology reports, of every kind.
All == performance + efficiency + unknown
\* The CPUs the positive quota allows.
Usable == Min(All, quota)
\* The set-aside cores the efficiency cores can absorb, unless that guard is broken.
KeptFromEfficiency == IF Bug # "efficiency" THEN Min(efficiency, setAside) ELSE 0
\* The set-aside cores the performance cores must absorb.
KeptFromPerformance ==
  IF Bug # "efficiency" THEN Sub(setAside, KeptFromEfficiency) ELSE setAside
\* The worker candidate before the quota cap and the minimum-one floor.
Candidate ==
  IF performance > 0 /\ Bug # "hybrid"
    \* A hybrid gives up the remaining set-aside. One bug skips the
    \* subtraction; another charges performance for the full set-aside.
    THEN CASE Bug = "performance" -> performance
           [] Bug = "coveredPerformance" /\ setAside <= efficiency -> Sub(performance, setAside)
           [] Bug = "overPerformance" /\ setAside > efficiency -> Sub(performance, setAside)
           [] OTHER -> Sub(performance, KeptFromPerformance)
    \* The homogeneous base starts from all cores.
    ELSE Sub(All, setAside)
\* The candidate the quota caps, unless that guard is broken.
QuotaBound == IF Bug # "quota" THEN Sub(Usable, setAside) ELSE Sub(All, setAside)
\* The count the code chose before this change: a hybrid chip took every performance core.
Old == IF performance > 0 THEN performance ELSE Max(1, Sub(Usable, setAside))
\* The count before the minimum-one floor, unless that guard is broken.
Unguarded == Min(Candidate, QuotaBound)
\* The documented count, or the planted bug's count.
Count ==
  CASE Bug = "old" -> Old
    [] Bug = "minimum" -> Unguarded
    [] OTHER -> Max(1, Unguarded)

\* Start from one small topology, its quota, its set-aside and the count chosen for it.
Init ==
  /\ performance \in 0 .. MaxPerformance
  /\ efficiency \in 0 .. MaxEfficiency
  /\ unknown \in 0 .. MaxUnknown
  /\ quota \in 0 .. MaxQuota
  /\ setAside \in 0 .. MaxSetAside
  /\ count = Count
\* Nothing changes: the count is a function of the inputs.
Next == UNCHANGED vars
\* The complete behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: no topology, quota and set-aside chooses zero workers.
INV_AtLeastOne == count >= 1
\* Promise: choose at most what the quota leaves after the set-aside, or one if nothing is left.
INV_WithinUsable == count <= Max(1, Sub(Usable, setAside))
\* Promise: a hybrid chip never starts more workers than it has performance cores.
INV_AtMostPerformance == performance = 0 \/ count <= performance
\* Promise: when the efficiency cores cover the set-aside and the quota still
\* leaves the performance cores, every one of them works.
INV_EfficiencyAbsorbs ==
  ~(performance > 0 /\ setAside <= efficiency /\ Sub(Usable, setAside) >= performance)
    \/ count = performance
\* Promise: efficiency takes the whole set-aside even when the quota caps the remaining workers.
INV_EfficiencyCovers ==
  ~(performance > 0 /\ setAside <= efficiency)
    \/ count = Max(1, Min(performance, Sub(Usable, setAside)))
\* Promise: when efficiency cores cannot cover the set-aside, performance cores
\* give up exactly the rest before applying the quota cap and the floor of one.
INV_PerformanceGivesRest ==
  ~(performance > 0 /\ setAside > efficiency)
    \/ count = Max(1, Min(Sub(performance, setAside - efficiency), Sub(Usable, setAside)))
\* Promise: without performance cores, use the usable CPUs less the set-aside, with a floor of one.
INV_NoPerformance == performance # 0 \/ count = Max(1, Sub(Usable, setAside))
====
