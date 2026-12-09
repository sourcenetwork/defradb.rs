/-!
# ChunkPage — paging a chunked text, and the token that continues it

The story. A chunk stores no position: a reader that reads a text a page at a
time has its page's place found by cutting the parent's current text with the
field's settings, and the page hands back a token that says where to read on
from.

Who acts: the reader, which holds a page token and hands it back; the node,
which cuts the text and answers a page.

What must never happen:
* a page holds a place the text does not have, reading past its end
  (`INV_ReadStopsAtEnd`);
* the page after a token is read from a text the token was not made from, or
  from another parent or field, instead of being refused by name
  (`INV_NoPageFromStaleToken`, `INV_ReadOnlyNamedParent`);
* a page is not the text in order, as `defra.chunk.order` reads it
  (`INV_ReadIsTheTextInOrder`).

Rust anchors: `crates/engine/query/src/plan/chunk_order/mod.rs`
`ChunkOrderNode::page_value`, `ChunkOrderNode::page_start`, `single_source`;
`crates/engine/query/src/plan/chunk_order/token.rs` `PageToken::new`,
`PageToken::encode`, `PageToken::decode`.
-/

namespace ChunkPage

/-! ## 1. The places a page reads -/

/-- The way a page reads. `forward` starts with the place it is given and reads
on; `backward` starts with the place before it and reads back. -/
inductive Direction where
  /-- read on from the place it is given -/
  | forward
  /-- read back from the place before the one it is given -/
  | backward
  deriving DecidableEq, Repr

/-- The first `limit` places of `places`: what a page reads, and what keeps it
inside the text. -/
def clip (limit : Nat) (places : List Nat) : List Nat := places.take limit

/-- The places a page of at most `limit` places reads, reading `direction` over
a text of `len` places, when its page starts at `start`.

A forward page reads `start`, `start + 1`, … and a backward page reads
`start`, `start - 1`, …; each stops at `len` places, so a page never reads a
place the text does not have (`INV_ReadStopsAtEnd`). -/
def page (len start limit : Nat) : Direction → List Nat
  | .forward => clip limit ((List.range len).drop start)
  | .backward => clip limit (((List.range len).take (start + 1)).reverse)

/-- What a forward page reads. -/
theorem page_forward (len start limit : Nat) :
    page len start limit .forward = clip limit ((List.range len).drop start) := rfl

/-- What a backward page reads. -/
theorem page_backward (len start limit : Nat) :
    page len start limit .backward = clip limit (((List.range len).take (start + 1)).reverse) :=
  rfl

/-- The first place a page reads, when the chunk `place` names it: a forward
page starts with it, a backward page with the place before it. -/
def startOfPlace (place : Nat) : Direction → Nat
  | .forward => place
  | .backward => place - 1

/-- The first place a page reads, when neither a chunk nor a token names it: a
forward page starts at the text's first place, a backward page at its last. -/
def startOfText (len : Nat) : Direction → Nat
  | .forward => 0
  | .backward => len - 1

/-- The place the page after a page starts at: a forward page carries on from
where its own places end, a backward page from where they begin. -/
def nextOf (start limit : Nat) : Direction → Nat
  | .forward => start + limit
  | .backward => start - limit

/-- Where the page after a forward page starts. -/
theorem next_forward (start limit : Nat) : nextOf start limit .forward = start + limit := rfl

/-- A page of the text, sorted the way it reads: ascending forward, descending
backward. -/
def inOrder (l : List Nat) : Direction → Prop
  | .forward => l.Pairwise (· < ·)
  | .backward => l.Pairwise (· > ·)

/-! ## 2. A page is bounded by the text and is the text in order -/

/-- A page reads no place past the end of the text (`INV_ReadStopsAtEnd`). -/
theorem page_stops_at_end (len start limit : Nat) (direction : Direction) :
    ∀ place ∈ page len start limit direction, place < len := by
  intro place h
  cases direction with
  | forward =>
    -- a forward page is a suffix of the text's places, then a prefix of it
    rw [page_forward] at h
    unfold clip at h
    exact List.mem_range.mp (List.mem_of_mem_drop (List.mem_of_mem_take h))
  | backward =>
    -- a backward page is a prefix of the text's places, reversed
    rw [page_backward] at h
    unfold clip at h
    -- undoing the reverse and the prefix leaves a place of the text
    have hprefix : place ∈ (List.range len).take (start + 1) := List.mem_reverse.mp
      (List.mem_of_mem_take (l := ((List.range len).take (start + 1)).reverse) h)
    exact List.mem_range.mp (List.mem_of_mem_take hprefix)

