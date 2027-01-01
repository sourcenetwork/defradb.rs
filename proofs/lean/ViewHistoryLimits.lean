/-
# ViewHistoryLimits: a peer's history costs a limited amount of work

The story, in plain words. Every version of a group names the versions it directly follows,
its parents. When a node receives a version it asks whether that version follows one it holds,
or the other way round, and finds out by walking back: it reads a version, looks at each parent
it names, then reads those, and so on.

A peer that lies can name hundreds of thousands of parents that do not exist. Two rules keep
that cheap, and this file proves both are safe.

1. A version may name only so many parents. A node that merges more competing versions than that
   names the ones that rank highest and leaves the others in place. What must never happen: one
   of them is lost, or the group goes on serving an old one.
2. A walk stops once it has looked at a limited number of parents. What must never happen: it
   claims a version follows another when it does not, or it gives up on an honest history it had
   the allowance to walk.

Rust anchors:
  `walk`          crates/database/views/src/sync/ancestry.rs Headers::is_ancestor
  `named`, `left` crates/database/views/src/single/page.rs Target::write_group
  the limit `m`   crates/foundation/defra-core/src/view_block/header.rs GroupHeader::MAX_PARENTS

The code also skips a parent it has seen before, and any that lies too low in the history to lead
to the version looked for. Both only leave out looks that could not find it, so neither is in the
model. A header of another group is not followed: to the walk it names no parents, as one nobody
has. It adds up its looks over all the walks of one comparison, which is one allowance handed
from walk to walk; a walk here starts with what is left of it.
-/
namespace ViewHistoryLimits

/-! ## Rule 1: a writer names the highest versions and loses none -/

-- What the new version names: the first `m` of the current versions, best first.
def named (m : Nat) (current : List α) : List α := current.take m

-- What stays beside the new version: the others.
def left (m : Nat) (current : List α) : List α := current.drop m

/-- A version never names more parents than the limit. -/
theorem named_within (m : Nat) (current : List α) : (named m current).length ≤ m := by
  -- Taking the first `m` gives at most `m`.
  simp [named, Nat.min_le_left]

/-- Every current version is either named or still there: none is lost. -/
theorem none_lost (m : Nat) (current : List α) : named m current ++ left m current = current := by
  -- The first `m` and the rest are the whole list.
  simp [named, left]

/-- Up to the limit, nothing is left over: the new version is the only one. -/
theorem nothing_left (m : Nat) (current : List α) (few : current.length ≤ m) :
    left m current = [] := by
  -- Dropping at least as many as there are leaves none.
  simpa [left] using few

/-- The new version outranks every version left beside it, so the group serves it. Its priority is
one more than its best parent's, and the versions are listed from the best down. -/
theorem left_is_outranked (m : Nat) (best : Nat) (rest : List Nat)
    -- The priorities of the current versions, the best first.
    (ranked : ∀ p ∈ rest, p ≤ best) :
    -- Each one left is below the new version's priority.
    ∀ p ∈ left m (best :: rest), p < best + 1 := by
  intro p here
  -- What is left is one of the current versions.
  have current : p ∈ best :: rest := List.mem_of_mem_drop here
  -- It is the best one, or one of the others.
  rcases List.mem_cons.mp current with same | other
  -- The best one is one below.
  · omega
  -- Any other is no better than the best.
  · have := ranked p other
    omega

/-! ## Rule 2: a walk looks at a limited number of parents -/

variable {V : Type} [DecidableEq V]

-- What reading the header of `v` takes off the allowance: one for each parent, and one for a
-- header without any, as it was read all the same.
def cost (parents : V → List V) (v : V) : Nat := max 1 (parents v).length

