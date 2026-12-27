/-!
# SealedBlobKeep — a sealed value written again stays the same value, and a lens
# gets back only its own document's key

The story, in plain words. A large value in an encrypted field is stored sealed:
encrypted under a key of its own. The document keeps three things about it: which
bytes it is (its id), which stored form holds them (its seal), and the key.
Sealing the same bytes twice makes two different seals and two different keys.

A field can be declared `@immutable`: its value is set once. A writer may still
send the same bytes again. The node and every peer compare what is stored, so a
new seal would look like another value and be refused. The writer therefore keeps
the stored value when the bytes are the same.

A lens changes a document from one version of its collection to another. It never
sees a key, so a sealed value it answers has none. The node puts the key back,
but only a key the lens's own input document held.

Who acts: the writer (`keep_immutable_seals`); the node and the peer that compare
(`validate_immutable_fields`, `check_immutable_delta`); the node that reads a
lens's answer (`with_seal_key`).

What must never happen:

* the same bytes written again being refused as a change;
* other bytes being accepted for an immutable field;
* a lens getting the key of a value its input document does not hold.

Rust anchors: `crates/database/db/src/write/blob_cut.rs` `keep_immutable_seals`;
`crates/database/db/src/collection/validation.rs` `validate_immutable_fields`;
`crates/database/db/src/merge/merge_handler/composite_fields.rs`
`check_immutable_delta`; `crates/database/db/src/definition/migration/helpers.rs`
`with_seal_key`.

Correspondence note: ids, seals and keys are plain numbers here. Only whether two
of them are equal matters.
-/

namespace SealedBlobKeep

/-- A sealed value as a document holds it. -/
structure Sealed where
  /-- Which bytes it is: their hash and size. -/
  id : Nat
  /-- Which stored, encrypted form holds them. -/
  form : Nat
  /-- The key that opens the form, when the holder has it. -/
  key : Option Nat
deriving DecidableEq, Repr

/-- What the writer stores: the old value when the bytes are the same. -/
def keep (old new : Sealed) : Sealed :=
  -- The same id means the same bytes, whatever their seals are.
  if old.id = new.id then old else new

/-- The check of the node and of a peer: everything stored must be the same. -/
def accepts (old new : Sealed) : Bool := decide (old = new)

/-- The same bytes written again are accepted. -/
theorem same_bytes_are_accepted (old new : Sealed) (same : old.id = new.id) :
    accepts old (keep old new) = true := by
  -- `keep` answers the old value, and a value equals itself.
  simp [accepts, keep, same]

/-- Other bytes are still refused. -/
theorem other_bytes_are_refused (old new : Sealed) (other : old.id ≠ new.id) :
    accepts old (keep old new) = false := by
  -- `keep` answers the new value.
  simp only [accepts, keep, other, if_false, decide_eq_false_iff_not]
  -- Were the two values equal, their ids would be equal too.
  intro equal
  exact other (congrArg Sealed.id equal)

/-- What the node makes of a sealed value a lens answered: the input document's
own value with that id and seal, or the answer as it is. -/
def withKey (input : List Sealed) (answer : Sealed) : Sealed :=
  -- The first value of the input that matches, if there is one.
  (input.find? (fun held => held.id = answer.id ∧ held.form = answer.form)).getD answer

/-- A key the node hands out was in the input document or in the answer. -/
theorem key_is_the_inputs (input : List Sealed) (answer : Sealed) (k : Nat)
    (has : (withKey input answer).key = some k) :
    answer.key = some k ∨ ∃ held ∈ input, held.key = some k := by
  unfold withKey at has
  -- Either a value of the input matched, or none did.
  cases found : input.find? (fun held => held.id = answer.id ∧ held.form = answer.form) with
  | none =>
    -- None did: the answer is unchanged, so the key is its own.
    rw [found] at has
    exact Or.inl has
  | some held =>
    -- One did: the key is that value's, and it is in the input.
    rw [found] at has
    exact Or.inr ⟨held, List.mem_of_find?_eq_some found, has⟩

/-- A value the lens only passed on is the input's own value again. -/
theorem passed_on_is_the_inputs (input : List Sealed) (answer held : Sealed)
    (inside : held ∈ input) (bytes : held.id = answer.id) (form : held.form = answer.form) :
    withKey input answer ∈ input := by
  unfold withKey
  cases found : input.find? (fun held => held.id = answer.id ∧ held.form = answer.form) with
  | none =>
    -- This cannot be: `held` is in the input and matches.
    have missed := List.find?_eq_none.mp found held inside
    simp [bytes, form] at missed
  | some first =>
    -- The value found is one of the input's.
    exact List.mem_of_find?_eq_some found

/-- The bug this guards against: the same bytes under a new seal are refused. -/
theorem neg_a_new_seal_is_refused :
    accepts ⟨1, 10, some 100⟩ ⟨1, 20, some 200⟩ = false := by
  decide

end SealedBlobKeep

#print axioms SealedBlobKeep.same_bytes_are_accepted
#print axioms SealedBlobKeep.other_bytes_are_refused
#print axioms SealedBlobKeep.key_is_the_inputs
#print axioms SealedBlobKeep.passed_on_is_the_inputs
#print axioms SealedBlobKeep.neg_a_new_seal_is_refused

-- The writer keeps the stored seal of the same bytes.
#eval SealedBlobKeep.keep ⟨1, 10, some 100⟩ ⟨1, 20, some 200⟩ =
  SealedBlobKeep.Sealed.mk 1 10 (some 100)
