/-!
# ChunkEmbedPace: how many texts the model is asked for, and chunks written, at once

The story, in plain words. A node asks an embedding model for the vectors of
many chunks, some texts at once. Texts can come back without vectors. Either
the model is down, or it can't answer that many in time: the page stops, the
next page asks for half as many, and starts behind the ones that failed. Or the
model refuses one of the texts: the request is cut in two halves and each is
asked for, down to the one text that is refused. When all are answered the node
asks for twice as many again, up to 1024 texts. The vectors are written in one
transaction. Each time an edit makes it lose, the next run writes half as many
chunks.

What must never happen:
* a request asks for no text, or for more than 1024 (`answered_bounds`,
  `failed_bounds`), since an empty one would ask forever and a huge one would
  make one page, and its transaction, too large;
* a refused text is never found, or a text is lost on the way there: the two
  halves are the request, and each is shorter than it (`halves_append`,
  `halves_shorter`), so after ten of them a request holds one text
  (`ten_failures`);
* a text the model can't answer in time holds up the chunks behind it: the next
  pass starts past it, still asks for every chunk, and asks for the failed one
  last (`order_perm`, `failed_is_last`);
* a transaction loses to edits forever: after ten lost runs it writes one chunk
  (`ten_failures` again, as a lost run halves like a failed request).

Rust anchors: `Pace::answered`, `Pace::refused`, `Pace::down`, `Pace::order`,
`Pace::lost` and `Pace::committed` in `crates/database/db/src/chunk/embed/pace.rs`, and `halves` in
`crates/database/db/src/chunk/embed/ask.rs`.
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

-- The two parts a refused request is asked for again in.
def halves (texts : List Nat) : List Nat × List Nat :=
  -- The first half of it, and the rest.
  (texts.take (texts.length / 2), texts.drop (texts.length / 2))

-- Promise: the two halves are the request, with no text lost or asked twice.
theorem halves_append (texts : List Nat) :
    -- One behind the other they are what they were cut from.
    (halves texts).1 ++ (halves texts).2 = texts :=
  -- Taking some and dropping as many splits a list.
  List.take_append_drop _ _

-- Promise: each half of a request of several texts has a text, and fewer.
theorem halves_shorter (texts : List Nat)
    -- Given a request of at least two texts,
    (h : 2 ≤ texts.length) :
    -- the first half is not empty and shorter than the request,
    (1 ≤ (halves texts).1.length ∧ (halves texts).1.length < texts.length) ∧
    -- and so is the second.
    (1 ≤ (halves texts).2.length ∧ (halves texts).2.length < texts.length) := by
  -- Their lengths are a half and what is left of it.
  simp only [halves, List.length_take, List.length_drop]
  -- The rest is about plain numbers.
  omega

-- The order a page asks in: the chunks past the last failed one, then those
-- before it, then the failed one itself. A page without it asks from its head.
def order (after : Nat) (items : List Nat) : List Nat :=
  -- What the page holds from the failed chunk on.
  match items.dropWhile (fun item => item ≠ after) with
  -- It does not hold it: from the head.
  | [] => items
  -- It does: past it, and round.
  | failed :: past => past ++ (items.takeWhile (fun item => item ≠ after) ++ [failed])

-- Promise: the order leaves no chunk out and asks for none twice.
theorem order_perm (after : Nat) (items : List Nat) :
    -- It is a rearrangement of the same chunks.
    (order after items).Perm items := by
  -- A page is what comes before the failed chunk, and the rest.
  have cut := List.takeWhile_append_dropWhile (p := fun item => item ≠ after) (l := items)
  -- Look at whether the page holds the failed chunk.
  unfold order
  split
  -- It does not: the page as it is.
  · exact List.Perm.refl _
  -- It does: the two parts changed places,
  · rename_i failed past found
    -- put back together as the page,
    rw [found] at cut
    -- with the failed chunk moved from the front of one part to the end of the other.
    calc past ++ (items.takeWhile (fun item => item ≠ after) ++ [failed])
        = (past ++ items.takeWhile (fun item => item ≠ after)) ++ [failed] := by
          rw [List.append_assoc]
      _ |>.Perm ([failed] ++ (past ++ items.takeWhile (fun item => item ≠ after))) :=
          List.perm_append_comm
      _ = (failed :: past) ++ items.takeWhile (fun item => item ≠ after) := by simp
      _ |>.Perm (items.takeWhile (fun item => item ≠ after) ++ (failed :: past)) :=
          List.perm_append_comm
      _ = items := cut

-- Promise: what a page holds from the failed chunk on starts with that chunk.
theorem from_failed (after : Nat) (items : List Nat)
    -- Given a page that holds it,
    (h : after ∈ items) :
    -- the rest of the page starts with it.
    ∃ past, items.dropWhile (fun item => item ≠ after) = after :: past := by
  -- Walk the page from its head.
  induction items with
  -- An empty page holds nothing.
  | nil => cases h
  -- Otherwise look at its first chunk.
  | cons first rest walk =>
    by_cases same : first = after
    -- It is the failed one: the rest of the page is the past.
    · exact ⟨rest, by simp [same]⟩
    -- It is another one: the failed one is further on.
    · have further : after ∈ rest := by
        cases h with
        | head => exact absurd rfl same
        | tail _ found => exact found
      obtain ⟨past, found⟩ := walk further
      exact ⟨past, by rw [List.dropWhile_cons_of_pos (by simpa using same), found]⟩

-- Promise: the chunk that failed is asked for last.
theorem failed_is_last (after : Nat) (items : List Nat)
    -- Given a page that holds it,
    (h : after ∈ items) :
    -- it is at the end of the order.
    (order after items).getLast? = some after := by
  -- What the page holds from the failed chunk on starts with that chunk,
  obtain ⟨past, found⟩ := from_failed after items h
  -- so the order ends with it.
  unfold order
  rw [found]
  simp

end ChunkEmbedPace
