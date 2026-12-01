/-!
# ChunkEmbedPace: how many texts the model is asked for at once

The story, in plain words. A node asks an embedding model for the vectors of
many chunks, some texts at once. Texts can come back without vectors: the model
is down, it refuses one of them, or it can't answer that many in time. The
node can't tell which, so it asks for half as many next, and the pass after it
starts with the chunks past the ones that failed. When all are answered it
asks for twice as many again, up to 1024 texts.

What must never happen:
* a request asks for no text, or for more than 1024 (`answered_bounds`,
  `failed_bounds`), since an empty one would ask forever and a huge one would
  make one page, and its transaction, too large;
* a text the model always refuses keeps its neighbours in the same failing
  request forever: after ten failures in a row a request holds one text
  (`ten_failures`);
* that text then holds up the chunks behind it: the next pass starts past it,
  still asks for every chunk, and asks for the failed one last
  (`order_perm`, `failed_is_last`).

Rust anchors: `Pace::answered`, `Pace::failed` and `Pace::order` in
`crates/database/db/src/chunk/embed/pace.rs`.
-/

namespace ChunkEmbedPace

-- The most texts asked for at once.
def largest : Nat := 1024

-- The next request's size after an answered one: doubled, up to the most.
def answered (texts : Nat) : Nat := min (texts * 2) largest

-- The next request's size after one that asked for `texts` texts failed:
-- half of them, but at least one. The last request of a page may have asked
-- for fewer texts than its size allowed, and that is the number halved.
def failed (texts : Nat) : Nat := max (texts / 2) 1

-- Promise: after an answer a request still asks for one to 1024 texts.
theorem answered_bounds (texts : Nat)
    -- Given a request that asks for at least one,
    (h : 1 ≤ texts) :
    -- the next one does too, and never for more than the most.
    1 ≤ answered texts ∧ answered texts ≤ largest := by
  -- Both are about a minimum of two plain numbers.
  unfold answered largest
  omega

-- Promise: after a failure a request still asks for one to 1024 texts.
theorem failed_bounds (texts : Nat)
    -- Given a request within the most,
    (h : texts ≤ largest) :
    -- the next one asks for at least one and stays within it.
    1 ≤ failed texts ∧ failed texts ≤ largest := by
  -- Both are about a maximum of two plain numbers.
  unfold failed
  unfold largest at *
  omega

-- `n` failures in a row.
def failures : Nat → Nat → Nat
  -- None leaves the size alone.
  | 0, texts => texts
  -- One more fails what the earlier ones left.
  | n + 1, texts => failed (failures n texts)

-- Promise: after ten failures in a row a request asks for a single text.
theorem ten_failures (texts : Nat)
    -- Whatever size it started with,
    (h : texts ≤ largest) :
    -- ten halvings leave one.
    failures 10 texts = 1 := by
  -- 1024 halved ten times is one, and anything smaller gets there too.
  unfold largest at h
  simp only [failures, failed]
  omega

-- The order a pass asks in: the chunks past the failed one, then the rest.
def order (after : Nat) (items : List Nat) : List Nat :=
  -- Chunks with a larger number first, the others behind them.
  items.filter (fun item => after < item) ++ items.filter (fun item => !(after < item))

-- Promise: the order leaves no chunk out and asks for none twice.
theorem order_perm (after : Nat) (items : List Nat) :
    -- It is a rearrangement of the same chunks.
    (order after items).Perm items :=
  -- Splitting a list by a question and joining the halves only moves things.
  List.filter_append_perm _ _

-- Promise: a chunk that failed is asked for after every chunk behind it.
theorem failed_is_last (after item : Nat) (items : List Nat)
    -- Given a chunk past the one that failed,
    (h : item ∈ items) (past : after < item) :
    -- it is in the first half, while the failed one never is.
    item ∈ items.filter (fun x => after < x) ∧ after ∉ items.filter (fun x => after < x) := by
  -- Membership in a filter is membership plus the question's answer.
  constructor
  -- The later chunk answers yes.
  · simp [List.mem_filter, h, past]
  -- The failed chunk is not past itself.
  · simp [List.mem_filter]

end ChunkEmbedPace
