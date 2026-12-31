/-!
# SealedBlobKeep — a sealed value written again stays the same value, and a lens
# gets back only its own document's key

The story, in plain words. A large value in an encrypted field is stored sealed:
encrypted under a key of its own. The document keeps three things about it: which
bytes it is (its id), which stored form holds them (its seal), and the key.
Sealing the same bytes twice makes two different seals and two different keys.

A field can be declared `@immutable`: its value is set once. A writer may still
send the same bytes again, and may ask for encryption where the stored value is in
the clear. The node and every peer compare what is stored, so a new seal would look
like another value and be refused. The writer therefore keeps the stored value,
sealed or clear, when the bytes are the same.

A lens changes a document from one version of its collection to another. It never
sees a key, so a sealed value it answers has none. The node puts the key back,
but only a key the lens's own input document held.

Who acts: the writer (`keep_immutable_seals`); the node and the peer that compare
(`validate_immutable_fields`, `check_immutable_delta`); the node that reads a
lens's answer (`with_seal_key`).

What must never happen:

* the same bytes written again being refused as a change;
* other bytes being accepted for an immutable field;
* a lens getting the key of a value its input document does not hold;
* a value a lens answered being swapped for another value of its input.

Rust anchors: `crates/database/db/src/write/blob_cut.rs` `keep_immutable_seals`;
`crates/database/db/src/collection/validation.rs` `validate_immutable_fields`;
`crates/database/db/src/merge/merge_handler/composite_fields.rs`
`check_immutable_delta`; `crates/database/db/src/definition/migration/helpers.rs`
`with_seal_key`.

Correspondence note: ids, seals and keys are plain numbers here. Only whether two
of them are equal matters.
-/

namespace SealedBlobKeep

/-- A large value as a document holds it. -/
structure Held where
  /-- Which bytes it is: their hash and size. -/
  id : Nat
  /-- Which encrypted form holds them, `none` when they are stored in the clear. -/
  form : Option Nat
  /-- The key that opens the form, when the holder has it. -/
  key : Option Nat
deriving DecidableEq, Repr

/-- What the writer stores: the old value, sealed or clear, when the bytes are the
same. -/
def keep (old new : Held) : Held :=
  -- The same id means the same bytes, in whatever form either of them is.
  if old.id = new.id then old else new

/-- The check of the node and of a peer: everything stored must be the same. -/
def accepts (old new : Held) : Bool := decide (old = new)

/-- The same bytes written again are accepted. -/
theorem same_bytes_are_accepted (old new : Held) (same : old.id = new.id) :
    accepts old (keep old new) = true := by
  -- `keep` answers the old value, and a value equals itself.
  simp [accepts, keep, same]

/-- Other bytes are still refused. -/
theorem other_bytes_are_refused (old new : Held) (other : old.id ≠ new.id) :
    accepts old (keep old new) = false := by
  -- `keep` answers the new value.
  simp only [accepts, keep, other, if_false, decide_eq_false_iff_not]
  -- Were the two values equal, their ids would be equal too.
  intro equal
  exact other (congrArg Held.id equal)

/-- What the node makes of a value a lens answered: for a sealed one the input
document's own value with that id and seal, else the answer as it is. -/
def withKey (input : List Held) (answer : Held) : Held :=
  -- A clear value has no key to get back.
  if answer.form = none then answer
  -- For a sealed one, the first value of the input that matches, if there is one.
  else (input.find? (fun held => held.id = answer.id ∧ held.form = answer.form)).getD answer

/-- A key the node hands out was in the input document or in the answer. -/
theorem key_is_the_inputs (input : List Held) (answer : Held) (k : Nat)
    (has : (withKey input answer).key = some k) :
    answer.key = some k ∨ ∃ held ∈ input, held.key = some k := by
  unfold withKey at has
  -- A clear answer is unchanged. For a sealed one, a value of the input matched or not.
  split at has
  · exact Or.inl has
  · cases found : input.find? (fun held => held.id = answer.id ∧ held.form = answer.form) with
    | none =>
      -- None did: the answer is unchanged, so the key is its own.
      rw [found] at has
      exact Or.inl has
    | some held =>
      -- One did: the key is that value's, and it is in the input.
      rw [found] at has
      exact Or.inr ⟨held, List.mem_of_find?_eq_some found, has⟩

/-- Getting a key back changes neither which bytes the answer is nor which stored
form holds them. -/
theorem the_answer_stays_the_answer (input : List Held) (answer : Held) :
    (withKey input answer).id = answer.id ∧ (withKey input answer).form = answer.form := by
  unfold withKey
  split
  · -- A clear answer is unchanged.
    exact ⟨rfl, rfl⟩
  · cases found : input.find? (fun held => held.id = answer.id ∧ held.form = answer.form) with
    | none =>
      -- Nothing matched: the answer is unchanged.
      exact ⟨rfl, rfl⟩
    | some held =>
      -- What was found passed the test, and the test asks for exactly this.
      have passed := List.find?_some found
      simpa using passed

/-- A sealed value the lens only passed on is the input's own value again. -/
theorem passed_on_is_the_inputs (input : List Held) (answer held : Held)
    (inside : held ∈ input) (is_sealed : answer.form ≠ none)
    (bytes : held.id = answer.id) (form : held.form = answer.form) :
    withKey input answer ∈ input := by
  unfold withKey
  -- The answer is sealed, so the input is searched.
  rw [if_neg is_sealed]
  cases found : input.find? (fun held => held.id = answer.id ∧ held.form = answer.form) with
  | none =>
    -- This cannot be: `held` is in the input and matches.
    have missed := List.find?_eq_none.mp found held inside
    simp [bytes, form] at missed
  | some first =>
    -- The value found is one of the input's.
    exact List.mem_of_find?_eq_some found

/-- The bug of a search that takes any value of the input: an answer would become
another value, with that value's key. -/
theorem neg_any_value_of_the_input :
    let answer : Held := ⟨2, some 20, none⟩
    let input : List Held := [⟨1, some 10, some 100⟩]
    ((input.find? (fun _ => true)).getD answer).id ≠ answer.id := by
  decide

/-- The bug `keep` guards against: the same bytes under a new seal are refused. -/
theorem neg_a_new_seal_is_refused :
    accepts ⟨1, some 10, some 100⟩ ⟨1, some 20, some 200⟩ = false := by
  decide

/-- The same bug for a value stored in the clear and written again encrypted. -/
theorem neg_a_seal_on_a_clear_value_is_refused :
    accepts ⟨1, none, none⟩ ⟨1, some 20, some 200⟩ = false := by
  decide

end SealedBlobKeep

#print axioms SealedBlobKeep.same_bytes_are_accepted
#print axioms SealedBlobKeep.other_bytes_are_refused
#print axioms SealedBlobKeep.key_is_the_inputs
#print axioms SealedBlobKeep.the_answer_stays_the_answer
#print axioms SealedBlobKeep.passed_on_is_the_inputs
#print axioms SealedBlobKeep.neg_any_value_of_the_input
#print axioms SealedBlobKeep.neg_a_new_seal_is_refused
#print axioms SealedBlobKeep.neg_a_seal_on_a_clear_value_is_refused

-- The writer keeps the stored seal of the same bytes.
#eval SealedBlobKeep.keep ⟨1, some 10, some 100⟩ ⟨1, some 20, some 200⟩ =
  SealedBlobKeep.Held.mk 1 (some 10) (some 100)

-- It keeps a value stored in the clear as well.
#eval SealedBlobKeep.keep ⟨1, none, none⟩ ⟨1, some 20, some 200⟩ =
  SealedBlobKeep.Held.mk 1 none none