-- The walk back from the versions on `stack`, looking for `want`. `parents v` is what the header
-- of `v` names, and is empty when nobody has that header or it belongs to another group. `allowance` is how many parents may
-- still be looked at. The answer says whether `want` was found, and how many were looked at.
def walk (parents : V → List V) (want : V) (allowance : Nat) (stack : List V) : Bool × Nat :=
  match stack with
  -- Nothing left to read: not found.
  | [] => (false, 0)
  | v :: rest =>
    -- The allowance is used up: not found, as if the rest of the history were missing.
    if allowance = 0 then (false, 0)
    -- One of the parents is the version looked for.
    else if want ∈ parents v then (true, cost parents v)
    else
      -- Go on with its parents, the allowance that much smaller.
      let further := walk parents want (allowance - cost parents v) (parents v ++ rest)
      (further.1, cost parents v + further.2)
-- Each step uses some of the allowance.
termination_by allowance
decreasing_by
  -- A header costs at least one.
  simp only [cost]
  omega

/-- One step: nothing to read. -/
theorem walk_nil (parents : V → List V) (want : V) (a : Nat) :
    walk parents want a [] = (false, 0) := by rw [walk]

/-- One step: the allowance is used up. -/
theorem walk_spent (parents : V → List V) (want : V) (stack : List V) :
    walk parents want 0 stack = (false, 0) := by
  -- Whether anything is on the stack or not.
  cases stack <;> rw [walk]
  simp

/-- One step: the version looked for is a parent. -/
theorem walk_found (parents : V → List V) (want v : V) (rest : List V) (a : Nat)
    (some : a ≠ 0) (found : want ∈ parents v) :
    walk parents want a (v :: rest) = (true, cost parents v) := by
  rw [walk]; simp [some, found]

/-- One step: it is not, and the walk goes on. -/
theorem walk_on (parents : V → List V) (want v : V) (rest : List V) (a : Nat)
    (some : a ≠ 0) (notHere : want ∉ parents v) :
    walk parents want a (v :: rest) =
      ((walk parents want (a - cost parents v) (parents v ++ rest)).1,
        cost parents v + (walk parents want (a - cost parents v) (parents v ++ rest)).2) := by
  rw [walk]; simp [some, notHere]

-- `Follows parents v want`: going from `v` to a parent, one or more times, reaches `want`.
inductive Follows (parents : V → List V) : V → V → Prop
  -- `want` is a parent of `v`.
  | parent {v want} : want ∈ parents v → Follows parents v want
  -- `want` is reached from a parent of `v`.
  | further {v p want} : p ∈ parents v → Follows parents p want → Follows parents v want

/-- A walk never looks at more than its allowance and what one header costs, whatever the
history says. -/
theorem looks_bounded (parents : V → List V) (want : V) (m : Nat)
    -- No header names more than `m` parents, which is rule 1, and `m` is at least one.
    (few : ∀ v, (parents v).length ≤ m) (one : 1 ≤ m) (allowance : Nat) (stack : List V) :
    -- The looks stay within the allowance and one header more.
    (walk parents want allowance stack).2 ≤ allowance + m := by
  -- Step by step along the walk.
  fun_induction walk parents want allowance stack with
  -- Nothing to read: no look.
  | case1 => simp [walk_nil]
  -- The allowance is used up: no look.
  | case2 => simp [walk_spent]
  -- Found: the looks of one header.
  | case3 allowance v rest some found =>
    have : cost parents v ≤ m := Nat.max_le.mpr ⟨one, few v⟩
    rw [walk_found _ _ _ _ _ some found]
    simp only
    omega
  -- Going on: this header's looks came off the allowance.
  | case4 allowance v rest some notHere ih =>
    have : cost parents v ≤ m := Nat.max_le.mpr ⟨one, few v⟩
    rw [walk_on _ _ _ _ _ some notHere]
    simp only
    -- Whether this header's parents fit the allowance or end it.
    by_cases fits : cost parents v ≤ allowance
    -- They fit: what is left covers the rest.
    · omega
    -- They end it: the next step looks at nothing.
    · have spent : allowance - cost parents v = 0 := by omega
      rw [spent, walk_spent]
      simp only
      omega

