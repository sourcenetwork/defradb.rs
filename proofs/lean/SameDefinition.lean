/-!
# SameDefinition: two definitions are the same when only order and IDs differ

The story, in plain words. An app adds its collections every time it starts.
A collection that exists already is kept when the app's SDL still defines the
same one. The SDL may list the fields and indexes in another order, and it
parses to fresh IDs, because a stored collection keeps the IDs its history gave
it. So both sides are brought to one shape first: IDs are cleared, each
relation is named by the collection it points to, every list is put in name
order, and a DiskANN index is compared by the `lBuild` it runs with. Then the
two shapes are compared whole. An index that stored no DiskANN block runs with
100, while a new index runs with the current default (64), so `same_definition`
also accepts a stored 100 against a new 64. That allowance is applied per
index, so a collection holding a spelled-out 100 and an omitted one is kept,
and it is modelled and proved in `DiskAnnLBuild.lean`.

What must never happen:
* the same definition, written in another order or with other IDs, is refused
  as a different one (`reordered_is_same`);
* a different definition is kept as the same one (`same_means_same_items`,
  `changed_is_different`), apart from that legacy DiskANN `lBuild` allowance;
* a relation is compared by an ID that only its own side knows
  (`relation_compared_by_name`);
* a collection is refused only because its SDL leaves out the other side of a
  relation (`alone_is_stored`), or kept although it states another primary side
  (`stated_otherwise_differs`).

Which side of a relation between two single fields is the primary one is
decided by both: a side that states `@primary` is primary, and so is one whose
counterpart does not state it. An SDL that declares only one side leaves the
counterpart to the store. The store keeps which side is primary, and that says
who stated it: the counterpart did when it is primary and this side is not.

Fields and indexes are items here: each has a name, an ID its store assigns, and
the rest of what it says (`says`). Names within one definition are all different,
which parsing enforces. What is not a list (the flags and the policy) is one
number, `flags`, compared as it is.

Rust anchors: `same_definition`, `shape` and `target_name` in
`crates/foundation/schema/src/same_definition.rs`, `KeptCollections::of` and
`counterpart` in `crates/foundation/schema/src/kept.rs`,
`SdlParser::collect_primary_directives` in
`crates/engine/query/src/sdl_parse/builder.rs`.
-/

namespace SameDefinition

-- What an item says, besides its name and its ID.
inductive Says where
  -- Something both sides write alike, such as a scalar kind or a direction.
  | plain (code : Nat)
  -- A relation to the collection with this ID.
  | relation (target : Nat)
deriving DecidableEq

-- A field or an index as one side holds it.
structure Item where
  -- Its name.
  name : Nat
  -- The ID its store or its history assigned.
  id : Nat
  -- What it says.
  says : Says

-- What an item says once relations are named: `target_name`.
inductive Named where
  -- The same as before.
  | plain (code : Nat)
  -- A relation to the collection with this name.
  | relation (target : Nat)
deriving DecidableEq

-- An item with its ID cleared and its relation named.
structure Clear where
  -- Its name.
  name : Nat
  -- What it says.
  says : Named
deriving DecidableEq

-- A definition: its items, and what it says that is no list.
structure Def where
  -- The fields and the indexes.
  items : List Item
  -- The flags and the policy.
  flags : Nat

-- Name the relation of one item, given its side's names: `target_name`.
def named (nameOf : Nat → Nat) : Says → Named
  -- Anything else stays as it is.
  | .plain code => .plain code
  -- A relation names its target.
  | .relation target => .relation (nameOf target)

-- Clear one item.
def clear (nameOf : Nat → Nat) (item : Item) : Clear :=
  -- The ID is dropped, and the relation named.
  ⟨item.name, named nameOf item.says⟩

-- Name order.
def le (a b : Clear) : Bool := decide (a.name ≤ b.name)

-- The shape of a definition's items: cleared, in name order.
def shape (nameOf : Nat → Nat) (d : Def) : List Clear :=
  -- Clear each item, then sort.
  (d.items.map (clear nameOf)).mergeSort le

-- Whether two definitions, each with its own side's names, are the same.
def same (n₁ n₂ : Nat → Nat) (d₁ d₂ : Def) : Prop :=
  -- The shapes agree, and so does what is no list.
  shape n₁ d₁ = shape n₂ d₂ ∧ d₁.flags = d₂.flags

-- No two items of a definition share a name.
def Distinct (items : List Clear) : Prop :=
  -- Two items with one name are one item.
  ∀ a ∈ items, ∀ b ∈ items, a.name = b.name → a = b

-- Name order is transitive.
theorem le_trans (a b c : Clear) (h₁ : le a b = true) (h₂ : le b c = true) : le a c = true := by
  -- It is the order of the numbers.
  simp only [le, decide_eq_true_eq] at *
  omega

-- Any two items are ordered one way or the other.
theorem le_total (a b : Clear) : (le a b || le b a) = true := by
  -- It is the order of the numbers.
  simp only [le, Bool.or_eq_true, decide_eq_true_eq]
  omega

