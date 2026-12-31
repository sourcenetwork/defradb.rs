/-!
# DateMaths: the time between two dates, and the earliest and latest of many

The story. A query can measure how long passed between two dates of a document
(`DURATION(from: createdAt, to: closedAt, unit: DAYS)`), and it can ask for the
earliest or latest date of a set of documents (`EARLIEST`, `LATEST`).

A date is a moment on the clock. Two people can write the same moment in two
ways (`2026-11-01T02:00:00+02:00` and `2026-11-01T00:00:00Z` are one moment), so
a date is measured by the moment it is, never by how it was written.

What can happen. A duration is measured in a unit; if the code counted calendar
days, or dropped the fraction of a second, or added the two dates instead of
subtracting them, an answer would be wrong. A set of dates is offered one at a
time; if the answer depended on the order they arrive in, the same query would
give different answers on different runs. If a missing date (null) were treated
as a date, it would be picked as the earliest.

What must never happen:
* a duration that is not the exact difference of the two moments, in the unit
  asked for, or that is not the negative of the reverse one;
* a day that is not 24 hours;
* a null date that changes the answer;
* an answer that depends on the order the dates were offered in;
* an answer that is not one of the dates offered, or that is beaten by one of
  them;
* of two equal moments written differently, an answer other than the text that
  sorts first.

Two pieces are modelled.
* The duration: the two moments are whole seconds plus nanoseconds, the code
  subtracts them exactly in nanoseconds, and divides by the nanoseconds of the
  unit. The division is modelled as the exact fraction; the code turns that
  fraction into a Float, which only rounds the last digit.
* The accumulator that keeps the earliest or latest date: it keeps the best
  date offered so far, and ignores what is not a date.

Rust owner: crates/engine/query/src/date_maths.rs `duration`,
`DurationUnit::nanoseconds`, `DateExtremum::offer`, `DateExtremum::to_json`.
-/
namespace DateMaths

/-! ## The time between two moments -/

-- A moment, as the code reads it: whole seconds since 1970 (`timestamp()`) and
-- the nanoseconds past that second (`timestamp_subsec_nanos()`). The UTC offset
-- a date was written with is in neither number, so two spellings of one moment
-- are the same pair.
structure Moment where
  -- Whole seconds since 1970, in UTC.
  secs : Int
  -- Nanoseconds past that second.
  nanos : Int

-- Nanoseconds in one second.
def perSecond : Int := 1000000000

-- The exact difference between two moments in nanoseconds, as the code works
-- it out: the seconds apart times a billion, plus the nanoseconds apart.
def total (a b : Moment) : Int :=
  -- `(to.secs - from.secs) * 1_000_000_000 + (to.nanos - from.nanos)`.
  (b.secs - a.secs) * perSecond + (b.nanos - a.nanos)

-- A moment as one count of nanoseconds since 1970.
def count (m : Moment) : Int :=
  -- Seconds times a billion, plus the nanoseconds.
  m.secs * perSecond + m.nanos

-- Promise: the total is exactly the later count minus the earlier one, so the
-- split into seconds and nanoseconds loses nothing, and fractions of a second
-- count.
theorem total_is_difference (a b : Moment) : total a b = count b - count a := by
  -- Both sides are sums of the same four numbers.
  simp only [total, count, perSecond]
  -- Plain arithmetic finishes it.
  omega

-- Promise: swapping `from` and `to` negates the total.
theorem swap_negates (a b : Moment) : total b a = - total a b := by
  -- Each side is a difference of counts; one is the negative of the other.
  rw [total_is_difference, total_is_difference]
  -- Plain arithmetic finishes it.
  omega

-- Promise: a moment is no time away from itself.
theorem same_moment_is_zero (a : Moment) : total a a = 0 := by
  -- A moment minus itself is nothing.
  rw [total_is_difference]
  -- Plain arithmetic finishes it.
  omega

-- Promise: the time from `a` to `b` and from `b` to `c` adds up to the time from
-- `a` to `c`.
theorem totals_add (a b c : Moment) : total a b + total b c = total a c := by
  -- Write all three as differences of counts.
  rw [total_is_difference, total_is_difference, total_is_difference]
  -- The middle count cancels.
  omega

