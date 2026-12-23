/-!
# When a merge may list a competing head

The story. A node that holds a view's source documents writes a group's next
version from the documents' current state. Listing a head as a parent says
"this version's inputs include everything that head was computed from".
#3647 ("Merging and replication", "A source document changes") allows a head
to be listed only if, for every member whose leaf differs between that head
and the member tree being written, the node has applied a version of that
document whose read fields' heads hash to the head's leaf. Applied, not merely
stored: a block that arrived but whose merge has not committed is not part of
the document's state. The leaf names writes (the head CIDs of the fields the
view reads), so a match means the node holds the very writes the head was
computed from; a leaf over read values, as #3647 had before, matched a version
that reads the same values from other writes (`value_leaf_lists_unseen_writes`).
The node learns which CIDs a leaf names from the set it kept or fetched for it
and checked against the leaf (`proofs/tla/ViewLeafSet.tla`). The rule applies to a single head
too. A head that fails it is not listed, and the split stays; with no head
listable, the version lists the last version the node wrote or reused.

Who acts: one node writing a group version. What can happen: the heads were
computed on any node from source versions this node may or may not hold. What
must never happen: the node lists a head whose inputs it never held,
recording a merge of inputs it never saw; the covered-head rule would then
hide that head's branch for good.

We assume, as hypotheses: the leaf hash is collision-free (`hashInj`); every
version the node has applied of a document is an ancestor of, or equal to, one of
the document's current heads (`closed`); and the tree being written was
computed from versions the node has applied (`writtenSeen`).

We prove:

* checking only the members whose leaves differ from the tree being written
  is enough: such a head is matched on every member (`diff_suffices`);
* every listed head was computed from read heads the node has applied, exactly, in
  a version at or below one of the document's current heads (`listed_sound`):
  the written state descends from every listed head's inputs. This is also why
  the check alone decides which heads are stale: when the written tree equals
  one head's, every other listed head is already reflected in it;
* a head whose leaves all equal the written tree's is listed
  (`unchanged_listed`); with the precondition on every head, every head is
  listed, a full merge (`full_merge`); with no head listable, the parent is
  the last version written or reused (`none_listable`);
* listing every head without the check records a head whose inputs the node
  never held, also when it is the only head (`unchecked_lists_unseen`);
* a leaf over read values lists a head computed from writes the node never
  applied (`value_leaf_lists_unseen_writes`).
* a group's history only gains changes, so a drain or refresh whose members an
  earlier version in a head's history already has adds nothing to that head
  (`history_included`, `drain_adds_nothing`).

The Rust this models. Existing: the member tree diff in
`crates/foundation/prolly/src/diff.rs` (`diff`). Planned: the parent
selection of a group version in `db::view::group::merge` (planned
`merge_parents`), with the read-heads hash in `db::view::group::leaf`
(planned `read_heads_hash`); the applied key a merge claims in
`crates/database/db/src/merge/merge_handler/field_ops.rs`.
-/

namespace ViewGroupMergePrecondition

variable {Doc U Vals Hash Gv : Type} [DecidableEq Hash]

/-- What one node knows when it writes a group version. -/
structure Node (Doc U Vals Hash Gv : Type) where
  -- The documents in any of the member trees involved.
  docs : List Doc
  -- The versions of each document the node has applied (merged and committed).
  held : Doc → List U
  -- Each document's current heads on this node.
  docHeads : Doc → List U
  -- `below u t`: version `u` is `t` or in `t`'s past in its document's DAG.
  below : U → U → Bool
  -- The head CIDs of the fields the view reads, and the delete block, in a
  -- document version (in `example2`, the read values, to show the old leaf).
  rv : U → Vals
  -- The leaf hash: SHA-256 over the read heads' canonical map.
  hash : Vals → Hash
  -- What each group head was computed from: a member's read heads, or none
  -- for a document that is not a member under that head.
  inputs : Gv → Doc → Option Vals
  -- The member tree being written, from the documents' current state.
  written : Doc → Option Vals

