/-!
# VectorCacheReclamation: a reclaimed code table is paid for until it is gone, and only once

The story, in plain words. A node keeps the codes of its DiskANN indexes in
memory under one budget of bytes. The budget is one counter of bytes held.
When an index has gone idle, a busy index may take its code table away: the
table is retired. Searches that were reading the table keep reading it, so
its bytes are still in memory. They stay in the counter until the last such
search lets go; then they leave the counter, once. After that the index is
like any other: a reload takes room for its codes again, if it fits.

This file follows one such table and the counter through every order of
steps:

* `reclaim readers`: the table is retired while `readers` searches read it;
* `leave`: one of those searches lets go;
* `take n`: another cache asks for `n` bytes, and gets them only if they fit;
* `release n`: another cache gives `n` bytes back;
* `reload n`: the index, its table gone, loads `n` bytes of codes again.

What must never happen:
* the counter stops being exactly what the other caches hold plus this table
  while it is in memory (`step_accounted`, `run_accounted`);
* the counter passes the limit (`step_within`, `run_within`);
* a table still being read is no longer counted (`read_table_is_counted`), or
  its room is handed to someone else (`no_room_while_read`);
* the table's bytes leave the counter twice, or not at all once the last
  reader is gone (`last_reader_frees_exactly`, `freed_table_frees_nothing`,
  `readers_drain`);
* a reload after reclamation takes room without asking (`reload_reserves`).

The interleavings with searches, reloads and drops are the TLA+ model
`proofs/tla/VectorCacheReclamation.tla`; this file carries the arithmetic it
takes on trust by giving every table one unit.

Rust anchors: `CodeCache::take` (the swap that retires the table without
releasing its charge) in
`crates/database/db/src/index/vector/engine/diskann/cache.rs`, `Charge::grow`
(the admission) and `Charge`'s `Drop` (the release when the last holder lets
go) in `crates/database/db/src/index/vector/budget.rs`, and `Reload::insert`
(the reload taking room again) in
`crates/database/db/src/index/vector/engine/diskann/reload.rs`.
-/

namespace VectorCacheReclamation

-- Where the table is in its life.
inductive Phase where
  -- It is the index's current table.
  | published
  -- It was taken away, and `more + 1` searches still read it.
  | retired (more : Nat)
  -- Nobody holds it: its memory is gone.
  | freed
  deriving DecidableEq, Repr

-- The budget and the table followed.
structure State where
  -- The bytes the budget allows.
  limit : Nat
  -- The budget's counter: the bytes it believes are held.
  used : Nat
  -- The bytes every other cache holds.
  other : Nat
  -- The bytes of the table followed.
  bytes : Nat
  -- Where that table is in its life.
  phase : Phase
  deriving Repr

-- The bytes the table has in memory: all of them until it is freed.
def inMemory (s : State) : Nat :=
  match s.phase with
  -- A freed table has none;
  | .freed => 0
  -- a published or retired one has them all.
  | _ => s.bytes

-- The counter is exactly what is in memory: the other caches and the table.
def Accounted (s : State) : Prop := s.used = s.other + inMemory s

-- The counter is within the limit.
def Within (s : State) : Prop := s.used ≤ s.limit

-- The things that can happen.
inductive Step where
  -- The table is retired while `readers` searches read it.
  | reclaim (readers : Nat)
  -- One search reading the retired table lets go.
  | leave
  -- Another cache asks for `n` bytes.
  | take (n : Nat)
  -- Another cache gives `n` bytes back.
  | release (n : Nat)
  -- The index loads `n` bytes of codes again.
  | reload (n : Nat)

-- The table's bytes leave the counter and the table is gone.
def free (s : State) : State :=
  { s with used := s.used - s.bytes, phase := .freed }

-- One step.
def step (s : State) : Step → State
  -- Retiring only happens to a published table.
  | .reclaim readers =>
    match s.phase, readers with
    -- Nobody reads it: it is freed at once.
    | .published, 0 => free s
    -- Searches read it: it stays in memory, and in the counter.
    | .published, more + 1 => { s with phase := .retired more }
    -- A table that is not published cannot be retired.
    | _, _ => s
  -- A reader lets go.
  | .leave =>
    match s.phase with
    -- It was the last one: the table is freed.
    | .retired 0 => free s
    -- Others remain: one fewer reads it.
    | .retired (more + 1) => { s with phase := .retired more }
    -- Nobody was reading a retired table: nothing happens.
    | _ => s
  -- Another cache takes `n` bytes if they fit beside what is held.
  | .take n =>
    if s.used + n ≤ s.limit then { s with used := s.used + n, other := s.other + n }
    -- They do not fit: nothing is taken.
    else s
  -- Another cache gives back `n` of the bytes it holds.
  | .release n =>
    if n ≤ s.other then { s with used := s.used - n, other := s.other - n }
    -- It does not hold that many: nothing happens.
    else s
  -- The index reloads once its old table is gone, if the codes fit.
  | .reload n =>
    match s.phase with
    | .freed =>
      if s.used + n ≤ s.limit then { s with used := s.used + n, bytes := n, phase := .published }
      -- They do not fit: the index stays without codes.
      else s
    -- A table still in memory is not reloaded over here.
    | _ => s