-- Promise: two moments exactly one day of seconds apart are 86400 billion
-- nanoseconds apart, however the nanoseconds are split.
theorem a_day_of_seconds (a : Moment) :
    total a ⟨a.secs + 86400, a.nanos⟩ = 86400 * perSecond := by
  -- Unfold the difference.
  simp only [total, perSecond]
  -- The nanoseconds cancel and the seconds leave 86400 of them.
  omega

-- The unit a duration is measured in.
inductive Unit where
  -- One second.
  | seconds
  -- Sixty seconds.
  | minutes
  -- Sixty minutes.
  | hours
  -- Twenty-four hours, always: no calendar is read.
  | days

-- Seconds in one unit, as `DurationUnit::nanoseconds` writes them.
def unitSeconds : Unit → Int
  -- A second.
  | .seconds => 1
  -- Sixty seconds.
  | .minutes => 60
  -- Sixty times sixty.
  | .hours => 3600
  -- Twenty-four times sixty times sixty.
  | .days => 86400

-- Nanoseconds in one unit.
def unitNs (u : Unit) : Int :=
  -- The seconds of the unit, times a billion.
  unitSeconds u * perSecond

-- Promise: a unit is some time, never zero or negative, so dividing by it is
-- always allowed.
theorem unit_is_positive (u : Unit) : 0 < unitNs u := by
  -- Look at each of the four units.
  cases u <;> simp only [unitNs, unitSeconds, perSecond] <;> omega

-- Promise: a day is 24 hours.
theorem day_is_24_hours : unitNs .days = 24 * unitNs .hours := by
  -- Both are numbers.
  simp only [unitNs, unitSeconds, perSecond]
  -- Plain arithmetic finishes it.
  omega

-- Promise: an hour is 60 minutes.
theorem hour_is_60_minutes : unitNs .hours = 60 * unitNs .minutes := by
  -- Both are numbers.
  simp only [unitNs, unitSeconds, perSecond]
  -- Plain arithmetic finishes it.
  omega

-- Promise: a minute is 60 seconds.
theorem minute_is_60_seconds : unitNs .minutes = 60 * unitNs .seconds := by
  -- Both are numbers.
  simp only [unitNs, unitSeconds, perSecond]
  -- Plain arithmetic finishes it.
  omega

-- A duration as the exact fraction the code divides: the nanoseconds apart over
-- the nanoseconds of the unit.
structure Fraction where
  -- Nanoseconds apart.
  num : Int
  -- Nanoseconds in the unit.
  den : Int

-- `x` and `y` are the same number: cross-multiplied, as a fraction is compared.
def Fraction.same (x y : Fraction) : Prop :=
  -- `a/b = c/d` exactly when `a·d = c·b`.
  x.num * y.den = y.num * x.den

-- The duration of two dates, `none` (null) when either date is null.
def duration (a b : Option Moment) (u : Unit) : Option Fraction :=
  -- Look at both dates.
  match a, b with
  -- Both there: the exact difference over the unit.
  | some x, some y => some ⟨total x y, unitNs u⟩
  -- Either missing: null.
  | _, _ => none

-- Promise: a null date makes a null duration, never a number.
theorem null_side_is_null (a b : Option Moment) (u : Unit)
    (h : a = none ∨ b = none) : duration a b u = none := by
  -- Look at what each date is.
  rcases a with _ | x <;> rcases b with _ | y
  -- Both missing: null.
  · rfl
  -- The first missing: null.
  · rfl
  -- The second missing: null.
  · rfl
  -- Both there: then neither is missing, against the premise.
  · simp at h

-- Promise: reversing `from` and `to` gives the negative of the answer, in the
-- same unit.
theorem reversed_negates (x y : Moment) (u : Unit) :
    duration (some y) (some x) u =
      (duration (some x) (some y) u).map (fun f => ⟨- f.num, f.den⟩) := by
  -- Unfold both sides to a fraction.
  simp only [duration, Option.map]
  -- The totals are negatives of each other.
  rw [swap_negates]

