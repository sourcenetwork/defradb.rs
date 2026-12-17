import Std

/-!
Two peers merge the same Text field edits in opposite orders. They cut the same
text. The source must also agree because it is part of each chunk's identity.

The Rust code this proof models
* `crates/database/db/src/chunk/source.rs`, `winning_commit` orders Text heads
  by priority and then by CID string. Text block data is a `TextEdits` map, so
  no head decodes to the merged string and the largest CID is the tie-break.
* `crates/database/db/src/chunk/rebuild.rs`, `Edits::document` records that
  source before computing the chunk's ID.

The proof models the total order on (priority, CID string) as natural ranks.
It assumes the same merged text and splitter on both peers and models the
bytes that determine an unsigned chunk ID as their decoded fields.
-/

namespace ChunkSplit.TextSource

-- Pick the largest head rank. An empty list has no source.
def source (heads : List Nat) : Option Nat :=
  -- Each head raises the source only if it is larger.
  heads.foldl (fun best head => some (max (best.getD 0) head)) none

-- The fields that identify a chunk, with collection and parent fixed.
def chunkIdentity (heads : List Nat) (hash : Nat) : Nat × Option Nat :=
  -- Both the chunk's hash and the source reach its identity.
  (hash, source heads)

/-- The same heads in any order give the same source. -/
theorem source_perm {a b : List Nat} (h : a.Perm b) : source a = source b := by
  -- Show the fold agrees starting from any best head seen so far.
  unfold source
  generalize none = best
  induction h generalizing best with
  | nil => rfl
  | cons head _ ih =>
    -- Both lists start with the same head, so their next best rank agrees.
    exact ih _
  | swap x y tail =>
    -- Taking a maximum twice commutes, so the common tail starts equally.
    simp only [List.foldl_cons, Option.getD_some]
    rw [Nat.max_assoc, Nat.max_comm y x, ← Nat.max_assoc]
  | trans _ _ left right =>
    -- Agreement through a third order gives agreement between the two ends.
    exact (left _).trans (right _)

/-- Peers cutting the same text after merging the same heads make the same chunk identity. -/
theorem chunk_identity_perm {a b : List Nat} (h : a.Perm b) (hash : Nat) :
    chunkIdentity a hash = chunkIdentity b hash := by
  -- The hash already agrees. Replace the source using the first theorem.
  simp only [chunkIdentity, source_perm h]

end ChunkSplit.TextSource
