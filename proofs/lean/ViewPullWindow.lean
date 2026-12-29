/-
# What a view pull holds in memory

A node pulls a view from a peer. It walks the peer's tree of the view's output
in key order: all of one group's entries come together, then all of the next
group's. For each entry it fetches a block, up to 16 MiB each, and puts the
blocks of one version of a group together until the version is whole and can be
stored.

What must never happen: the node holds everything a peer cares to send. Two
rules keep that small, and this file proves both are safe.

1. Once the walk has reached a later group, whatever is still incomplete of an
   earlier one is dropped. That loses nothing: the walk will never name another
   entry of that group, so the version could never have become whole.
2. Blocks are taken in batches: replies are read until the batch reaches a
   limit, and what arrived is put together and stored before the next batch.
   No block is skipped or taken twice, every batch makes progress, and a batch
   never exceeds the limit by more than one reply.

Rust anchors:
  `keep`    crates/database/views/src/sync/received.rs Assembly::pass
  `batch`   crates/database/pinc/src/prolly_pull/pull.rs Pull::fetch_within
            crates/database/views/src/sync/answer.rs served_blocks
-/

namespace ViewPullWindow

/-! ## Rule 1: an earlier group is over -/

-- An entry of the walk, seen only as the number of its group: a group that
-- comes later in key order has a greater number.
abbrev Entry := Nat

-- What is kept of the entries `held` once the walk has reached group `at`:
-- those of that group or a later one.
def keep («at» : Nat) (held : List Entry) : List Entry :=
  -- An entry stays when its group is not behind the walk.
  held.filter (fun e => decide («at» ≤ e))

/-- The walk names entries in order, so after group `at` it never names an
entry of an earlier group. -/
theorem no_entry_of_a_passed_group
    -- `before` is what the walk named so far, ending with an entry of `at`;
    -- `after` is all it will still name.
    (before after : List Entry) («at» : Nat)
    -- The walk is in key order.
    (sorted : (before ++ «at» :: after).Pairwise (· ≤ ·)) :
    -- Nothing still to come belongs to a group before `at`.
    ∀ e ∈ after, «at» ≤ e := by
  -- The part of the walk from `at` on is in order too.
  have tail := (List.pairwise_append.mp sorted).2.1
  -- In it, `at` comes before everything in `after`.
  exact (List.pairwise_cons.mp tail).1

/-- Dropping what is behind the walk loses no entry of a group the walk can
still name: a group kept has every entry of it that was held. -/
theorem keep_loses_nothing_of_a_live_group
    («at» group : Nat) (held : List Entry) (live : «at» ≤ group) :
    -- As many entries of the group are kept as were held.
    (keep «at» held).count group = held.count group := by
  -- The filter keeps every entry equal to `group`.
  unfold keep
  exact List.count_filter (by simpa using live)

/-- After the drop, only the group the walk is in is held: all that is held
was named so far, so it is of that group or an earlier one. -/
theorem only_the_walks_group_is_held
    («at» : Nat) (held : List Entry)
    -- All that is held was named by the walk, which has reached `at`.
    (named : ∀ e ∈ held, e ≤ «at») :
    -- What is kept is of the group `at`.
    ∀ e ∈ keep «at» held, e = «at» := by
  -- Take a kept entry.
  intro e kept
  -- It was held, and its group is not behind the walk.
  have both := List.mem_filter.mp kept
  -- So its group is neither before nor after `at`.
  exact Nat.le_antisymm (named e both.1) (by simpa using both.2)

/-! ## Rule 2: batches of blocks -/

-- One batch: the sizes of the replies still to come go in; the batch taken and
-- what is left for the next one come out.
def batch (limit : Nat) : List Nat → List Nat × List Nat
  -- Nothing left to take.
  | [] => ([], [])
  | size :: rest =>
    -- The reply that reaches the limit ends the batch, and belongs to it.
    if limit ≤ size then ([size], rest)
    -- Otherwise go on with what is left of the limit.
    else
      let more := batch (limit - size) rest
      (size :: more.1, more.2)

/-- A batch and what it leaves are together exactly what there was, in order:
nothing is skipped, repeated or reordered. -/
theorem batch_splits (limit : Nat) (sizes : List Nat) :
    (batch limit sizes).1 ++ (batch limit sizes).2 = sizes := by
  -- Reply by reply, whatever is left of the limit.
  induction sizes generalizing limit with
  -- Nothing splits into nothing.
  | nil => rfl
  | cons size rest ih =>
    unfold batch
    -- Either this reply ends the batch, or the rest splits by the same rule.
    split
    · rfl
    · simp [ih]

/-- Every batch takes something while there is something, so a pull always
comes to its end. -/
theorem batch_makes_progress (limit size : Nat) (rest : List Nat) :
    (batch limit (size :: rest)).2.length < (size :: rest).length := by
  -- A batch and its remainder add up to the whole.
  have whole := congrArg List.length (batch_splits limit (size :: rest))
  -- And the batch holds at least the first reply.
  have taken : 0 < (batch limit (size :: rest)).1.length := by
    unfold batch
    split <;> simp
  -- So the remainder is shorter.
  simp only [List.length_append] at whole
  omega

/-- A batch never holds more than the limit and one reply. -/
theorem batch_is_bounded (limit most : Nat) (sizes : List Nat)
    -- No reply is larger than `most`.
    (small : ∀ size ∈ sizes, size ≤ most) :
    (batch limit sizes).1.sum ≤ limit + most := by
  -- Reply by reply, whatever is left of the limit.
  induction sizes generalizing limit with
  -- An empty batch holds nothing.
  | nil => simp [batch]
  | cons size rest ih =>
    -- The first reply is within bounds, and so are the others.
    have first := small size (List.mem_cons_self ..)
    have others : ∀ s ∈ rest, s ≤ most := fun s h => small s (List.mem_cons_of_mem _ h)
    unfold batch
    split
    -- The batch is this one reply.
    · simp only [List.sum_cons, List.sum_nil]
      omega
    -- The rest of the batch fits what is left of the limit and one reply.
    · have more := ih (limit - size) others
      simp only [List.sum_cons]
      omega

end ViewPullWindow
