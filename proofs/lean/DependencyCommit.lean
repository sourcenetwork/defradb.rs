import Lean

namespace DependencyCommit

variable {Attempt Cid Keys : Type} [DecidableEq Attempt] [DecidableEq Cid]

/-- A logical map of independent attempt-local tables, keyed by composite CID
    within each attempt. This does not model the wait index, which is shared. -/
abbrev WakeMaps (Attempt Cid Keys : Type) := Attempt → Cid → Option Keys

def record (maps : WakeMaps Attempt Cid Keys) (attempt : Attempt) (cid : Cid)
    (keys : Keys) : WakeMaps Attempt Cid Keys :=
  fun a c => if a = attempt ∧ c = cid then some keys else maps a c

def clear (maps : WakeMaps Attempt Cid Keys) (attempt : Attempt) : WakeMaps Attempt Cid Keys :=
  fun a c => if a = attempt then none else maps a c

def take (maps : WakeMaps Attempt Cid Keys) (attempt : Attempt) (cid : Cid)
    (durable : Bool) : Option Keys × WakeMaps Attempt Cid Keys :=
  if durable then
    (maps attempt cid, fun a c => if a = attempt ∧ c = cid then none else maps a c)
  else (none, maps)

theorem record_other_attempt (maps : WakeMaps Attempt Cid Keys) (a b : Attempt)
    (cid : Cid) (keys : Keys) (other : b ≠ a) :
    record maps a cid keys b = maps b := by
  funext c
  simp [record, other]

omit [DecidableEq Cid] in
theorem discard_other_attempt (maps : WakeMaps Attempt Cid Keys) (a b : Attempt)
    (other : b ≠ a) : clear maps a b = maps b := by
  funext c
  simp [clear, other]

theorem retry_has_no_old_keys (maps : WakeMaps Attempt Cid Keys) (a b : Attempt)
    (cid : Cid) (keys : Keys) :
    (take (clear (clear (record maps a cid keys) a) b) b cid true).1 = none := by
  simp [take, clear]

theorem take_requires_commit (maps : WakeMaps Attempt Cid Keys) (a : Attempt) (cid : Cid) :
    take maps a cid false = (none, maps) := rfl

theorem take_committed_once (maps : WakeMaps Attempt Cid Keys) (a : Attempt)
    (cid : Cid) (keys : Keys) :
    let taken := take (record maps a cid keys) a cid true
    taken.1 = some keys ∧ (take taken.2 a cid true).1 = none := by
  simp [take, record]

theorem take_other_attempt (maps : WakeMaps Attempt Cid Keys) (a b : Attempt)
    (cid : Cid) (durable : Bool) (other : b ≠ a) :
    (take maps a cid durable).2 b = maps b := by
  funext c
  cases durable <;> simp [take, other]

end DependencyCommit