-- Promise: measured in hours the answer is 24 times what it is in days, in
-- minutes 60 times what it is in hours, in seconds 60 times what it is in
-- minutes: a day is always 24 hours.
theorem units_scale (x y : Moment) :
    Fraction.same ⟨total x y, unitNs .hours⟩ ⟨24 * total x y, unitNs .days⟩ ∧
    Fraction.same ⟨total x y, unitNs .minutes⟩ ⟨60 * total x y, unitNs .hours⟩ ∧
    Fraction.same ⟨total x y, unitNs .seconds⟩ ⟨60 * total x y, unitNs .minutes⟩ := by
  -- The three unit facts, written as products.
  have hd := day_is_24_hours
  -- An hour is 60 minutes.
  have hh := hour_is_60_minutes
  -- A minute is 60 seconds.
  have hm := minute_is_60_seconds
  -- Unfold the comparison of fractions and use them.
  refine ⟨?_, ?_, ?_⟩ <;> simp only [Fraction.same]
  -- Hours against days.
  · rw [hd]; simp [Int.mul_assoc, Int.mul_left_comm]
  -- Minutes against hours.
  · rw [hh]; simp [Int.mul_assoc, Int.mul_left_comm]
  -- Seconds against minutes.
  · rw [hm]; simp [Int.mul_assoc, Int.mul_left_comm]

/-! ## The earliest or latest of many dates -/

-- How two pieces of text are ordered: as Rust orders strings, one strictly
-- before the other, never both, and any two different ones comparable.
structure TextOrder (T : Type) where
  -- `lt a b` says `a` sorts before `b`.
  lt : T → T → Bool
  -- Nothing sorts before itself.
  irrefl : ∀ a, lt a a = false
  -- Before a text that is before a third is before the third.
  trans : ∀ a b c, lt a b = true → lt b c = true → lt a c = true
  -- Two different texts: one sorts before the other.
  total : ∀ a b, a ≠ b → lt a b = true ∨ lt b a = true

-- A date offered: the moment it is (as one number) and the text it was
-- written in.
abbrev Date (T : Type) := Int × T

-- Does `new` replace `kept`? For two different moments: the earlier wins for
-- `EARLIEST`, the later for `LATEST`. For the same moment: the text that sorts
-- first wins, for both.
def beats {T : Type} (o : TextOrder T) (latest : Bool) (new kept : Date T) : Bool :=
  -- The same moment: the text decides.
  if new.1 = kept.1 then o.lt new.2 kept.2
  -- Otherwise the moment decides, in the direction asked for.
  else if latest then decide (kept.1 < new.1) else decide (new.1 < kept.1)

-- Offer one value to the accumulator that holds what it kept so far. A value
-- that is not a date (`none`: a null, or text that is no date) changes nothing.
def offer {T : Type} (o : TextOrder T) (latest : Bool)
    (kept : Option (Date T)) (item : Option (Date T)) : Option (Date T) :=
  -- Look at what is offered.
  match item with
  -- Not a date: ignored.
  | none => kept
  -- A date: compare it with what is kept.
  | some d =>
      match kept with
      -- Nothing kept yet: keep it.
      | none => some d
      -- Something kept: keep whichever wins.
      | some k => if beats o latest d k then some d else some k

-- The answer after offering every value, in order, to an empty accumulator.
def run {T : Type} (o : TextOrder T) (latest : Bool) (items : List (Option (Date T))) :
    Option (Date T) :=
  -- Offer them one by one.
  items.foldl (offer o latest) none

-- Promise: a value that is not a date changes nothing.
theorem null_ignored {T : Type} (o : TextOrder T) (latest : Bool) (kept : Option (Date T)) :
    offer o latest kept none = kept := by
  -- By definition.
  rfl

-- Promise: nothing is beaten by itself.
theorem beats_irrefl {T : Type} (o : TextOrder T) (latest : Bool) (d : Date T) :
    beats o latest d d = false := by
  -- Same moment, so the text decides, and no text sorts before itself.
  simp [beats, o.irrefl]