variable (N : Node Doc U Vals Hash Gv)

/-- A head's leaf for a document: the hash of its read heads, if a member. -/
def Node.leaf (h : Gv) (d : Doc) : Option Hash := (N.inputs h d).map N.hash

/-- The written tree's leaf for a document. -/
def Node.writtenLeaf (d : Doc) : Option Hash := (N.written d).map N.hash

/-- The node can match `h`'s leaf for `d`: no leaf, or an applied version hashes to it. -/
def witnessed (h : Gv) (d : Doc) : Bool :=
  match N.leaf h d with
  -- Not a member under `h`: nothing to match.
  | none => true
  -- A member: some applied version's read heads hash to the leaf.
  | some x => (N.held d).any (fun u => N.hash (N.rv u) == x)

/-- The check: every member whose leaf differs between `h` and the written
    tree is matched by a held version. -/
def diffOk (h : Gv) : Bool :=
  -- Equal leaves need no check; a differing one must be matched.
  N.docs.all (fun d => N.leaf h d == N.writtenLeaf d || witnessed N h d)

/-- The parents the new version lists: the heads that pass the check, or, if
    none does, the last version the node wrote or reused. -/
def listParents (heads : List Gv) (last : Gv) : List Gv :=
  -- The heads that pass.
  match heads.filter (diffOk N) with
  -- None passes: the last version written or reused.
  | [] => [last]
  -- Otherwise exactly those.
  | l => l

/-- Every listed parent is a passing head or the fallback. -/
theorem listed_cases (heads : List Gv) (last h : Gv) (hl : h ∈ listParents N heads last) :
    (h ∈ heads ∧ diffOk N h = true) ∨ (heads.filter (diffOk N) = [] ∧ h = last) := by
  -- Look at which branch was taken.
  unfold listParents at hl
  split at hl
  · rename_i e
    exact Or.inr ⟨e, by simpa using hl⟩
  · exact Or.inl (List.mem_filter.mp hl)

/-- **Diffing is enough.** If the written tree's members were computed from
    held versions, a head that passes the check is matched on every member. -/
