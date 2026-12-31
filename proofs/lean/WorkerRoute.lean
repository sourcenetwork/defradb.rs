-- The story. A reader hands a small job to one of several workers. A worker
-- with nothing to do goes to sleep after a moment, and waking it takes longer
-- than many jobs do. So a reader goes back to the worker it used last, while
-- that one is free, and else draws two workers and takes the less busy one.
-- What must never happen: going back makes a job wait behind other work that
-- drawing would have avoided, or lands it on a worker that is stuck.
-- Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::least_loaded
-- and PoolShared::lighter_of_two; worker/shared.rs WorkerShared::free.
namespace WorkerRoute -- Keep these names local to this proof.
-- What a reader sees of a worker when it chooses.
structure Worker where
  index : Nat  -- Its place among the workers.
  load : Nat  -- The jobs handed to it and not finished.
  inTask : Bool  -- It runs a task, or has one ready, maybe one it started itself.
  stuck : Bool  -- What it runs, a task or its storage work, has run past the limit.
  stopped : Bool  -- It has stopped for good and refuses what reaches it.
deriving DecidableEq -- Two readings can be compared.
-- Free means the reader sees nothing that a job handed over now would wait for.
-- Another reader may see the same and arrive first: both jobs then run there, one
-- after the other, as two readers that drew the same worker always did.
def free (w : Worker) : Bool := w.load == 0 && !w.inTask && !w.stuck && !w.stopped
-- Two drawn workers: the less busy one, around a stuck one. When both are stuck,
-- the first candidate that is not, and the first draw when there is none.
def lighterOfTwo (candidates : List Worker) (a b : Worker) : Worker :=
  match a.stuck, b.stuck with  -- Look at which of the two is stuck.
  | false, false => if b.load < a.load then b else a  -- Neither: compare them.
  | false, true => a  -- Only the second is.
  | true, false => b  -- Only the first is.
  | true, true => (candidates.find? (fun w => !w.stuck)).getD a  -- Both are.
-- The rule: the last worker when it is a candidate and free, else the draw.
def leastLoaded (candidates : List Worker) (last : Option Worker) (a b : Worker) : Worker :=
  match last with  -- A reader that never chose has no last worker.
  | some w => if free w && decide (w ∈ candidates) then w else lighterOfTwo candidates a b
  | none => lighterOfTwo candidates a b  -- It draws.
-- A draw names a candidate, so a job never leaves the workers it may use.
theorem draw_in_candidates (candidates : List Worker) (a b : Worker)
    (ha : a ∈ candidates) (hb : b ∈ candidates) : lighterOfTwo candidates a b ∈ candidates := by
  unfold lighterOfTwo  -- Go through the four cases.
  split  -- One goal for each.
  · split <;> assumption  -- One of the two drawn.
  · exact ha  -- The first.
  · exact hb  -- The second.
  · cases found : candidates.find? (fun w => !w.stuck) with  -- Was one found that is not stuck?
    | none => simpa using ha  -- No: the first draw.
    | some w => simpa using List.mem_of_find?_eq_some found  -- Yes: it came from the candidates.
-- The rule names a candidate too.
theorem in_candidates (candidates : List Worker) (last : Option Worker) (a b : Worker)
    (ha : a ∈ candidates) (hb : b ∈ candidates) : leastLoaded candidates last a b ∈ candidates := by
  have draw := draw_in_candidates candidates a b ha hb  -- The draw is one.
  unfold leastLoaded  -- Is there a last worker?
  split  -- Two cases.
  · split  -- Is it free and a candidate?
    · rename_i back; simp only [Bool.and_eq_true, decide_eq_true_eq] at back; exact back.2  -- Yes, checked.
    · exact draw  -- No: the draw.
  · exact draw  -- None: the draw.
-- A draw is stuck only when every worker is.
theorem draw_not_stuck (candidates : List Worker) (a b w : Worker)
    (hw : w ∈ candidates) (ok : w.stuck = false) : (lighterOfTwo candidates a b).stuck = false := by
  unfold lighterOfTwo  -- The same four cases.
  split  -- One goal for each.
  · split <;> assumption  -- Neither drawn worker is stuck.
  · assumption  -- The first is not.
  · assumption  -- The second is not.
  · cases found : candidates.find? (fun w => !w.stuck) with  -- Both are: search.
    | none => simp [List.find?_eq_none] at found; simp [found w hw] at ok  -- But `w` would be found.
    | some v => simpa using List.find?_some found  -- What is found is not stuck.
-- So is the rule: it never prefers a stuck worker for being the last one.
theorem not_stuck (candidates : List Worker) (last : Option Worker) (a b w : Worker)
    (hw : w ∈ candidates) (ok : w.stuck = false) :
    (leastLoaded candidates last a b).stuck = false := by
  have draw := draw_not_stuck candidates a b w hw ok  -- The draw is not stuck.
  unfold leastLoaded  -- Is there a last worker?
  split  -- Two cases.
  · split  -- Is it free and a candidate?
    · rename_i back; simp [free] at back; exact back.1.1.2  -- Free includes not being stuck.
    · exact draw  -- No: the draw.
  · exact draw  -- None: the draw.
-- By what the reader sees, going back never joins a longer queue: the worker
-- chosen has no more jobs than the one the draw would have named.
theorem never_behind_more (candidates : List Worker) (last : Option Worker) (a b : Worker) :
    (leastLoaded candidates last a b).load ≤ (lighterOfTwo candidates a b).load := by
  unfold leastLoaded  -- Is there a last worker?
  split  -- Two cases.
  · split  -- Is it free and a candidate?
    · rename_i back; simp [free] at back; omega  -- Free means no jobs, and no load is below 0.
    · exact Nat.le_refl _  -- The draw itself.
  · exact Nat.le_refl _  -- The draw itself.
-- A last worker that has a job, runs a task or is stuck changes nothing: the
-- reader draws as one that never chose does.
theorem busy_is_left (candidates : List Worker) (w a b : Worker) (busy : free w = false) :
    leastLoaded candidates (some w) a b = leastLoaded candidates none a b := by
  simp [leastLoaded, busy]  -- The check fails, so both draw.
-- A last worker that stopped is one of those: a reader whose job it refused draws
-- again, and so can reach a worker that runs.
theorem stopped_is_left (candidates : List Worker) (w a b : Worker) (gone : w.stopped = true) :
    leastLoaded candidates (some w) a b = leastLoaded candidates none a b :=
  busy_is_left candidates w a b (by simp [free, gone])  -- A stopped worker is not free.
-- A free last worker is used again, however the draw falls.
theorem free_is_kept (candidates : List Worker) (w a b : Worker)
    (idle : free w = true) (here : w ∈ candidates) :
    leastLoaded candidates (some w) a b = w := by
  simp [leastLoaded, idle, here]  -- Both checks pass.
end WorkerRoute -- End the routing rule.
