/-!
The story. A transaction can register work to run only if it ends without
committing: its abort callbacks. Some are async (somebody has to wait for
them) and some are sync (they run on the spot). They sit in two queues, each
run from its front.

A runner that is awaited to the end runs the async ones first, then the sync
ones. A runner can also be cut short between two async callbacks, when the
caller goes away. It cannot wait any more, so it leaves the async ones that
are left to a task of their own and runs the sync ones on the spot. Nobody
says which of the two gets ahead: a sync one may run before an async one
that is left. A discard or a drop is the same thing, cut before the first
callback.

So after a cut this file promises only this: every callback still runs exactly
once in total, the async ones keep their registration order among themselves,
and so do the sync ones. It also proves that a commit runs nothing, and that
passing the callbacks to another transaction keeps their order.

What must never happen: an interrupted run loses the callbacks behind it,
runs one twice, or reorders those of one kind.

Here a callback "runs" when it starts: one that panics has had its run, and
the ones behind it still get theirs.

When the callbacks run at all (which way a transaction ended, and who knows
it) is the TLA+ model's part: proofs/tla/TxnAbortCallbacks.tla.

Rust: crates/engine/storage/src/corekv/callbacks.rs Aborted (run, drop,
forget, hand_to).
-/
namespace TxnAbortCallbacks

-- The two queues. A number names a callback.
structure Aborted where
  asynchronous : List Nat  -- one awaited after the other
  sync : List Nat          -- run on the spot

-- What a runner that is awaited to the end runs, in order.
def runAll (a : Aborted) : List Nat := a.asynchronous ++ a.sync

-- What an interrupted runner ran: the first `n` async callbacks.
def ranBefore (a : Aborted) (n : Nat) : List Nat := a.asynchronous.take n

-- What it leaves in the queues: each callback left its queue as it started.
def leftAfter (a : Aborted) (n : Nat) : Aborted :=
  { a with asynchronous := a.asynchronous.drop n }

-- A commit empties both queues without running them.
def forget (_ : Aborted) : Aborted := { asynchronous := [], sync := [] }

-- Another transaction takes the callbacks in, each behind those of its kind.
def handTo (a txn : Aborted) : Aborted :=
  { asynchronous := txn.asynchronous ++ a.asynchronous  -- its own come first
    sync := txn.sync ++ a.sync }                        -- here too

-- The task runs one queue (`l`) while the spot runner runs the other (`r`),
-- and `out` is the order things happened in. Each step takes the front of one
-- of the two, whichever, until both are empty.
inductive Interleaving : List Nat → List Nat → List Nat → Prop where
  -- Both queues are empty: nothing more runs.
  | done : Interleaving [] [] []
  -- The front of the async queue runs next.
  | asyncNext {x l r out} : Interleaving l r out → Interleaving (x :: l) r (x :: out)
  -- The front of the sync queue runs next.
  | syncNext {x l r out} : Interleaving l r out → Interleaving l (x :: r) (x :: out)

-- A sync one can get ahead: with async 1 and 2 left and sync 3 waiting,
-- "3, 1, 2" is one of the possible orders.
example : Interleaving [1, 2] [3] [3, 1, 2] :=
  .syncNext (.asyncNext (.asyncNext .done))

-- Taking turns runs each callback of both queues as often as it is in them.
theorem Interleaving.count_eq {l r out : List Nat} (turns : Interleaving l r out) (c : Nat) :
    out.count c = (l ++ r).count c := by
  -- Follow the turns one by one.
  induction turns with
  -- Nothing on either side.
  | done => rfl
  -- The same callback is added to both sides of the count.
  | asyncNext _ ih => simp [List.count_cons, ih]
  -- The same, from the other queue.
  | syncNext _ ih => simp [List.count_cons, ih]; omega

-- Taking turns keeps both queues in order: each one can be read off `out` from
-- left to right, with the other's callbacks in between.
theorem Interleaving.keeps_order {l r out : List Nat} (turns : Interleaving l r out) :
    l.Sublist out ∧ r.Sublist out := by
  -- Follow the turns one by one.
  induction turns with
  -- Empty lists are in order in an empty list.
  | done => exact ⟨.slnil, .slnil⟩
  -- The new front belongs to the async list; the sync one steps over it.
  | asyncNext _ ih => exact ⟨ih.1.cons₂ _, ih.2.cons _⟩
  -- The other way round.
  | syncNext _ ih => exact ⟨ih.1.cons _, ih.2.cons₂ _⟩

-- If the first `n` async callbacks ran alone and the rest then took turns with
-- the sync ones, the whole is still a taking of turns between the full queues.
theorem Interleaving.after_ahead (l : List Nat) (n : Nat) (r rest : List Nat)
    (turns : Interleaving (l.drop n) r rest) :
    Interleaving l r (l.take n ++ rest) := by
  -- Walk down the async queue, counting `n` down beside it.
  induction l generalizing n with
  -- No async callback: nothing was taken and nothing dropped.
  | nil => simpa using turns
  -- A first callback `x` and the others.
  | cons x l ih =>
    cases n with
    -- Cut before the first one: the turns are the whole run.
    | zero => simpa using turns
    -- `x` ran before the cut: one async turn, then the same again.
    | succ n => exact .asyncNext (ih n (by simpa using turns))

-- Promise 1: a run that is not cut runs every async callback before any sync
-- one, each kind in registration order.
theorem full_run_is_async_then_sync (a : Aborted) :
    runAll a = a.asynchronous ++ a.sync := rfl

-- Promise 2: wherever a run is cut, and however the task and the spot runner
-- then take turns, every callback runs as often as it was registered.
theorem cut_run_runs_all (a : Aborted) (n : Nat) (rest : List Nat)
    (turns : Interleaving (leftAfter a n).asynchronous (leftAfter a n).sync rest)
    (c : Nat) :
    (ranBefore a n ++ rest).count c = (runAll a).count c :=
  -- What ran before the cut and after it is one taking of turns; count it.
  (Interleaving.after_ahead a.asynchronous n a.sync rest turns).count_eq c

-- Promise 3: and neither kind is reordered: the async callbacks still run in
-- registration order among themselves, and so do the sync ones.
theorem cut_run_keeps_each_kind_order (a : Aborted) (n : Nat) (rest : List Nat)
    (turns : Interleaving (leftAfter a n).asynchronous (leftAfter a n).sync rest) :
    a.asynchronous.Sublist (ranBefore a n ++ rest)
      ∧ a.sync.Sublist (ranBefore a n ++ rest) :=
  -- The same taking of turns keeps each queue in order.
  (Interleaving.after_ahead a.asynchronous n a.sync rest turns).keeps_order

-- Promise 4: after a commit there is nothing to run.
theorem forget_runs_nothing (a : Aborted) : runAll (forget a) = [] := by
  -- Two empty queues glued together are empty.
  simp [runAll, forget]

-- Promise 5: passed to another transaction, a run of its that is not cut still
-- runs async before sync, and behind what it already held of each kind.
theorem hand_to_keeps_the_order (a txn : Aborted) :
    runAll (handTo a txn)
      = txn.asynchronous ++ a.asynchronous ++ (txn.sync ++ a.sync) := by
  -- This is what the two definitions say, written out.
  simp [runAll, handTo]

end TxnAbortCallbacks
