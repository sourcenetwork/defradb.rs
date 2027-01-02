/-!
# Equivalent group versions give the same output

The story. Two nodes can reach the same members of a group through different
steps: one writes G1 → G2 → G3, the other G1 → G2′. The versions have
different CIDs and heights but the same member tree root. #3647 ("Equivalent
group versions") says heads with equal member roots and equal view definitions
need no re-execution, no fetch and no merge block: either head's view items
already are the merged state.

Who acts: any node comparing two group heads, a view-only peer included. What
can happen: the heads were computed on different nodes, from different source
versions of the members. What must never happen: two heads called equivalent
whose outputs differ, so that serving either one is wrong.

The hash leaf (#3647, "Block model"): a member tree leaf stores, for each
member, its docID and SHA-256 over the head CIDs of the fields the view reads
(the delete block included), never the member's version. Here `Vals` stands
for those read heads; a block's value is fixed by its CID, so the read values
are a function of them. Equal roots therefore mean the same writes, not only
the same values: two nodes that each incremented a counter once read the same
value from different writes, have different leaves, and are not equivalent,
so the split shows (`proofs/tla/ViewConvergence.tla`, `Green_Counter`). The member tree
root is a function of the leaves (the prolly tree is history-independent,
`ProllyTree.lean`). We assume, as hypotheses and not axioms:

* the leaf hash is collision-free (`hashInj`);
* the tree root is collision-free over leaf lists (`rootInj`);
* the view is deterministic: its output is a function of its definition and
  its members' read heads (`run`), since those fix the values it reads. #3647 names where this fails (a query
  under a different identity, a non-deterministic lens, an engine change); a
  new view definition version handles the last.

We prove:

* equivalence (equal root, equal definition) is an equivalence relation
  (`equiv_equivalence`);
* equivalent versions were computed from the same members with the same read
  heads (`equiv_same_inputs`), so they have the same output
  (`equiv_same_output`);
* without determinism, equal inputs can give different outputs
  (`nondeterministic_differs`), which is why the rule rests on it.

The Rust this models. Existing: the member tree root,
`crates/foundation/prolly/src/tree.rs`, and block hashing in
`crates/foundation/defra-core/src/block_encode.rs`. The member root
comparison is `crates/database/views/src/single/winner.rs`
`equivalent_heads` (and `competing`, a group split only by heads that are not
equivalent), and the leaf hash is
`crates/foundation/defra-core/src/view_block/leaf.rs` `ReadHeads::leaf_hash`.
-/

namespace ViewGroupMergeEquivalence

/-- What a group version was computed from: its view definition, and each
    member's docID with the head CIDs of the fields the view reads. -/
structure Inputs (Doc Vals Def : Type) where
  -- The view definition the version is under.
  view : Def
  -- Each member's docID and read heads, in docID order.
  members : List (Doc × Vals)

variable {Doc Vals Def Hash Root Out : Type}

/-- The member tree's leaves: each docID with the hash of its read heads. -/
def leaves (hash : Vals → Hash) (m : List (Doc × Vals)) : List (Doc × Hash) :=
  -- Replace each member's read heads by their hash.
  m.map (fun p => (p.1, hash p.2))

/-- Two versions are equivalent: equal member tree roots and equal definitions. -/
def Equiv (hash : Vals → Hash) (treeRoot : List (Doc × Hash) → Root)
    (a b : Inputs Doc Vals Def) : Prop :=
  -- The roots of their member trees are equal,
  treeRoot (leaves hash a.members) = treeRoot (leaves hash b.members) ∧
  -- and they are under the same view definition.
  a.view = b.view

/-- **Equivalence is an equivalence relation**: reflexive, symmetric, transitive. -/
theorem equiv_equivalence (hash : Vals → Hash) (treeRoot : List (Doc × Hash) → Root) :
    Equivalence (Equiv (Def := Def) hash treeRoot) where
  -- Each version is equivalent to itself.
  refl := fun _ => ⟨rfl, rfl⟩
  -- Equal roots and definitions read both ways.
  symm := fun h => ⟨h.1.symm, h.2.symm⟩
  -- Equalities chain.
  trans := fun h₁ h₂ => ⟨h₁.1.trans h₂.1, h₁.2.trans h₂.2⟩

/-- Equal leaf lists come from equal member lists, if the hash has no collision. -/
theorem leaves_inj (hash : Vals → Hash) (hashInj : ∀ x y, hash x = hash y → x = y) :
    ∀ m₁ m₂ : List (Doc × Vals), leaves hash m₁ = leaves hash m₂ → m₁ = m₂
  -- Two empty lists.
  | [], [] => fun _ => rfl
  -- An empty and a non-empty list have different leaves.
  | [], _ :: _ => fun h => by simp [leaves] at h
  | _ :: _, [] => fun h => by simp [leaves] at h
  -- Compare the first member, then the rest.
  | (d₁, v₁) :: t₁, (d₂, v₂) :: t₂ => fun h => by
    simp only [leaves, List.map_cons, List.cons.injEq, Prod.mk.injEq] at h
    obtain ⟨⟨hd, hv⟩, ht⟩ := h
    -- The docIDs match, the read heads match by the hash, and the rest by induction.
    rw [hd, hashInj v₁ v₂ hv, leaves_inj hash hashInj t₁ t₂ ht]

/-- **Equivalent versions have the same inputs**: the same definition, the same
    members, and the same read heads for each. -/
theorem equiv_same_inputs (hash : Vals → Hash) (treeRoot : List (Doc × Hash) → Root)
    (hashInj : ∀ x y, hash x = hash y → x = y)
    (rootInj : ∀ l₁ l₂, treeRoot l₁ = treeRoot l₂ → l₁ = l₂)
    (a b : Inputs Doc Vals Def) (h : Equiv hash treeRoot a b) : a = b := by
  -- The roots give the leaves, and the leaves give the members.
  have hm := leaves_inj hash hashInj _ _ (rootInj _ _ h.1)
  have hv := h.2
  cases a; cases b
  simp only at hm hv
  rw [hm, hv]

/-- **Equivalent versions have the same output** under a deterministic view,
    so either head's view items already are the merged state. -/
theorem equiv_same_output (hash : Vals → Hash) (treeRoot : List (Doc × Hash) → Root)
    (hashInj : ∀ x y, hash x = hash y → x = y)
    (rootInj : ∀ l₁ l₂, treeRoot l₁ = treeRoot l₂ → l₁ = l₂)
    (run : Def → List (Doc × Vals) → Out)
    (a b : Inputs Doc Vals Def) (h : Equiv hash treeRoot a b) :
    run a.view a.members = run b.view b.members := by
  -- The inputs are the same, so the deterministic run is the same.
  rw [equiv_same_inputs hash treeRoot hashInj rootInj a b h]

/-- **Determinism is needed.** If the output also depends on which node ran
    the view (its identity, a lens that is not deterministic), the same inputs
    give different outputs on two nodes. Here the output is the node itself. -/
theorem nondeterministic_differs :
    ∃ (run : Nat → Unit → List (Unit × Unit) → Nat) (i : Inputs Unit Unit Unit),
      run 0 i.view i.members ≠ run 1 i.view i.members :=
  -- The node number leaks into the output.
  ⟨fun n _ _ => n, ⟨(), []⟩, by decide⟩

end ViewGroupMergeEquivalence