theorem diff_suffices
    (writtenSeen : ∀ d v, N.written d = some v → ∃ u ∈ N.held d, N.rv u = v)
    (h : Gv) (ok : diffOk N h = true) : ∀ d ∈ N.docs, witnessed N h d = true := by
  -- Look at one member.
  intro d dm
  have := (List.all_eq_true.mp ok) d dm
  simp only [Bool.or_eq_true, beq_iff_eq] at this
  rcases this with eq | w
  · -- Its leaf equals the written tree's, whose values come from a held version.
    unfold witnessed
    rw [eq]
    unfold Node.writtenLeaf
    cases hw : N.written d with
    | none => rfl
    | some v =>
      obtain ⟨u, uh, hu⟩ := writtenSeen d v hw
      simp only [Option.map_some', List.any_eq_true, beq_iff_eq]
      exact ⟨u, uh, by rw [hu]⟩
  · exact w

/-- **A listed head's inputs were held.** For every listed head that passed the
    check and every member, the node holds a version with exactly the read
    values that head was computed from, at or below one of the document's
    current heads: the written state descends from it. -/
theorem listed_sound (hashInj : ∀ x y, N.hash x = N.hash y → x = y)
    (closed : ∀ d u, u ∈ N.held d → ∃ t ∈ N.docHeads d, N.below u t = true)
    (writtenSeen : ∀ d v, N.written d = some v → ∃ u ∈ N.held d, N.rv u = v)
    (heads : List Gv) (h : Gv) (hl : h ∈ heads.filter (diffOk N))
    (d : Doc) (dm : d ∈ N.docs) (v : Vals) (hv : N.inputs h d = some v) :
    ∃ u ∈ N.held d, N.rv u = v ∧ ∃ t ∈ N.docHeads d, N.below u t = true := by
  -- The head passed the check, so it is matched on `d`.
  have w := diff_suffices N writtenSeen h (List.mem_filter.mp hl).2 d dm
  unfold witnessed Node.leaf at w
  rw [hv] at w
  simp only [Option.map_some', List.any_eq_true, beq_iff_eq] at w
  obtain ⟨u, uh, hu⟩ := w
  -- The hash matches, so the read values are the very same.
  exact ⟨u, uh, hashInj _ _ hu, closed d u uh⟩

/-- **A head the written tree did not move away from is listed.** -/
theorem unchanged_listed (heads : List Gv) (last h : Gv) (mem : h ∈ heads)
    (same : ∀ d ∈ N.docs, N.leaf h d = N.writtenLeaf d) :
    h ∈ listParents N heads last := by
  -- It passes the check, so the filter is not empty and holds it.
  have hf : h ∈ heads.filter (diffOk N) := by
    apply List.mem_filter.mpr
    refine ⟨mem, List.all_eq_true.mpr fun d dm => ?_⟩
    simp [same d dm]
  unfold listParents
  split
  · rename_i e; rw [e] at hf; cases hf
  · exact hf

/-- **With the precondition, the version is a full merge**: every head is listed. -/
theorem full_merge (heads : List Gv) (last : Gv) (ne : heads ≠ [])
    (pre : ∀ h ∈ heads, diffOk N h = true) : listParents N heads last = heads := by
  -- No head is filtered out, and there is at least one.
  have e : heads.filter (diffOk N) = heads := List.filter_eq_self.mpr pre
  unfold listParents
  split
  · rename_i e2; rw [e] at e2; exact absurd e2 ne
  · rename_i l _; exact e

/-- **No head listable: the last version written or reused is the parent.** -/
theorem none_listable (heads : List Gv) (last : Gv)
    (fail : ∀ h ∈ heads, diffOk N h = false) : listParents N heads last = [last] := by
  -- Every head is filtered out.
  have e : heads.filter (diffOk N) = [] :=
    List.filter_eq_nil_iff.mpr (fun h hh => by simp [fail h hh])
  unfold listParents
  rw [e]

/-! ## A drain whose members a head's history already has adds nothing

A drain, or a refresh, that finds no current head with its members looks back
through the heads' histories. If an earlier version there has its members, it
writes nothing (#3647, "Whichever version exists first"; `ViewConvergence`
`DrainRule`). That is safe because a group's history only gains changes going
forward: a version includes every change of each version it lists
(`listed_sound` gives this for the writer's state), so it includes every
change of every version in its history. Equal members mean the same changes
under head-hash leaves, so the node's would-be version is included in the
head too, and writing it would add nothing. -/

section History

variable {G : Type} (parents : G → List G) (incl : G → G → Prop)

/-- `InHistory parents a h`: `a` is `h` or reached from `h` through listed parents. -/
inductive InHistory : G → G → Prop
  -- A version is in its own history.
  | self (h : G) : InHistory h h
  -- A version in a parent's history is in the child's history.
  | parent {a p h : G} : p ∈ parents h → InHistory a p → InHistory a h

/-- **A history only gains changes.** If every version includes each version
    it lists, it includes every version in its history. -/
theorem history_included
    -- Every version includes its own changes.
    (refl : ∀ x, incl x x)
    -- Including is passed along.
    (trans : ∀ x y z, incl x y → incl y z → incl x z)
    -- A version includes every version it lists (from `listed_sound`).
    (listed : ∀ k p, p ∈ parents k → incl p k) :
    ∀ a h, InHistory parents a h → incl a h := by
  -- Follow the history one listed parent at a time.
  intro a h hh
  induction hh with
  -- The version itself: included in itself.
  | self => exact refl _
  -- One step further back: included in the parent, and the parent in the child.
  | parent hp _ ih => exact trans _ _ _ ih (listed _ _ hp)

/-- **A drain whose members are in a head's history adds nothing.** A node
    whose would-be version `w` has the members of a version `a` in head `h`'s
    history would only write changes `h` already includes. -/
theorem drain_adds_nothing
    -- Every version includes its own changes.
    (refl : ∀ x, incl x x)
    -- Including is passed along.
    (trans : ∀ x y z, incl x y → incl y z → incl x z)
    -- A version includes every version it lists.
    (listed : ∀ k p, p ∈ parents k → incl p k)
    -- Equal members mean the same changes (head-hash leaves).
    {R : Type} (root : G → R) (sameRoot : ∀ x y, root x = root y → incl x y)
    -- The would-be version, the matching version, and the head.
    (w a h : G) (hr : root w = root a) (ha : InHistory parents a h) :
    incl w h :=
  -- `w` has `a`'s changes, and `h` includes `a`'s.
  trans _ _ _ (sameRoot _ _ hr) (history_included parents incl refl trans listed a h ha)

end History

/-! ## Without the check -/

/-- One member; the node holds only the version with read values 1, which is
    what it writes. -/
def example1 : Node Unit Nat Nat Nat Bool where
  -- One member document.
  docs := [()]
  -- The node holds version 1 of it.
  held := fun _ => [1]
  -- Which is the document's current head.
  docHeads := fun _ => [1]
  -- Each version is at or below itself.
  below := fun a b => a == b
  -- A version's read values are its number.
  rv := id
  -- An identity hash (collision-free).
  hash := id
  -- Head `false` read 1; head `true` read 2, a version this node never held.
  inputs := fun g _ => if g then some 2 else some 1
  -- The tree being written reads 1.
  written := fun _ => some 1

/-- **Counterexample.** Without the check, listing the heads lists head `true`,
    whose input (read values 2) the node holds no version of: the merge would
    claim inputs it never saw. The check lists only head `false`; with `true`
    as the only head, it lists the last version written (`false`) instead. -/
theorem unchecked_lists_unseen :
    listParents example1 [false, true] false = [false] ∧
    listParents example1 [true] false = [false] ∧
    example1.inputs true () = some 2 ∧
    ∀ u ∈ example1.held (), example1.rv u ≠ 2 := by
  -- Computed on the concrete node.
  decide

/-! ## A leaf over read values -/

/-- One member. Version 1 is the one the node applied; versions 1 and 3 read
    the same value from different writes (a field written back, or two
    counters each incremented once). The leaf hashes the read value (`rv` is
    the value, version mod 2), as #3647 had before. Head `true` was computed
    on another node from version 3. -/
def example2 : Node Unit Nat Nat Nat Bool where
  -- One member document.
  docs := [()]
  -- The node has applied version 1 of it.
  held := fun _ => [1]
  -- Which is the document's current head.
  docHeads := fun _ => [1]
  -- Each version is at or below itself.
  below := fun a b => a == b
  -- The read value: versions 1 and 3 both read 1.
  rv := fun u => u % 2
  -- An identity hash (collision-free on values).
  hash := id
  -- Head `true` was computed from version 3's value; head `false` from version 2's.
  inputs := fun g _ => if g then some (3 % 2) else some (2 % 2)
  -- The tree being written reads version 1's value.
  written := fun _ => some (1 % 2)

/-- **Counterexample.** With a leaf over read values, the check lists head
    `true`, computed from version 3, though the node never applied version 3:
    it matched version 1, which reads the same value from other writes. The
    merge claims writes its writer never saw. With read heads (`rv` injective
    on the writes, as the head-CID leaf is), `listed_sound` rules this out. -/
theorem value_leaf_lists_unseen_writes :
    listParents example2 [true] false = [true] ∧ 3 ∉ example2.held () := by
  -- Computed on the concrete node.
  decide

end ViewGroupMergePrecondition
