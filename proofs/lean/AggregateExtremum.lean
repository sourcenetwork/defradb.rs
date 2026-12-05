/-!
# AggregateExtremum: MIN and MAX return a stored value exactly

The story. A query asks for the smallest (MIN) or largest (MAX) value of a
field across documents. Each value is an Int, a Float, or something that is not
a number (null, a string). An Int is exact. A Float is whatever the hardware
can hold: only the numbers on its grid, so a large Int falls between two Floats
and rounds to the nearer one.

What can happen: two different Ints round to the same Float, so a comparison
that rounds first sees them as equal and may keep the wrong one, or return the
rounded value, which no document holds (sourcenetwork/defradb.rs#3866).

What must never happen: MIN or MAX keeps a value that is not one of the
stored values, or one that is not the smallest or largest of them; or, when
it shows the kept number as a Float because a Float was offered, shows a
different number than the one kept.

Two steps are modelled. The accumulator (`extremum`) keeps one of the stored
numbers. The finalizer `to_json` (`render`) shows that number, as a Float only
when the Float grid holds it. The other finalizer, `to_integral_json`, writes
an integral Float as an Int; that changes only how a number is written, and its
range bounds are checked by the unit tests, not here.

The model. A value is its exact number, an integer on a fine grid, together
with whether it was stored as a Float. Rounding to a Float is any rounding
that keeps order and leaves a Float as it is: every real rounding to nearest
does both. The comparison checks an Int against a Float by rounding the Int,
and settles a tie exactly, which is what Rust does through `i128`.

Rust owner: crates/engine/query/src/plan/aggregate/extremum.rs
`compare_numbers`, `compare_integer_float`, `Extremum::offer_number`,
`Extremum::to_json`, `float_is_exact`, `float_json`.
-/
namespace AggregateExtremum

-- A rounding to the Float grid: it keeps order, and a value already on the grid
-- (a Float) stays where it is after rounding again.
structure Rounding where
  -- Where a number lands on the Float grid.
  round : Int → Int
  -- A larger number never lands below a smaller one.
  mono : ∀ a b, a ≤ b → round a ≤ round b
  -- Rounding a rounded number changes nothing.
  idem : ∀ a, round (round a) = round a

-- The order of two exact numbers, as Rust's `i128::cmp` gives it.
def ord (a b : Int) : Ordering :=
  -- Less, greater, or the same number.
  if a < b then .lt else if b < a then .gt else .eq

-- An Int against a Float `f`, as `compare_integer_float` does: round the Int to
-- the grid and compare; on a tie, compare the two exactly.
def intFloat (r : Rounding) (i f : Int) : Ordering :=
  -- The rounded Int against the Float, falling back to the exact order on a tie.
  match ord (r.round i) f with
  | .eq => ord i f
  | o => o

-- Promise: against a Float (a number on the grid), the Int-Float comparison is
-- the exact order of the two numbers.
theorem intFloat_exact (r : Rounding) (i f : Int) (hf : r.round f = f) :
    intFloat r i f = ord i f := by
  -- Unfold the comparison and look at how the rounded Int sits against `f`.
  unfold intFloat ord
  -- The rounded Int is below the Float: then the Int itself is below it,
  -- because an Int at or above `f` would round to `f` or higher.
  by_cases hlt : r.round i < f
  · have : i < f := by
      -- Suppose not: `f ≤ i` rounds to `f ≤ round i`, against `round i < f`.
      false_or_by_contra
      have := r.mono f i (by omega)
      omega
    simp [hlt, this]
  -- The rounded Int is above the Float: then the Int is above it too.
  · by_cases hgt : f < r.round i
    · have : f < i := by
        -- Suppose not: `i ≤ f` rounds to `round i ≤ f`, against `f < round i`.
        false_or_by_contra
        have := r.mono i f (by omega)
        omega
      have hnot : ¬ i < f := by omega
      simp [hlt, hgt, this, hnot]
    -- A tie after rounding: the exact order decides, which is the claim.
    · simp [hlt, hgt]

-- Promise, the RED case: comparing after rounding both sides loses the order.
-- With a grid of even numbers, 3 and 2 both land on 2 and look equal.
theorem rounding_first_ties :
    -- 2 is below 3, yet both round to 2 on a grid of even numbers.
    ord 2 3 = .lt ∧ (3 / 2 * 2 : Int) = 2 / 2 * 2 := by
  -- Both sides are concrete numbers.
  decide

-- A stored number: its exact value and whether it was stored as a Float.
structure Num where
  -- The exact value.
  val : Int
  -- Stored as a Float rather than an Int.
  isFloat : Bool
  deriving DecidableEq

-- What a field may hold: a number, or something that is not one.
inductive Value where
  -- A number.
  | num (n : Num)
  -- Null, a string, a boolean: MIN and MAX ignore it.
  | other

-- A stored Float is on the grid: rounding it changes nothing.
def onGrid (r : Rounding) (n : Num) : Prop :=
  -- Only a Float has to be on the grid; an Int is exact anyway.
  n.isFloat = true → r.round n.val = n.val

-- `compare_numbers`: Ints exactly, an Int against a Float through `intFloat`,
-- and two Floats by their values, which the hardware compares exactly.
def cmpNum (r : Rounding) (a b : Num) : Ordering :=
  match a.isFloat, b.isFloat with
  -- Two Ints: their exact order.
  | false, false => ord a.val b.val
  -- An Int against a Float.
  | false, true => intFloat r a.val b.val
  -- A Float against an Int: the Int-Float order, turned around.
  | true, false => (intFloat r b.val a.val).swap
  -- Two Floats: their exact order.
  | true, true => ord a.val b.val

-- Turning the order of two numbers around gives their order the other way.
theorem ord_swap (a b : Int) : (ord b a).swap = ord a b := by
  -- Look at each way the two can sit.
  unfold ord
  by_cases h1 : a < b <;> by_cases h2 : b < a <;> simp [h1, h2, Ordering.swap] <;> omega

-- Promise: for stored numbers, `compare_numbers` is the exact order of their
-- values, whatever each was stored as.
theorem cmpNum_exact (r : Rounding) (a b : Num) (ha : onGrid r a) (hb : onGrid r b) :
    cmpNum r a b = ord a.val b.val := by
  -- Look at what each side was stored as.
  unfold cmpNum
  cases hfa : a.isFloat <;> cases hfb : b.isFloat <;> simp
  -- An Int against a Float: the Float is on the grid.
  · exact intFloat_exact r a.val b.val (hb hfb)
  -- A Float against an Int: the same, turned around.
  · rw [intFloat_exact r b.val a.val (ha hfa), ord_swap]

-- Which end MIN or MAX keeps.
inductive Extreme where
  -- The smallest, for MIN.
  | min
  -- The largest, for MAX.
  | max

-- The order a new number must have against the kept one to replace it.
def wanted : Extreme → Ordering
  -- MIN replaces with a smaller number.
  | .min => .lt
  -- MAX replaces with a larger number.
  | .max => .gt

-- `Extremum::offer`: a non-number changes nothing; the first number is kept;
-- a later number replaces the kept one only when it is strictly beyond it.
def offer (r : Rounding) (e : Extreme) (acc : Option Num) : Value → Option Num
  -- Not a number: keep what is kept.
  | .other => acc
  -- A number: keep it if nothing is kept or it is beyond the kept one.
  | .num n =>
    match acc with
    | none => some n
    | some c => if cmpNum r n c = wanted e then some n else some c

-- The numbers among the stored values.
def nums : List Value → List Num
  -- No values, no numbers.
  | [] => []
  -- A number counts; anything else is skipped.
  | .num n :: vs => n :: nums vs
  | .other :: vs => nums vs

-- MIN or MAX over the stored values: offer each one in turn.
def extremum (r : Rounding) (e : Extreme) (vs : List Value) : Option Num :=
  -- Start with nothing kept.
  vs.foldl (offer r e) none

-- `k` is no further in than `n`: for MIN, `k` is at most `n`; for MAX, at least.
def within : Extreme → Int → Int → Prop
  -- MIN keeps the smallest, so it is at most every other value.
  | .min, k, n => k ≤ n
  -- MAX keeps the largest, so it is at least every other value.
  | .max, k, n => n ≤ k

-- `within` holds from a value to itself.
theorem within_refl (e : Extreme) (a : Int) : within e a a := by
  -- Both ends compare a value with itself.
  cases e <;> simp [within]

-- `within` chains: past `b`, which is past `c`, is past `c`.
theorem within_trans (e : Extreme) (a b c : Int) :
    within e a b → within e b c → within e a c := by
  -- Both ends are orders on the integers, which chain.
  cases e <;> simp [within] <;> omega

-- Every stored number, when it is a Float, is on the grid.
def AllOnGrid (r : Rounding) (vs : List Value) : Prop :=
  -- Each stored number, if a Float, is on the grid.
  ∀ n, n ∈ nums vs → onGrid r n

-- Promise, one step: offering a number `x` while `s` is kept keeps `s` or `x`,
-- whichever is further out, so the kept one is within both.
theorem offer_step (r : Rounding) (e : Extreme) (s x : Num)
    (hs : onGrid r s) (hx : onGrid r x) :
    ∃ k, offer r e (some s) (.num x) = some k ∧ (k = s ∨ k = x) ∧
      within e k.val s.val ∧ within e k.val x.val := by
  -- The comparison is the exact order of the two values.
  have hc := cmpNum_exact r x s hx hs
  -- Either `x` is strictly beyond `s` and replaces it, or `s` stays.
  by_cases hw : cmpNum r x s = wanted e
  · -- `x` replaces `s`: it is beyond `s`, and within itself.
    refine ⟨x, by simp [offer, hw], Or.inr rfl, ?_, within_refl e x.val⟩
    rw [hc] at hw
    cases e <;> simp only [wanted, ord] at hw <;>
      (by_cases h1 : x.val < s.val <;> by_cases h2 : s.val < x.val <;>
        simp [h1, h2] at hw <;> simp [within] <;> omega)
  · -- `s` stays: `x` is not beyond it, and it is within itself.
    refine ⟨s, by simp [offer, hw], Or.inl rfl, within_refl e s.val, ?_⟩
    rw [hc] at hw
    cases e <;> simp only [wanted, ord] at hw <;>
      (by_cases h1 : x.val < s.val <;> by_cases h2 : s.val < x.val <;>
        simp [h1, h2] at hw <;> simp [within] <;> omega)

-- Promise, the core step: folding the values from a kept `s`, the number kept
-- at the end is `s` or one of the numbers offered, and it is within `s` and
-- within every number offered.
theorem fold_some (r : Rounding) (e : Extreme) :
    ∀ (vs : List Value) (s : Num), onGrid r s → AllOnGrid r vs →
      ∃ m, vs.foldl (offer r e) (some s) = some m ∧ (m = s ∨ m ∈ nums vs) ∧
        within e m.val s.val ∧ ∀ n, n ∈ nums vs → within e m.val n.val := by
  -- Walk the values from the first.
  intro vs
  induction vs with
  -- No values: `s` is kept, and there is nothing else to be within.
  | nil =>
    intro s _ _
    exact ⟨s, rfl, Or.inl rfl, within_refl e s.val, by simp [nums]⟩
  -- A value, then the rest.
  | cons v vs ih =>
    intro s hs hall
    cases v with
    -- Not a number: `s` is still kept, and the rest decides.
    | other =>
      have hall' : AllOnGrid r vs := fun n hn => hall n (by simpa [nums] using hn)
      obtain ⟨m, hm, hfrom, hms, hmn⟩ := ih s hs hall'
      exact ⟨m, by simpa [List.foldl, offer] using hm,
        by simpa [nums] using hfrom, hms, fun n hn => hmn n (by simpa [nums] using hn)⟩
    -- A number `x`: one step keeps `k`, then the rest decides from `k`.
    | num x =>
      have hx : onGrid r x := hall x (by simp [nums])
      have hall' : AllOnGrid r vs := fun n hn => hall n (by simp [nums, hn])
      obtain ⟨k, hk, hkfrom, hks, hkx⟩ := offer_step r e s x hs hx
      -- `k` is `s` or `x`, so it is on the grid.
      have hkg : onGrid r k := by
        rcases hkfrom with h | h <;> subst h <;> assumption
      obtain ⟨m, hm, hfrom, hmk, hmn⟩ := ih k hkg hall'
      refine ⟨m, by simpa [List.foldl, hk] using hm, ?_, within_trans e _ _ _ hmk hks, ?_⟩
      -- `m` is `k` (so `s` or `x`) or one of the rest.
      · rcases hfrom with h | h
        · subst h
          rcases hkfrom with h' | h'
          · exact Or.inl h'
          · subst h'; exact Or.inr (by simp [nums])
        · exact Or.inr (by simp [nums, h])
      -- Every number offered, `x` or one of the rest, has `m` within it.
      · intro n hn
        simp [nums] at hn
        rcases hn with h | h
        · subst h; exact within_trans e _ _ _ hmk hkx
        · exact hmn n h

-- Promise: the MIN or MAX accumulator keeps one of the stored numbers, exactly
-- as it was stored, and within every stored number: no stored number is beyond
-- it. What the response shows of it is `render`'s promise, below.
theorem extremum_exact (r : Rounding) (e : Extreme) (vs : List Value)
    (hall : AllOnGrid r vs) (hsome : nums vs ≠ []) :
    ∃ m, extremum r e vs = some m ∧ m ∈ nums vs ∧
      ∀ n, n ∈ nums vs → within e m.val n.val := by
  -- Walk the values up to the first number, which is the first one kept.
  unfold extremum
  induction vs with
  -- No values hold no number, against the assumption.
  | nil => simp [nums] at hsome
  | cons v vs ih =>
    cases v with
    -- Not a number: nothing is kept yet, and the rest holds a number.
    | other =>
      have hall' : AllOnGrid r vs := fun n hn => hall n (by simpa [nums] using hn)
      obtain ⟨m, hm, hmem, hmn⟩ := ih hall' (by simpa [nums] using hsome)
      exact ⟨m, by simpa [List.foldl, offer] using hm,
        by simpa [nums] using hmem, fun n hn => hmn n (by simpa [nums] using hn)⟩
    -- The first number `x` is kept, and the rest folds from it.
    | num x =>
      have hx : onGrid r x := hall x (by simp [nums])
      have hall' : AllOnGrid r vs := fun n hn => hall n (by simp [nums, hn])
      obtain ⟨m, hm, hfrom, hmx, hmn⟩ := fold_some r e vs x hx hall'
      refine ⟨m, by simpa [List.foldl, offer] using hm, ?_, ?_⟩
      · rcases hfrom with h | h
        · subst h; simp [nums]
        · simp [nums, h]
      · intro n hn
        simp [nums] at hn
        rcases hn with h | h
        · subst h; exact hmx
        · exact hmn n h

-- Promise: a value that is not a number changes nothing kept.
theorem other_ignored (r : Rounding) (e : Extreme) (acc : Option Num) :
    offer r e acc .other = acc := by
  -- Offering a non-number returns what was kept.
  rfl

-- Promise: with no stored number, MIN and MAX keep nothing (and render null).
theorem extremum_none (r : Rounding) (e : Extreme) :
    ∀ (vs : List Value), nums vs = [] → extremum r e vs = none := by
  -- Every value is a non-number, and each leaves nothing kept.
  intro vs
  unfold extremum
  induction vs with
  -- No values: nothing is kept.
  | nil => intro _; rfl
  -- A value, then the rest.
  | cons v vs ih =>
    intro h
    cases v with
    -- A number contradicts there being none.
    | num n => simp [nums] at h
    -- A non-number keeps nothing, and the rest keeps nothing.
    | other => simpa [List.foldl, offer, nums] using ih (by simpa [nums] using h)

-- Showing a number as a Float, as `float_json` does through `as_f64`: the number
-- lands on the grid, so an Int between two grid points is rounded.
def asFloat (r : Rounding) (k : Num) : Num :=
  -- The rounded value, marked as a Float.
  { val := r.round k.val, isFloat := true }

-- `float_is_exact`: a Float always survives the conversion; an Int only when it
-- is already on the grid.
abbrev floatIsExact (r : Rounding) (k : Num) : Prop :=
  -- Stored as a Float, or an Int that rounding leaves where it is.
  k.isFloat = true ∨ r.round k.val = k.val

-- `Extremum::to_json`: when a Float was offered (`hasFloat`) and the conversion
-- is exact, the kept number is shown as a Float; otherwise it is shown as it
-- was stored.
def render (r : Rounding) (hasFloat : Bool) (k : Num) : Num :=
  -- The Float branch rounds; the guard lets it run only where rounding is harmless.
  if hasFloat = true ∧ floatIsExact r k then asFloat r k else k

-- Promise: the number `to_json` shows is exactly the number the accumulator
-- kept (a stored Float is on the grid), whether or not a Float was offered.
theorem render_exact (r : Rounding) (hasFloat : Bool) (k : Num) (hk : onGrid r k) :
    (render r hasFloat k).val = k.val := by
  -- Look at which branch the guard picks.
  unfold render
  split
  -- The Float branch shows the rounded value; the guard says rounding keeps it.
  next h =>
    show r.round k.val = k.val
    -- A stored Float is on the grid; an Int passed the check itself.
    rcases h.2 with hf | he
    · exact hk hf
    · exact he
  -- The other branch shows the kept number as it is.
  next => rfl

-- `to_json` without the check: whenever a Float was offered, show the kept number
-- as a Float, whatever rounding does to it.
def renderNoCheck (r : Rounding) (hasFloat : Bool) (k : Num) : Num :=
  -- The Float branch runs on `hasFloat` alone.
  if hasFloat = true then asFloat r k else k

-- A grid of even numbers: each number lands on the even number at or below it.
def evenGrid : Rounding where
  -- Halve, dropping the remainder, and double.
  round a := a / 2 * 2
  -- A larger number never lands below a smaller one.
  mono := by intro a b h; show a / 2 * 2 ≤ b / 2 * 2; omega
  -- An even number stays where it is.
  idem := by intro a; show a / 2 * 2 / 2 * 2 = a / 2 * 2; omega

-- Promise, the RED case: without the check, a kept Int that a Float was offered
-- alongside is shown as a different number. On a grid of even numbers, the kept
-- Int 3 is shown as 2, though `render` shows 3.
theorem render_without_check_loses :
    -- The unchecked rendering of the Int 3 is not 3; the checked one is.
    (renderNoCheck evenGrid true ⟨3, false⟩).val ≠ 3 ∧
      (render evenGrid true ⟨3, false⟩).val = 3 := by
  -- The Int 3 is not a Float, so it is trivially on the grid for `render_exact`.
  refine ⟨?_, render_exact evenGrid true ⟨3, false⟩ (by simp [onGrid])⟩
  -- 3 / 2 * 2 is 2, which is not 3.
  simp [renderNoCheck, asFloat, evenGrid]

end AggregateExtremum
