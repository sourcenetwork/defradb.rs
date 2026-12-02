/-!
A host asks about a document in a transaction. The observer can report a
missing row only if the host knows this is the write authority and the actor
may inspect existence. Otherwise a missing row and a denied row look alike.
Models the result projection in QueryRunner::observe_access in
crates/engine/query/src/runner/owners.rs.
-/

namespace AuthoritativeAbsence

-- These are the answers that may leave the observation.
inductive Answer where
  | visible -- The selected check succeeded.
  | denied -- The row is live and the check was rejected.
  | notFound -- The write authority has no live row.
  | unknown -- The available evidence cannot justify a more specific answer.
  deriving DecidableEq

-- Presence is read in the snapshot, while authorization is an optional decision.
def answer (authority disclose present : Bool) (access : Option Bool) : Answer :=
  if present then
    match access with
    | some true => .visible -- A successful check justifies a positive answer.
    | some false => if disclose then .denied else .unknown -- Denial can reveal existence.
    | none => .unknown -- A failed evaluation supplies no authorization evidence.
  else if authority && disclose then .notFound else .unknown -- A replica may be behind.

-- An actor without disclosure permission cannot distinguish denial from missing.
theorem hidden (authority : Bool) :
    answer authority false true (some false) = answer authority false false none := by
  cases authority <;> rfl

-- A replica cannot certify absence.
theorem replica_missing (disclose : Bool) :
    answer false disclose false none = .unknown := by
  rfl

-- An entitled actor can distinguish a rejected live row from a missing one.
theorem authority_distinguishes :
    answer true true true (some false) = .denied ∧
    answer true true false none = .notFound := by
  exact ⟨rfl, rfl⟩

-- A live row that passes the backend check is visible, even without registration.
theorem public_live_row_visible (authority disclose : Bool) :
    answer authority disclose true (some true) = .visible := by
  rfl

end AuthoritativeAbsence