/-- A walk that says yes is right: the version looked for really lies in the history of one of
those it started from. So the limit never makes a node drop a version that was not replaced. -/
theorem yes_is_right (parents : V → List V) (want : V) (allowance : Nat) (stack : List V) :
    (walk parents want allowance stack).1 = true → ∃ v ∈ stack, Follows parents v want := by
  -- Step by step along the walk.
  fun_induction walk parents want allowance stack with
  -- Nothing to read says no.
  | case1 => simp [walk_nil]
  -- A used up allowance says no.
  | case2 => simp [walk_spent]
  -- Found among the parents of `v`.
  | case3 allowance v rest some found => intro _; exact ⟨v, by simp, .parent found⟩
  -- Found further on.
  | case4 allowance v rest some notHere ih =>
    intro yes
    rw [walk_on _ _ _ _ _ some notHere] at yes
    obtain ⟨p, here, follows⟩ := ih yes
    -- It started from a parent of `v`, or from something else on the stack.
    rcases List.mem_append.mp here with up | other
    · exact ⟨v, by simp, .further up follows⟩
    · exact ⟨p, by simp [other], follows⟩

/-- A larger allowance never turns a yes into a no. -/
theorem more_keeps_yes (parents : V → List V) (want : V) (allowance : Nat) (stack : List V) :
    ∀ more, allowance ≤ more → (walk parents want allowance stack).1 = true →
      (walk parents want more stack).1 = true := by
  -- Step by step along the walk.
  fun_induction walk parents want allowance stack with
  -- These two say no.
  | case1 => simp [walk_nil]
  | case2 => simp [walk_spent]
  -- Found at once, with any allowance.
  | case3 allowance v rest some found =>
    intro more le _
    rw [walk_found _ _ _ _ more (by omega) found]
  -- Found further on, where the allowance is still the larger one.
  | case4 allowance v rest some notHere ih =>
    intro more le yes
    rw [walk_on _ _ _ _ _ some notHere] at yes
    rw [walk_on _ _ _ _ more (by omega) notHere]
    exact ih _ (by omega) yes

/-- An honest node that fell `behind` versions back on one group still finds the one it holds
while the allowance covers them. Versions of a straight history are numbered, each following the
one before. -/
theorem straight_history_found (held behind : Nat) :
    ∀ allowance, behind < allowance →
      (walk (fun v => if v = 0 then [] else [v - 1]) held allowance [held + behind + 1]).1 = true := by
  -- One version behind after another.
  induction behind with
  -- The new version follows the held one directly.
  | zero =>
    intro allowance enough
    rw [walk_found _ _ _ _ _ (by omega) (by simp)]
  | succ behind ih =>
    intro allowance enough
    -- The version before the newest is not yet the held one.
    rw [walk_on _ _ _ _ _ (by omega) (by simp)]
    -- The rest is one version shorter, with an allowance one smaller.
    have rest := ih (allowance - 1) (by omega)
    simpa [cost, Nat.add_assoc] using rest

/-- A header that is not followed, as one of another group is not, ends its part of the walk:
nothing it says it follows is looked at, and the walk goes on with the rest. -/
theorem not_followed (parents : V → List V) (want v : V) (rest : List V) (a : Nat)
    -- There is allowance left, and the header counts as naming nothing.
    (some : a ≠ 0) (none : parents v = []) :
    walk parents want a (v :: rest) =
      ((walk parents want (a - 1) rest).1, 1 + (walk parents want (a - 1) rest).2) := by
  -- It costs one look, and adds nothing to read.
  rw [walk_on _ _ _ _ _ some (by simp [none])]
  simp [cost, none]

/-- The limits the code uses: a comparison looks at no more than 3,024 parents. -/
theorem code_limits (parents : V → List V) (want : V) (stack : List V)
    (few : ∀ v, (parents v).length ≤ 1024) :
    (walk parents want 2000 stack).2 ≤ 3024 :=
  -- The general bound, at 2,000 and 1,024.
  looks_bounded parents want 1024 few (by decide) 2000 stack

end ViewHistoryLimits
