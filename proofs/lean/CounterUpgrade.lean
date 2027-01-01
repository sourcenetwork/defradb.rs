/-!
A counter must stay with the same document when its ID is shortened and its
accumulators are settled, even when the new ID contains a slash.

Rust: crates/database/db/src/definition/migration/counters.rs
`parse`, `plan_move`, `settle`
Rust: crates/database/db/src/definition/migration/shortid.rs
`move_crdt_keys`
-/
namespace CounterUpgrade

-- The first upgrade writes binary document numbers. A number can contain the
-- slash that normally separates a document from its field, or non-text bytes.
-- Respect the number's width, then check ownership before settling the counter.

def suffix (width : Nat) (bytes : List Nat) : Option (List Nat) := -- field after a number
  match bytes.drop width with                             -- skip the whole binary prefix
  | 47 :: field => some field                             -- only this slash is a separator
  | _ => none                                             -- a different byte cannot start the field

-- The field survives any encoded ID, including 47 or a non-text byte.
theorem framing (encoded field : List Nat) :              -- bytes need not be text
    suffix encoded.length (encoded ++ 47 :: field) = some field := by -- follow the length, not the first slash
  simp [suffix]                                           -- dropping exactly the prefix exposes the delimiter

-- The two maps must agree on both collection and number before we use a local ID.
def owner (root localId : Nat) (back : Option (Nat × Nat)) : Option Nat := -- follow the public name back
  if back = some (root, localId) then some localId else none -- a decoy must never be selected

-- A successful round trip cannot redirect the accumulator to another document.
theorem roundtrip (root localId result : Nat) (back : Option (Nat × Nat)) : -- any two maps
    owner root localId back = some result ↔ back = some (root, localId) ∧ localId = result := by -- both checks matter
  unfold owner                                            -- expose the guard
  split <;> simp_all                                      -- inspect agreement and disagreement

-- An accumulator is applied once. A later open with no pending value is a no-op.
def settle (incOnly : Bool) (stored : Int) (acc : Option Int) : Int × Option Int := -- next total and key
  match acc with                                          -- look for the separate value
  | none => (stored, none)                                -- no key means no work
  | some value => (if incOnly then max stored value else value, none) -- preserve the historical rule

-- A signed accumulator wins even when smaller, and a second open keeps it.
theorem reopened (stored pending : Int) :                 -- the mirror may be stale in either direction
    let first := settle false stored (some pending)        -- apply the negative-capable total
    first.1 = pending ∧ settle false first.1 first.2 = first := by -- nothing remains to reapply
  exact ⟨rfl, rfl⟩                                        -- both equalities reduce directly

end CounterUpgrade

#print axioms CounterUpgrade.framing
#print axioms CounterUpgrade.roundtrip
#print axioms CounterUpgrade.reopened