-- Promise: if `a` beats `b` and `b` beats `c`, then `a` beats `c`.
theorem beats_trans {T : Type} (o : TextOrder T) (latest : Bool) (a b c : Date T)
    (hab : beats o latest a b = true) (hbc : beats o latest b c = true) :
    beats o latest a c = true := by
  -- Spell out what beating means.
  unfold beats at hab hbc ⊢
  -- Look at how the three moments compare.
  by_cases h1 : a.1 = b.1 <;> by_cases h2 : b.1 = c.1
  -- All three the same moment: the texts are in order.
  · -- The outer two are then the same moment too.
    have h3 : a.1 = c.1 := by omega
    -- So every comparison is a comparison of texts.
    simp only [h1, h2, h3, if_true] at hab hbc ⊢
    -- Texts that sort in order stay in order.
    exact o.trans _ _ _ hab hbc
  -- Otherwise the moments decide, in the direction asked for.
  all_goals
    -- The same equalities, read the other way round.
    have e1 : (b.1 = a.1) ↔ (a.1 = b.1) := ⟨Eq.symm, Eq.symm⟩
    -- The second pair, the other way round.
    have e2 : (c.1 = b.1) ↔ (b.1 = c.1) := ⟨Eq.symm, Eq.symm⟩
    -- The outer pair, the other way round.
    have e3 : (c.1 = a.1) ↔ (a.1 = c.1) := ⟨Eq.symm, Eq.symm⟩
    -- Whether the outer two moments are the same.
    by_cases h3 : a.1 = c.1
    -- For each direction, plain arithmetic on the moments finishes it.
    all_goals cases latest <;> simp [h1, h2, h3, e1, e2, e3] at hab hbc ⊢ <;> omega