-- A whole run: the steps one after another.
def run (s : State) (steps : List Step) : State := steps.foldl step s

-- Promise: no step makes the counter disagree with what is in memory.
theorem step_accounted (s : State) (e : Step)
    -- Given the counter agrees before the step,
    (h : Accounted s) :
    -- it agrees after it.
    Accounted (step s e) := by
  -- Name the parts of the state, so each case can be computed.
  obtain ⟨limit, used, other, bytes, phase⟩ := s
  -- Look at each kind of step.
  cases e with
  -- Retiring: by phase, and by whether anyone reads the table. Freed at
  -- once, the bytes leave both sides; still read, neither side changes.
  | reclaim readers =>
    cases phase <;> cases readers <;> simp_all [step, free, Accounted, inMemory]
  -- A reader leaving: the last one takes the bytes off both sides, any
  -- other changes neither.
  | leave =>
    cases phase with
    | published => simpa [step, Accounted, inMemory] using h
    | retired more => cases more <;> simp_all [step, free, Accounted, inMemory]
    | freed => simpa [step, Accounted, inMemory] using h
  -- An admission: both sides grow by `n`, or nothing changes.
  | take n =>
    by_cases hfits : used + n ≤ limit
    · cases phase <;> simp_all [step, Accounted, inMemory] <;> omega
    · simpa [step, hfits] using h
  -- A release: both sides shrink by `n`, or nothing changes.
  | release n =>
    by_cases hheld : n ≤ other
    · cases phase <;> simp_all [step, Accounted, inMemory] <;> omega
    · simpa [step, hheld] using h
  -- A reload: the table is back with `n` bytes and the counter grew by `n`.
  | reload n =>
    by_cases hfits : used + n ≤ limit
    · cases phase <;> simp_all [step, Accounted, inMemory]
    -- The codes do not fit: the step leaves the state as it was.
    · have hsame : step ⟨limit, used, other, bytes, phase⟩ (.reload n)
          = ⟨limit, used, other, bytes, phase⟩ := by
        cases phase <;> simp [step, hfits]
      rw [hsame]
      exact h

-- Promise: no step takes the counter past the limit.
theorem step_within (s : State) (e : Step)
    -- Given the counter is within the limit before the step,
    (h : Within s) :
    -- it is within the limit after it.
    Within (step s e) := by
  -- Name the parts of the state, so each case can be computed.
  obtain ⟨limit, used, other, bytes, phase⟩ := s
  -- Look at each kind of step.
  cases e with
  -- Retiring never adds to the counter.
  | reclaim readers =>
    cases phase <;> cases readers <;> simp_all [step, free, Within] <;> omega
  -- A reader leaving never adds to the counter.
  | leave =>
    cases phase with
    | published => simpa [step, Within] using h
    | retired more => cases more <;> simp_all [step, free, Within] <;> omega
    | freed => simpa [step, Within] using h
  -- An admission adds only what its check allowed.
  | take n =>
    by_cases hfits : used + n ≤ limit
    · simp_all [step, Within]
    · simpa [step, hfits] using h
  -- A release only subtracts.
  | release n =>
    by_cases hheld : n ≤ other
    · simp_all [step, Within]
      omega
    · simpa [step, hheld] using h
  -- A reload adds only what its check allowed.
  | reload n =>
    by_cases hfits : used + n ≤ limit
    · cases phase <;> simp_all [step, Within]
    -- The codes do not fit: the step leaves the state as it was.
    · have hsame : step ⟨limit, used, other, bytes, phase⟩ (.reload n)
          = ⟨limit, used, other, bytes, phase⟩ := by
        cases phase <;> simp [step, hfits]
      rw [hsame]
      exact h

-- Promise: after any run of steps the counter still agrees with memory.
theorem run_accounted (steps : List Step) (s : State)
    -- Given the counter agrees at the start,
    (h : Accounted s) :
    -- it agrees at the end.
    Accounted (run s steps) := by
  -- Go through the run one step at a time.
  induction steps generalizing s with
  -- No steps: nothing changed.
  | nil => exact h
  -- One step keeps the agreement, and the rest of the run follows from it.
  | cons e rest ih => exact ih (step s e) (step_accounted s e h)

-- Promise: after any run of steps the counter is still within the limit.
theorem run_within (steps : List Step) (s : State)
    -- Given the counter is within the limit at the start,
    (h : Within s) :
    -- it is within the limit at the end.
    Within (run s steps) := by
  -- Go through the run one step at a time.
  induction steps generalizing s with
  -- No steps: nothing changed.
  | nil => exact h
  -- One step stays within the limit, and the rest of the run follows.
  | cons e rest ih => exact ih (step s e) (step_within s e h)

