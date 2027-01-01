/-!
# ViewDaglessSource: a refresh of a view over a `@dagless` collection shows every update

The story, in plain words. A refresh of a stored view runs the view over every document again.
Over a normal collection it saves work: each document's commit heads are compared with the
heads the stored output was made from, and if they are the same, the stored output stays. That
is safe because every change of a document writes a commit, so the same heads mean the same
values.

A `@dagless` collection keeps no commits. Its documents have no heads at all, before a change
and after it, so comparing heads always says "nothing changed".

Who acts: a user who changes a document, and refreshes of the view. What must never happen: a
refresh leaves the view showing values the document no longer has.

What is promised:
- over a normal collection, a refresh that compares heads shows the document's values
  (`by_heads_fresh`);
- a refresh that stores the output it computed, whatever the heads say, shows them over any
  collection (`rows_fresh`), which is why views over dagless collections are stored as rows;
- as a RED check, comparing heads over a dagless collection leaves an update out
  (`red_dagless_by_heads`).

Code it models: `crates/database/db/src/view/output.rs` `DB::build_output` (which of the two
refreshes a view gets, through `crates/database/views/src/grouping/mod.rs`
`ungrouped_source`), `crates/database/db/src/view/member_heads.rs` `StoreHeads::read` (a
document without a head set has no heads) and `crates/database/views/src/single/page.rs`
`Target::write_group` (`byHeads` here).
-/

namespace ViewDaglessSource

-- A source document as a refresh sees it. `V` is its values, `H` names commits.
structure Doc (V H : Type) where
  -- The values it holds now.
  value : V
  -- Its commit heads, none in a dagless collection.
  heads : List H

-- What the view stores for one document.
structure Stored (V H : Type) where
  -- The values its output shows.
  shown : V
  -- The heads that output was made from.
  madeFrom : List H

-- Any values, and commits that can be compared.
variable {V H : Type} [DecidableEq H]

-- What a build stores for a document.
def build (d : Doc V H) : Stored V H := { shown := d.value, madeFrom := d.heads }

-- The refresh of a view kept by source document: the same heads keep what is stored.
def byHeads (s : Stored V H) (d : Doc V H) : Stored V H :=
  -- Compare the heads, and build again only when they differ.
  if s.madeFrom = d.heads then s else build d

-- The refresh of a view stored as rows: what was computed is stored, without comparing.
def asRows (_ : Stored V H) (d : Doc V H) : Stored V H := build d

-- Promise: where the same heads mean the same values, as in a collection with commits, a
-- refresh by heads shows the document's values. `old` is the document as it was last built.
theorem by_heads_fresh (old new : Doc V H) (commits : old.heads = new.heads → old.value = new.value) :
    (byHeads (build old) new).shown = new.value := by
  -- Look at both answers of the comparison.
  unfold byHeads build
  split
  -- The same heads: the stored values are the document's.
  · next same => exact commits same
  -- Other heads: it was built again.
  · rfl

omit [DecidableEq H] in
-- Promise: a refresh that stores rows shows the document's values, with commits or without.
theorem rows_fresh (s : Stored V H) (d : Doc V H) : (asRows s d).shown = d.value := rfl

-- RED promise: by heads, a dagless document's update is left out. `John` is 1 and `Johnny` 2.
theorem red_dagless_by_heads :
    ∃ old new : Doc Nat Nat, old.heads = [] ∧ new.heads = [] ∧
      (byHeads (build old) new).shown ≠ new.value := by
  -- The document held 1 when the view was built, and holds 2 now; it never has a head.
  refine ⟨{ value := 1, heads := [] }, { value := 2, heads := [] }, rfl, rfl, ?_⟩
  -- The view still shows 1.
  decide

end ViewDaglessSource