/-- A page reads `limit` places or as many as the text has left, whichever is
fewer: it never invents a place to fill the page. -/
theorem page_has_at_most_limit (len start limit : Nat) (direction : Direction) :
    (page len start limit direction).length ≤ limit := by
  cases direction with
  | forward =>
    rw [page_forward]
    unfold clip
    rw [List.length_take]
    exact Nat.min_le_left ..
  | backward =>
    rw [page_backward]
    unfold clip
    rw [List.length_take]
    exact Nat.min_le_left ..

/-- A page is the text in order, read the way it reads
(`INV_ReadIsTheTextInOrder`). Forward is ascending and backward is descending,
and both stop at the same place the text does. -/
theorem page_is_in_order (len start limit : Nat) (direction : Direction) :
    inOrder (page len start limit direction) direction := by
  cases direction with
  | forward =>
    -- the text's places ascend, and a suffix then a prefix of them still ascends
    unfold inOrder
    rw [page_forward]
    unfold clip
    exact List.Pairwise.take (i := limit)
      (List.Pairwise.drop (R := (· < ·)) (i := start) (List.pairwise_lt_range len))
  | backward =>
    -- the text's places reversed descend, and a prefix of them still descends
    unfold inOrder
    rw [page_backward]
    unfold clip
    exact List.Pairwise.take (i := limit) (List.pairwise_reverse.mpr
      (List.Pairwise.take (R := (· < ·)) (i := start + 1) (List.pairwise_lt_range len)))

/-- Two forward pages taken one after the other tile the text: the second starts
where the first ended, so the text between them is read with no gap and no
place read twice (`defra.chunk.order.page`). -/
theorem forward_pages_tile (len start limit : Nat) :
    page len start limit .forward ++ page len (nextOf start limit .forward) limit .forward =
      page len start (2 * limit) .forward := by
  -- the second page starts `limit` places into the first page's suffix
  rw [next_forward, page_forward, page_forward, page_forward]
  unfold clip
  have hdrop : List.drop (start + limit) (List.range len) =
      List.drop limit (List.drop start (List.range len)) := by
    rw [List.drop_drop]
  rw [hdrop, ← List.take_add]
  congr 1
  omega

/-! ## 3. A token continues the page it came from -/

/-- What a token says: the parent document and field its text was cut from, the
digest of that text, the way its page read, and the place its next page starts
at. -/
structure Token where
  /-- the parent document the page read -/
  parent : String
  /-- the parent field its text was cut from -/
  field : String
  /-- the digest of the parent text the token was made from -/
  digest : String
  /-- the way its page read, which the page after it reads too -/
  direction : Direction
  /-- the place the page after this token starts at -/
  next : Nat
  deriving DecidableEq, Repr

/-- The token the page that started at `start` and read `direction` returns. -/
def tokenOf (parent field digest : String) (start limit : Nat) (direction : Direction) :
    Token :=
  ⟨parent, field, digest, direction, nextOf start limit direction⟩

/-- Whether the page after a token may be read: the token names the parent, the
field and the text the parent has now. -/
def accepts (named : Token) (parentNow fieldNow digestNow : String) : Bool :=
  named.parent == parentNow && named.field == fieldNow && named.digest == digestNow

/-- A token made from the text the parent has now is read on
(`INV_NoPageFromStaleToken`, the fresh half). -/
theorem accepts_fresh (parent field digest : String) (direction : Direction) (next : Nat) :
    accepts ⟨parent, field, digest, direction, next⟩ parent field digest = true := by
  -- all three members agree with the parent
  simp [accepts]

/-- A token made from a text the parent no longer has is refused
(`INV_NoPageFromStaleToken`): the reader is never answered with the wrong page
from a text that has changed. -/
theorem refuses_stale (parent field old now : String) (direction : Direction) (next : Nat)
    (h : old ≠ now) :
    accepts ⟨parent, field, old, direction, next⟩ parent field now = false := by
  -- the digest member is the one that disagrees
  simp [accepts, h]

/-- A token made for one parent's text is not read on another parent's
(`INV_ReadOnlyNamedParent`, the parent half). -/
theorem refuses_other_parent (parent field other digest : String) (direction : Direction)
    (next : Nat) (h : parent ≠ other) :
    accepts ⟨parent, field, digest, direction, next⟩ other field digest = false := by
  -- the parent member is the one that disagrees
  simp [accepts, h]