-- Two lists of the same distinct items sort to one list.
theorem sort_eq_of_perm {a b : List Clear} (hd : Distinct a) (h : a.Perm b) :
    a.mergeSort le = b.mergeSort le := by
  -- Both sorted lists are sorted and hold the same items.
  apply List.Perm.eq_of_sorted (le := fun x y => le x y = true)
  -- Two items ordered both ways have one name, so they are one item.
  · intro x y hx hy hxy hyx
    -- Both are items of the first list.
    have hxa : x ∈ a := (List.mergeSort_perm a le).mem_iff.mp hx
    have hya : y ∈ a := h.mem_iff.mpr ((List.mergeSort_perm b le).mem_iff.mp hy)
    -- So equal names make them equal.
    apply hd x hxa y hya
    simp only [le, decide_eq_true_eq] at hxy hyx
    omega
  -- The first is sorted,
  · exact List.sorted_mergeSort le_trans le_total a
  -- and so is the second.
  · exact List.sorted_mergeSort le_trans le_total b
  -- And they hold the same items.
  · exact ((List.mergeSort_perm a le).trans h).trans (List.mergeSort_perm b le).symm

-- Promise (reordered_is_same): a definition whose cleared items are the stored
-- one's in another order is the same definition, whatever the IDs.
theorem reordered_is_same (n₁ n₂ : Nat → Nat) (d₁ d₂ : Def)
    (hd : Distinct (d₁.items.map (clear n₁)))
    (h : (d₁.items.map (clear n₁)).Perm (d₂.items.map (clear n₂)))
    (hf : d₁.flags = d₂.flags) :
    same n₁ n₂ d₁ d₂ := by
  -- The sorted lists agree, and so do the flags.
  exact ⟨sort_eq_of_perm hd h, hf⟩

-- Promise (same_means_same_items): two definitions found the same hold the same
-- cleared items, each as often as the other, and the same flags. No difference
-- but order and IDs is overlooked.
theorem same_means_same_items (n₁ n₂ : Nat → Nat) (d₁ d₂ : Def) (h : same n₁ n₂ d₁ d₂) :
    (d₁.items.map (clear n₁)).Perm (d₂.items.map (clear n₂)) ∧ d₁.flags = d₂.flags := by
  -- Sorting keeps every item, so follow the equal shapes back.
  refine ⟨?_, h.2⟩
  -- From the first list to its shape,
  have h₁ := (List.mergeSort_perm (d₁.items.map (clear n₁)) le).symm
  -- and from the second shape to its list.
  have h₂ := List.mergeSort_perm (d₂.items.map (clear n₂)) le
  -- The two shapes are one list.
  exact h₁.trans ((List.Perm.of_eq h.1).trans h₂)

-- Promise (changed_is_different): a definition with an item the other does not
-- have, such as a field of another kind or an index more, is a different one.
theorem changed_is_different (n₁ n₂ : Nat → Nat) (d₁ d₂ : Def) (item : Item)
    (hin : item ∈ d₁.items) (hout : clear n₁ item ∉ d₂.items.map (clear n₂)) :
    ¬ same n₁ n₂ d₁ d₂ := by
  -- If they were the same, the second would hold the item too.
  intro h
  exact hout ((same_means_same_items n₁ n₂ d₁ d₂ h).1.mem_iff.mp (List.mem_map_of_mem _ hin))

-- Promise (relation_compared_by_name): two relations with different IDs compare
-- equal exactly when the collections they point to have one name.
theorem relation_compared_by_name (n₁ n₂ : Nat → Nat) (name id₁ id₂ t₁ t₂ : Nat) :
    clear n₁ ⟨name, id₁, .relation t₁⟩ = clear n₂ ⟨name, id₂, .relation t₂⟩ ↔ n₁ t₁ = n₂ t₂ := by
  -- Clearing leaves the name and the target's name.
  simp [clear, named]

-- Whether a single field is the primary side: it states it, or its counterpart
-- does not.
def primary (states other : Bool) : Bool :=
  -- Stating it wins over the counterpart.
  states || !other

-- Whether the counterpart stated it, read from which sides the store holds as
-- primary: it is primary and this side is not.
def otherStated (stored other : Bool) : Bool :=
  -- Only a counterpart that stated it makes this side the other one.
  other && !stored

-- The side an SDL that leaves out the counterpart gives a field.
def alone (states stored other : Bool) : Bool :=
  -- The same rule, with what the store says of the counterpart.
  primary states (otherStated stored other)

-- Promise (alone_is_stored): however the two sides were declared, as long as not
-- both state it, declaring one of them again on its own gives the side it has.
theorem alone_is_stored (states other : Bool) (h : ¬(states = true ∧ other = true)) :
    alone states (primary states other) (primary other states) = primary states other := by
  -- Four ways to declare the pair, and the two that both state it are ruled out.
  cases states <;> cases other <;> simp_all [alone, primary, otherStated]

-- Promise (stated_otherwise_differs): a field stored as the other side, declared
-- with `@primary`, is not what is stored, whatever its counterpart is.
theorem stated_otherwise_differs (other : Bool) : alone true false other ≠ false := by
  -- Stating it always makes it primary.
  simp [alone, primary]

-- Promise (array_counterpart_changes_nothing): a counterpart that is not primary,
-- such as a list, leaves an unstated field primary.
theorem array_counterpart_changes_nothing (stored : Bool) : alone false stored false = true := by
  -- Nobody else stated it.
  simp [alone, primary, otherStated]

-- Promise (blind_is_wrong): parsing one side as if it had no counterpart gives
-- the field the counterpart made secondary the wrong side.
theorem blind_is_wrong : primary false false ≠ primary false true := by
  -- Primary on one side, not on the other.
  decide

end SameDefinition