-- Promise: of two different dates one beats the other, so there is always a
-- single best.
theorem beats_total {T : Type} (o : TextOrder T) (latest : Bool) (a b : Date T) (h : a ≠ b) :
    beats o latest a b = true ∨ beats o latest b a = true := by
  -- Look at whether the moments are the same.
  by_cases hm : a.1 = b.1
  -- The same moment: the texts differ, so one sorts first.
  · -- Same moment and same text would be the same date.
    have hne : a.2 ≠ b.2 := by
      -- Suppose the texts were equal.
      intro ht
      -- Then the two dates would be equal, against the premise.
      exact h (Prod.ext hm ht)
    -- One of the two texts sorts first.
    rcases o.total _ _ hne with h' | h'
    -- `a` sorts first, so `a` beats `b`.
    · left; simp [beats, hm, h']
    -- `b` sorts first, so `b` beats `a`.
    · right; simp [beats, hm, h']
  -- Different moments: the later or earlier one wins, as asked.
  · cases latest <;> simp [beats, hm, Ne.symm hm] <;> omega

-- The state of the accumulator and the dates it has seen: either nothing was
-- seen and nothing is kept, or the kept date was seen and none seen beats it.
def Inv {T : Type} (o : TextOrder T) (latest : Bool) (acc : Option (Date T))
    (seen : Date T → Prop) : Prop :=
  -- Nothing kept and nothing seen, or the best seen is kept.
  (acc = none ∧ ∀ d, ¬ seen d) ∨
    -- The kept date was seen, and nothing seen beats it.
    (∃ r, acc = some r ∧ seen r ∧ ∀ d, seen d → beats o latest d r = false)

-- Seeing the same dates in another way changes nothing about the state.
theorem Inv.congr {T : Type} {o : TextOrder T} {latest : Bool} {acc : Option (Date T)}
    {s s' : Date T → Prop} (h : Inv o latest acc s) (e : ∀ d, s d ↔ s' d) :
    Inv o latest acc s' := by
  -- Rewrite the dates seen in both places.
  rcases h with ⟨ha, hn⟩ | ⟨r, ha, hr, hb⟩
  -- Nothing seen.
  · exact Or.inl ⟨ha, fun d hd => hn d ((e d).2 hd)⟩
  -- Something seen.
  · exact Or.inr ⟨r, ha, (e r).1 hr, fun d hd => hb d ((e d).2 hd)⟩

-- One offer keeps the state true: the new accumulator holds the best of what was
-- seen plus the offer.
theorem offer_inv {T : Type} (o : TextOrder T) (latest : Bool) (acc item : Option (Date T))
    (seen : Date T → Prop) (h : Inv o latest acc seen) :
    Inv o latest (offer o latest acc item) (fun d => seen d ∨ item = some d) := by
  -- Look at what is offered.
  cases item with
  -- Not a date: nothing changes.
  | none =>
      -- Offering nothing keeps the accumulator as it is.
      show Inv o latest acc _
      -- And no new date was seen.
      exact h.congr (fun d => by simp)
  -- A date `d0`.
  | some d0 =>
      -- Look at the state.
      rcases h with ⟨ha, hn⟩ | ⟨k, ha, hk, hb⟩
      -- Nothing kept: `d0` is kept, and it is the only date seen.
      · -- The accumulator was empty.
        subst ha
        -- `d0` is kept, was seen, and is checked against everything seen.
        refine Or.inr ⟨d0, by simp [offer], Or.inr rfl, ?_⟩
        -- Take any date seen.
        intro d hd
        -- It was seen before, or it is `d0`.
        rcases hd with hd | hd
        -- Seen before: there was none.
        · exact absurd hd (hn d)
        -- It is `d0` itself: nothing beats itself.
        · cases hd; exact beats_irrefl o latest _
      -- Something `k` kept.
      · -- The accumulator held `k`.
        subst ha
        -- Does `d0` beat `k`?
        by_cases hw : beats o latest d0 k = true
        -- `d0` beats it: `d0` is kept.
        · -- `d0` is kept, was seen, and is checked against everything seen.
          refine Or.inr ⟨d0, by simp [offer, hw], Or.inr rfl, ?_⟩
          -- Take any date seen.
          intro d hd
          -- It was seen before, or it is `d0`.
          rcases hd with hd | hd
          -- A date seen before: if it beat `d0`, it would beat `k` too.
          · -- Suppose it beat `d0`.
            apply Classical.byContradiction; intro hc
            -- Then it does.
            have hc' : beats o latest d d0 = true := by simpa using hc
            -- Beating `d0`, which beats `k`, it would beat `k`.
            have h1 := beats_trans o latest d d0 k hc' hw
            -- But nothing seen beats `k`.
            have h2 := hb d hd
            -- A contradiction.
            simp_all
          -- `d0` itself: nothing beats itself.
          · cases hd; exact beats_irrefl o latest _
        -- `d0` does not beat it: `k` stays.
        · -- So it is plainly false.
          have hw' : beats o latest d0 k = false := by simpa using hw
          -- `k` is kept, was seen, and is checked against everything seen.
          refine Or.inr ⟨k, by simp [offer, hw'], Or.inl hk, ?_⟩
          -- Take any date seen.
          intro d hd
          -- It was seen before, or it is `d0`.
          rcases hd with hd | hd
          -- A date seen before: nothing seen beats `k`.
          · exact hb d hd
          -- `d0`: it does not beat `k`.
          · cases hd; exact hw'

-- Offering a whole list keeps the state true.
theorem fold_inv {T : Type} (o : TextOrder T) (latest : Bool) (items : List (Option (Date T))) :
    ∀ (acc : Option (Date T)) (seen : Date T → Prop), Inv o latest acc seen →
      Inv o latest (items.foldl (offer o latest) acc) (fun d => seen d ∨ some d ∈ items) := by
  -- Go through the list.
  induction items with
  -- Nothing offered: nothing changes.
  | nil =>
      -- Take any state.
      intro acc seen h
      -- The accumulator is unchanged and nothing new was seen.
      exact h.congr (fun d => by simp)
  -- One offer, then the rest.
  | cons x xs ih =>
      -- Take any state that is true.
      intro acc seen h
      -- The state after the first offer.
      have h1 := offer_inv o latest acc x seen h
      -- The rest of the list keeps it true.
      have h2 := ih _ _ h1
      -- The dates seen are the same as written.
      refine h2.congr (fun d => ?_)
      -- Unfold membership in a list that starts with `x`.
      simp only [List.foldl, List.mem_cons]
      -- Both ways round.
      constructor
      -- From the long form to the short.
      · -- Take a date seen in the long form.
        intro hd
        -- It was seen before, or is `x`, or is in the rest.
        rcases hd with (hd | hd) | hd
        -- Seen before.
        · exact Or.inl hd
        -- It is `x`.
        · exact Or.inr (Or.inl hd.symm)
        -- In the rest.
        · exact Or.inr (Or.inr hd)
      -- From the short form to the long.
      · -- Take a date seen in the short form.
        intro hd
        -- It was seen before, or is `x`, or is in the rest.
        rcases hd with hd | hd | hd
        -- Seen before.
        · exact Or.inl (Or.inl hd)
        -- It is `x`.
        · exact Or.inl (Or.inr hd.symm)
        -- In the rest.
        · exact Or.inr hd

-- Promise: the answer is one of the dates offered, and none offered beats it;
-- for `EARLIEST` it is no later than any of them, for `LATEST` no earlier, and
-- of equal moments it is the text that sorts first.
theorem run_is_best {T : Type} (o : TextOrder T) (latest : Bool)
    (items : List (Option (Date T))) (r : Date T) (h : run o latest items = some r) :
    some r ∈ items ∧ ∀ d, some d ∈ items → beats o latest d r = false := by
  -- Start from an empty state, which is true.
  have h0 : Inv o latest none (fun _ => False) := Or.inl ⟨rfl, fun _ => id⟩
  -- Offering the list keeps it true.
  have h1 := fold_inv o latest items none _ h0
  -- The answer is what the fold produced.
  unfold run at h
  -- So the state is about `some r`.
  rw [h] at h1
  -- Read the state back.
  rcases h1 with ⟨hn, _⟩ | ⟨r', hr', hs, hb⟩
  -- A state with nothing kept cannot be `some r`.
  · simp at hn
  -- The kept date is `r`.
  · -- So `r'` is `r`.
    cases hr'
    -- `r` was offered, and nothing offered beats it.
    refine ⟨?_, fun d hd => hb d (Or.inr hd)⟩
    -- `r` was seen: before the list (nothing) or in it.
    rcases hs with hs | hs
    -- Nothing was seen before the list.
    · exact hs.elim
    -- It is in the list.
    · exact hs

-- Promise: the answer is null exactly when no date was offered.
theorem run_none_iff {T : Type} (o : TextOrder T) (latest : Bool)
    (items : List (Option (Date T))) :
    run o latest items = none ↔ ∀ d, some d ∉ items := by
  -- Two directions.
  constructor
  -- A null answer: a date offered would have made one.
  · -- Take the null answer and a date offered.
    intro h d hd
    -- Start from an empty state, which is true.
    have h0 : Inv o latest none (fun _ => False) := Or.inl ⟨rfl, fun _ => id⟩
    -- Offering the list keeps it true.
    have h1 := fold_inv o latest items none _ h0
    -- The answer is what the fold produced.
    unfold run at h
    -- So the state is about `none`.
    rw [h] at h1
    -- A state with nothing kept has seen nothing.
    rcases h1 with ⟨_, hn⟩ | ⟨r, hr, _⟩
    -- But `d` was seen.
    · exact hn d (Or.inr hd)
    -- A kept date is not `none`.
    · simp at hr
  -- No date offered: every value offered is ignored.
  · -- Take that no date was offered.
    intro h
    -- Offering only non-dates to an empty accumulator leaves it empty.
    have key : ∀ (xs : List (Option (Date T))), (∀ d, some d ∉ xs) →
        xs.foldl (offer o latest) none = none := by
      -- Go through the list.
      intro xs
      -- By induction on it.
      induction xs with
      -- Nothing offered: still empty.
      | nil => intro _; rfl
      -- A first value, then the rest.
      | cons x xs ih =>
          -- No date is in the list.
          intro hx
          -- The first value is not a date.
          have hx0 : x = none := by
            -- Look at what it is.
            cases x with
            -- Not a date.
            | none => rfl
            -- A date would be in the list, against the premise.
            | some d => exact absurd (List.mem_cons_self _ _) (hx d)
          -- So it is nothing.
          subst hx0
          -- It is ignored; the rest are not dates either.
          simp only [List.foldl, null_ignored]
          -- By the same argument for the rest.
          exact ih (fun d hd => hx d (List.mem_cons_of_mem _ hd))
    -- Apply it to the whole list.
    exact key items h

-- Promise: the answer depends only on which dates were offered, not on the
-- order they came in or how often.
theorem order_does_not_matter {T : Type} (o : TextOrder T) (latest : Bool)
    (xs ys : List (Option (Date T))) (same : ∀ d, some d ∈ xs ↔ some d ∈ ys) :
    run o latest xs = run o latest ys := by
  -- Look at the answer for the first list.
  cases hx : run o latest xs with
  -- No date in the first list, so none in the second.
  | none =>
      -- Turn it round.
      symm
      -- The second answer is null when no date is in the second list.
      rw [run_none_iff]
      -- The first answer is null: no date is in the first list.
      rw [run_none_iff] at hx
      -- The lists hold the same dates.
      exact fun d hd => hx d ((same d).2 hd)
  -- A best date `r` for the first list.
  | some r =>
      -- The second list has some answer too, since it holds `r`.
      cases hy : run o latest ys with
      -- Null: no date in the second list, but it holds `r`.
      | none =>
          -- The null answer says no date was offered.
          rw [run_none_iff] at hy
          -- But `r` was offered.
          exact absurd ((same r).1 (run_is_best o latest xs r hx).1) (hy r)
      -- Another best date `r'` for the second list.
      | some r' =>
          -- Both are best of the same dates; two different dates cannot both be.
          have bx := run_is_best o latest xs r hx
          -- The same for the second list.
          have bz := run_is_best o latest ys r' hy
          -- Suppose they differ.
          apply Classical.byContradiction; intro hne
          -- So the dates differ.
          have hne' : r ≠ r' := fun e => hne (by rw [e])
          -- Of two different dates one beats the other.
          rcases beats_total o latest r r' hne' with hb | hb
          -- `r` beats `r'`, but `r` is among the dates of the second list.
          · -- Nothing in the second list beats `r'`.
            have h3 := bz.2 r ((same r).1 bx.1)
            -- A contradiction.
            simp_all
          -- `r'` beats `r`, but `r'` is among the dates of the first list.
          · -- Nothing in the first list beats `r`.
            have h3 := bx.2 r' ((same r').2 bz.1)
            -- A contradiction.
            simp_all

-- Promise: for `EARLIEST` the answer is no later than any date offered.
theorem earliest_is_no_later {T : Type} (o : TextOrder T) (items : List (Option (Date T)))
    (r : Date T) (h : run o false items = some r) (d : Date T) (hd : some d ∈ items) :
    r.1 ≤ d.1 := by
  -- Nothing offered beats the answer.
  have hb := (run_is_best o false items r h).2 d hd
  -- Unfold what beating means.
  unfold beats at hb
  -- Look at whether the moments are the same.
  by_cases hm : d.1 = r.1
  -- The same moment: plain arithmetic.
  · omega
  -- Different moments: `d` is not earlier than `r`.
  · -- Read the comparison.
    simp [hm] at hb
    -- Plain arithmetic.
    omega

-- Promise: for `LATEST` the answer is no earlier than any date offered.
theorem latest_is_no_earlier {T : Type} (o : TextOrder T) (items : List (Option (Date T)))
    (r : Date T) (h : run o true items = some r) (d : Date T) (hd : some d ∈ items) :
    d.1 ≤ r.1 := by
  -- Nothing offered beats the answer.
  have hb := (run_is_best o true items r h).2 d hd
  -- Unfold what beating means.
  unfold beats at hb
  -- Look at whether the moments are the same.
  by_cases hm : d.1 = r.1
  -- The same moment: plain arithmetic.
  · omega
  -- Different moments: `d` is not later than `r`.
  · -- Read the comparison.
    simp [hm] at hb
    -- Plain arithmetic.
    omega

-- Promise: of two dates at the same moment, the answer's text is the one that
-- sorts first (or the very same text).
theorem equal_moments_keep_first_text {T : Type} (o : TextOrder T) (latest : Bool)
    (items : List (Option (Date T))) (r : Date T) (h : run o latest items = some r)
    (d : Date T) (hd : some d ∈ items) (hm : d.1 = r.1) :
    d.2 = r.2 ∨ o.lt r.2 d.2 = true := by
  -- Nothing offered beats the answer.
  have hb := (run_is_best o latest items r h).2 d hd
  -- At the same moment the text decides.
  simp only [beats, hm, if_true] at hb
  -- Are the texts the same?
  by_cases he : d.2 = r.2
  -- The same text.
  · exact Or.inl he
  -- Different texts: one sorts first.
  · rcases o.total _ _ he with h' | h'
    -- `d`'s text would sort first, but then `d` would beat `r`: not so.
    · rw [hb] at h'; exact absurd h' (by simp)
    -- The answer's text sorts first.
    · exact Or.inr h'

end DateMaths