/-- A token made for one field of a parent is not read on another field of it
(`INV_ReadOnlyNamedParent`, the field half). -/
theorem refuses_other_field (parent field other digest : String) (direction : Direction)
    (next : Nat) (h : field ≠ other) :
    accepts ⟨parent, field, digest, direction, next⟩ parent other digest = false := by
  -- the field member is the one that disagrees
  simp [accepts, h]

/-- The page after a token reads the way the token's own page read
(`defra.chunk.order.token`): a token made by a backward page reads the page
after it backward, whatever `direction` the query repeats. -/
theorem token_keeps_its_direction (parent field digest : String) (direction : Direction)
    (next : Nat) :
    (tokenOf parent field digest next 1 direction).direction = direction := by
  -- the token carries the way its own page read
  rfl

/-- The place a token names is where its page's next page starts, so reading on
from a token continues the text the token was made for
(`defra.chunk.order.token`). -/
theorem token_names_next (parent field digest : String) (start limit : Nat)
    (direction : Direction) :
    (tokenOf parent field digest start limit direction).next = nextOf start limit direction := by
  -- the token is made from the page it ends
  rfl

/-! ## 4. RED: what a page must not do -/

/-- RED: a page that skips every other place of the text. -/
def pageSkipping (len start limit : Nat) : List Nat :=
  (((List.range len).drop start).take (limit * 2)).filter
    (fun place => (place - start) % 2 == 0)

/-- RED: a skipping page is not the text in order — the page that reads the text
shows a place the skipping page leaves out (`INV_ReadIsTheTextInOrder`). -/
theorem neg_skipping_leaves_places_out :
    pageSkipping 4 0 2 ≠ page 4 0 2 .forward := by
  -- the text's page reads places 0 and 1; the skipping one reads 0 and 2
  decide

/-- RED: a page built from a token without checking the text it was made from. -/
def pageTrustingStale (named : Token) (len : Nat) : List Nat :=
  page len named.next 2 named.direction

/-- RED: the page that trusts a stale token answers while the checked page is
refused, so a stale token would return the wrong page rather than fail by name
(`INV_NoPageFromStaleToken`). -/
theorem neg_trusting_stale_answers :
    accepts ⟨"p", "f", "old", .forward, 0⟩ "p" "f" "new" = false ∧
      pageTrustingStale ⟨"p", "f", "old", .forward, 0⟩ 4 ≠ [] := by
  refine ⟨?_, ?_⟩
  -- the token's text is not the text the parent has now, so the checked page refuses it
  · simp [accepts]
  -- the trusting page reads the text's places regardless of the token's text
  · decide

/-- RED: a scan not held to the one parent the reader named. -/
def pageUnscoped (foreign named : List Nat) : List Nat :=
  foreign ++ named

/-- RED: an unscoped page hands the reader a place it did not ask for: a place
of the other parent is in the page and not in the parent the reader named
(`INV_ReadOnlyNamedParent`). -/
theorem neg_unscoped_shows_foreign (foreign named : List Nat) (h : foreign ≠ [])
    (hdisjoint : ∀ place ∈ named, place ∉ foreign) :
    ∃ place, place ∈ pageUnscoped foreign named ∧ place ∉ named := by
  -- the other parent's first place is read, and it is not the named parent's
  obtain ⟨first, hfirst⟩ : ∃ place, place ∈ foreign := by
    cases foreign with
    | nil => exact absurd rfl h
    | cons place rest => exact ⟨place, List.mem_cons_self place rest⟩
  exact ⟨first, List.mem_append_left named hfirst, fun hnamed => hdisjoint first hnamed hfirst⟩

end ChunkPage

#print axioms ChunkPage.page_stops_at_end
#print axioms ChunkPage.page_has_at_most_limit
#print axioms ChunkPage.page_is_in_order
#print axioms ChunkPage.forward_pages_tile
#print axioms ChunkPage.accepts_fresh
#print axioms ChunkPage.refuses_stale
#print axioms ChunkPage.refuses_other_parent
#print axioms ChunkPage.refuses_other_field
#print axioms ChunkPage.token_keeps_its_direction
#print axioms ChunkPage.token_names_next
#print axioms ChunkPage.neg_skipping_leaves_places_out
#print axioms ChunkPage.neg_trusting_stale_answers
#print axioms ChunkPage.neg_unscoped_shows_foreign