-- Promise: after any run, a table searches still read is fully counted.
theorem read_table_is_counted (steps : List Step) (s : State) (more : Nat)
    -- Given the counter agrees at the start,
    (h : Accounted s)
    -- and at the end the table is retired with searches still reading it,
    (hread : (run s steps).phase = .retired more) :
    -- the counter holds the other caches' bytes and all of the table's.
    (run s steps).used = (run s steps).other + (run s steps).bytes := by
  -- The counter agrees with memory after the run,
  have hacc := run_accounted steps s h
  -- and a retired table has all its bytes in memory.
  unfold Accounted inMemory at hacc
  simp_all

-- Promise: while searches read the retired table, nobody gets its room.
theorem no_room_while_read (s : State) (more n : Nat)
    -- Given the counter agrees,
    (h : Accounted s)
    -- the table is retired and still read,
    (hread : s.phase = .retired more)
    -- and `n` more bytes fit only if the table's room were free,
    (hfull : s.other + s.bytes + n > s.limit) :
    -- the admission is refused and nothing changes.
    step s (.take n) = s := by
  -- The counter holds the table's bytes too,
  unfold Accounted inMemory at h
  -- so the admission's own check fails.
  unfold step
  simp_all
  omega

-- Promise: the last reader leaving frees exactly the table's bytes.
theorem last_reader_frees_exactly (s : State)
    -- Given the counter agrees
    (h : Accounted s)
    -- and one search still reads the retired table,
    (hread : s.phase = .retired 0) :
    -- once it leaves the table is gone and the counter holds only the others.
    (step s .leave).phase = .freed ∧ (step s .leave).used = s.other := by
  -- The counter was the others plus the table,
  unfold Accounted inMemory at h
  -- and the step subtracts the table's bytes.
  unfold step free
  simp_all

-- Promise: a table that is gone frees nothing more, whoever lets go.
theorem freed_table_frees_nothing (s : State)
    -- Given the table is already freed,
    (hfreed : s.phase = .freed) :
    -- a late `leave` changes nothing: the bytes are given back once.
    step s .leave = s := by
  -- The step looks at the phase and finds no reader to remove.
  unfold step
  simp_all

-- `count` readers leaving, one after another.
def leaves (count : Nat) : List Step := List.replicate count Step.leave

-- Promise: when every reader has left, the table's bytes are back, whatever
-- the number of readers was.
theorem readers_drain (more : Nat) (s : State)
    -- Given the counter agrees
    (h : Accounted s)
    -- and `more + 1` searches read the retired table,
    (hread : s.phase = .retired more) :
    -- after they all leave the table is gone and the counter holds the others.
    (run s (leaves (more + 1))).phase = .freed
      ∧ (run s (leaves (more + 1))).used = s.other := by
  -- Count the readers down.
  induction more generalizing s with
  -- One reader: this is `last_reader_frees_exactly`.
  | zero =>
    have hlast := last_reader_frees_exactly s h hread
    simpa [run, leaves, List.replicate] using hlast
  -- One more reader: the first to leave keeps the table retired and counted,
  | succ fewer ih =>
    -- so the state after that first leave still agrees,
    have hacc : Accounted (step s .leave) := step_accounted s .leave h
    -- still has `fewer + 1` readers,
    have hphase : (step s .leave).phase = .retired fewer := by
      unfold step
      simp_all
    -- and the other caches hold what they held.
    have hother : (step s .leave).other = s.other := by
      unfold step
      simp_all
    -- The remaining readers drain by the induction hypothesis.
    have hrest := ih (step s .leave) hacc hphase
    -- The run is that first leave followed by the rest.
    have hrun : run s (leaves (fewer + 1 + 1)) = run (step s .leave) (leaves (fewer + 1)) := by
      simp [run, leaves, List.replicate]
    rw [hrun, ← hother]
    exact hrest

-- Promise: a reload after reclamation takes its room from the budget again.
theorem reload_reserves (s : State) (n : Nat)
    -- Given the old table is gone,
    (hfreed : s.phase = .freed) :
    -- if the codes fit, the counter grows by exactly their bytes;
    (s.used + n ≤ s.limit → (step s (.reload n)).used = s.used + n
        ∧ (step s (.reload n)).phase = .published)
    -- if they do not, the reload keeps nothing.
    ∧ (s.used + n > s.limit → step s (.reload n) = s) := by
  -- Name the parts of the state; its phase is `freed`.
  obtain ⟨limit, used, other, bytes, phase⟩ := s
  subst hfreed
  constructor
  -- They fit: the counter grows and the table is published.
  · intro hfits
    simp [step, hfits]
  -- They do not fit: the state is unchanged.
  · intro hfull
    have hnot : ¬ (used + n ≤ limit) := by
      simp only at hfull
      omega
    simp [step, hnot]

end VectorCacheReclamation
