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
3. What a peer sends and the node refuses is counted, and the pull ends once the
   count reaches a limit. It is the same rule as a batch, with the refusals of
   one batch of blocks in place of a reply's bytes.
4. An item names its version's header, and waits for it. The header is asked for
   right after the batch that first names it. If the peer does not send it, the
   version is refused and what waits for it is dropped, so nothing ever waits
   longer than that one batch.

The answering node is asked for blocks by whoever connects, so it has the same
worry. It counts the bytes of every block it reads for a request, the ones it
will not send included, and stops at the limit.

Rust anchors:
  `keep`    crates/database/views/src/sync/received.rs Assembly::pass
  `batch`   crates/database/pinc/src/prolly_pull/pull.rs Pull::fetch_within
            crates/database/views/src/sync/answer.rs served_blocks
            crates/database/db/src/view/pull.rs DB::view_pull_page (tree nodes)
            crates/surfaces/p2p-adapter/src/view_pull/puller.rs Run::walk, with
            crates/database/views/src/sync/received.rs Assembly::refused_too_much
  `waits`   crates/surfaces/p2p-adapter/src/view_pull/puller.rs Run::walk, with
            crates/database/views/src/sync/received.rs Assembly::not_sent
  `readOwn` the answering node's loop before it counted every block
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

/-! ## Rule 3: what is refused, and what a request costs -/

/-- A pull holds at most the limit and one batch's worth of refusals, whatever
the peer goes on sending. -/
theorem refusals_are_bounded (limit most : Nat) (refused : List Nat)
    -- `refused` is how many blocks of each batch were refused, `most` the most
    -- blocks one batch brings.
    (small : ∀ n ∈ refused, n ≤ most) :
    (batch limit refused).1.sum ≤ limit + most :=
  -- A pull that ends at the limit is a batch that ends at the limit.
  batch_is_bounded limit most refused small

/-- Answering one request reads at most the limit and one block, whatever the
request names: every block read counts, sent or not. -/
theorem request_reads_are_bounded (limit most : Nat) (named : List (Bool × Nat))
    -- Each block the request names: whether it is the view's, and its size.
    (small : ∀ b ∈ named, b.2 ≤ most) :
    (batch limit (named.map Prod.snd)).1.sum ≤ limit + most := by
  -- The loop sees sizes only.
  apply batch_is_bounded
  -- Take one of the sizes.
  intro size mem
  -- It is the size of a block the request names.
  obtain ⟨b, hb, rfl⟩ := List.mem_map.mp mem
  -- Which is small.
  exact small b hb

-- RED: the bytes read when only the view's own blocks count towards the limit.
def readOwn (limit : Nat) : List (Bool × Nat) → Nat
  -- Nothing named, nothing read.
  | [] => 0
  | (own, size) :: rest =>
    -- The limit is used up: stop.
    if limit = 0 then 0
    -- Read the block, and take it off the limit only when it is the view's.
    else size + readOwn (if own then limit - size else limit) rest

/-- RED: that loop reads a block that is not the view's as often as a request
names it: twenty reads of 5 with a limit of 1, where the real one reads one. -/
theorem red_uncounted_reads_grow :
    readOwn 1 (List.replicate 20 (false, 5)) = 100 ∧
      (batch 1 ((List.replicate 20 (false, 5)).map Prod.snd)).1.sum = 5 := by
  -- Compute both.
  decide

/-! ## Rule 4: waiting for a header -/

-- The bytes waiting for a header the peer never sends, after the batches whose
-- sizes are given. `refused` says whether the version was refused already.
def waits : Bool → List Nat → Nat
  -- No batch, nothing waits.
  | _, [] => 0
  -- The version was refused: its later items are dropped as they come.
  | true, _ :: rest => waits true rest
  -- The first batch that names the header waits, until the header is asked for
  -- and does not come: from then on the version is refused.
  | false, size :: rest => size + waits true rest

/-- Nothing waits for a version that was refused. -/
theorem nothing_waits_once_refused (sizes : List Nat) : waits true sizes = 0 := by
  -- Every batch is dropped.
  induction sizes with
  | nil => rfl
  | cons size rest ih => simpa [waits] using ih

/-- However many items a peer sends of a version whose header it withholds, no
more than one batch of them ever waits. -/
theorem waiting_is_bounded (most : Nat) (sizes : List Nat)
    -- No batch is larger than `most`.
    (small : ∀ size ∈ sizes, size ≤ most) :
    waits false sizes ≤ most := by
  cases sizes with
  -- No batch.
  | nil => simp [waits]
  -- The first batch, and nothing after it.
  | cons size rest =>
    have first := small size (List.mem_cons_self ..)
    simpa [waits, nothing_waits_once_refused] using first

-- RED: what waits when a header that did not come is never given up on.
def waitsForever (sizes : List Nat) : Nat := sizes.sum

/-- RED: then twenty batches of 64 all wait, where the real rule keeps one. -/
theorem red_waiting_grows :
    waitsForever (List.replicate 20 64) = 1280 ∧ waits false (List.replicate 20 64) = 64 := by
  -- Compute both.
  decide

end ViewPullWindow
