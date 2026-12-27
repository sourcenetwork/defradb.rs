-- SQL output labels do not identify aggregates: their complete expressions do.
-- Nulls are removed before COUNT(column), and HAVING precedes the output window.
-- Rust: crates/database/pg-compat/src/handler/having/bind.rs Binder::function.
-- Rust: crates/database/pg-compat/src/handler/having/aggregate.rs Aggregate::accumulate.
-- Rust: crates/database/pg-compat/src/handler/having/plan.rs Plan::finish.
import Lean.Elab.Tactic.Omega -- Check exact integer order without floating conversion.
namespace PgHavingExecution -- Keep these SQL laws together.
-- An expression identity includes its argument, distinct flag and filter.
structure Identity where
  function : Nat -- COUNT and SUM never share an identity merely because their arguments agree.
  argument : Nat -- A structural expression slot, not an SQL label.
  distinct : Bool -- Different distinctness means a different aggregate.
  filter : Nat -- A structural predicate slot, including the absent filter.
  deriving DecidableEq -- Complete identities can be compared exactly.
-- Different function kinds cannot bind the same expression slot.
theorem different_functions (a b : Identity) (different : a.function ≠ b.function) : a ≠ b := by
  intro same -- Suppose their complete identities were the same.
  exact different (congrArg Identity.function same) -- Equal identities have equal function kinds.
-- Binder::function keeps one slot per aggregate and reuses the slot of an equal one.
def slotOf (slots : List Identity) (wanted : Identity) : Nat :=
  slots.findIdx (fun known => decide (known = wanted)) -- The length when it is new.
-- A new aggregate gets the next slot; a known one changes nothing.
def bind (slots : List Identity) (wanted : Identity) : List Identity :=
  if wanted ∈ slots then slots else slots ++ [wanted] -- Never reorder the earlier slots.
-- The slot handed out holds exactly the aggregate the client wrote.
theorem bound_slot (slots : List Identity) (wanted : Identity) :
    (bind slots wanted)[slotOf (bind slots wanted) wanted]? = some wanted := by
  have known : wanted ∈ bind slots wanted := by -- Binding always leaves the aggregate present.
    unfold bind -- Look at both branches.
    split <;> simp_all -- It was there, or it was just appended.
  have inside : slotOf (bind slots wanted) wanted < (bind slots wanted).length := by
    exact List.findIdx_lt_length_of_exists ⟨wanted, known, by simp⟩ -- A search for a member stops in range.
  have found := List.findIdx_getElem (w := inside) -- The element it stops at passes the test.
  simp only [slotOf] at inside ⊢ -- Speak of the search itself.
  rw [List.getElem?_eq_getElem inside] -- An index in range names an element.
  simpa [slotOf] using found -- That element equals the wanted aggregate.
-- Binding another aggregate later never moves a slot already handed out.
theorem earlier_slots_stay (slots : List Identity) (wanted : Identity) (index : Nat)
    (inside : index < slots.length) : (bind slots wanted)[index]? = slots[index]? := by
  unfold bind -- Look at both branches.
  split -- Either nothing changed or one slot was appended.
  · rfl -- The list is the same.
  · exact List.getElem?_append_left inside -- Appending keeps every earlier element.
-- Plan::finish computes one value per slot and evaluates an aggregate by its slot.
def evaluate (value : Identity → Int) (slots : List Identity) (wanted : Identity) : Option Int :=
  (slots.map value)[slotOf slots wanted]? -- The label is not an input.
-- HAVING therefore tests the value of the aggregate it names, whatever else SELECT shows.
theorem having_tests_its_own_aggregate (value : Identity → Int) (slots : List Identity)
    (wanted : Identity) : evaluate value (bind slots wanted) wanted = some (value wanted) := by
  simp [evaluate, bound_slot] -- Read the bound slot.
-- A lookup by label can answer with another aggregate, which is the bug to avoid.
def byLabel (columns : List (String × Int)) (label : String) : Option Int :=
  (columns.find? (fun column => decide (column.1 = label))).map Prod.snd -- Take the first match.
-- SELECT COUNT(*) AS x, SUM(age) AS x: asking for x gives the count 3, never the sum 20.
theorem label_picks_the_wrong_column : byLabel [("x", 3), ("x", 20)] "x" = some 3 := by
  decide -- Walk the two-column list.
-- A HAVING threshold does not determine the selected aggregates' metadata.
def describe (projectedTypes : List Nat) (_threshold : Option Int) : List Nat := projectedTypes
-- Parse/Describe and Bind/Execute agree on those types for every threshold.
theorem threshold_independent_metadata (types : List Nat) (before after : Option Int) :
    describe types before = describe types after := by
  rfl -- Only SELECT types are returned, before or after the predicate is bound.
-- COUNT(column) counts present values, not null placeholders.
def count (values : List (Option Nat)) : Nat := (values.filterMap id).length
-- Adding a null cannot raise COUNT(column).
theorem null_does_not_count (values : List (Option Nat)) : count (none :: values) = count values := by
  simp [count] -- filterMap removes the absent value before counting.
-- Adding a non-null value raises the ordinary count by exactly one.
theorem present_counts (value : Nat) (values : List (Option Nat)) :
    count (some value :: values) = count values + 1 := by
  simp [count] -- The present value survives exactly once.
-- Distinctness is applied only after absent values have been removed.
def distinctCount (values : List (Option Nat)) : Nat := (values.filterMap id).eraseDups.length
-- Adding a null cannot raise COUNT(DISTINCT expression), either.
theorem null_does_not_count_distinct (values : List (Option Nat)) :
    distinctCount (none :: values) = distinctCount values := by
  simp [distinctCount] -- The absent value reaches neither deduplication nor counting.
-- A repeated non-null value contributes only one distinct result.
theorem repeated_distinct_value : distinctCount [none, some 7, some 7] = 1 := by
  decide -- Exhaust this concrete collision witness without numerical approximation.
-- A whole-valued float and an integer can carry the same exact group key.
inductive NumericKey where
  | integer (value : Int) -- The integer's exact value.
  | wholeFloat (value : Int) -- A float known to represent this integer exactly.
  deriving DecidableEq -- These are the two source representations.
-- Canonical keys discard representation, never numerical value.
def canonical : NumericKey → Int
  | .integer value => value -- Preserve an integer without a floating conversion.
  | .wholeFloat value => value -- Convert only a representable whole float.
-- DISTINCT and GROUP BY cannot split an exact integer from its whole float.
theorem numeric_key_agreement (value : Int) : canonical (.integer value) = canonical (.wholeFloat value) := by
  rfl -- Both carry the same exact integer key.
-- A kept group stores the first spelling of its key and matches others by the canonical one.
-- Rust: crates/database/pg-compat/src/handler/having/value.rs Identity.
def keep (kept : List NumericKey) (next : NumericKey) : List NumericKey :=
  if kept.any (fun known => canonical known == canonical next) then kept else kept ++ [next]
-- Reading back the first key gives the value as the row held it, so a float stays a float.
theorem first_key_keeps_its_type (key : NumericKey) : keep [] key = [key] := by
  rfl -- Nothing was kept before, so the key is stored unchanged.
-- Another spelling of the same number joins that group and does not change its key.
theorem equal_number_joins (first next : NumericKey) (same : canonical first = canonical next) :
    keep [first] next = [first] := by
  simp [keep, same] -- The two canonical keys are equal, so nothing is added.
-- A predicate has an unknown result when SQL null participates in comparison.
inductive Truth where
  | yes | no | unknown -- Unknown is not the same as true or false.
  deriving DecidableEq -- Truth tables can be checked by cases.
-- WHERE and HAVING retain only true, not unknown.
def keeps : Truth → Bool
  | .yes => true -- A true comparison retains the group.
  | _ => false -- False and unknown both discard it.
-- Negating unknown still leaves it unknown.
def negate : Truth → Truth
  | .yes => .no -- Negation reverses a known true result.
  | .no => .yes -- Negation reverses a known false result.
  | .unknown => .unknown -- Missing information is still missing.
-- An unknown comparison cannot pass HAVING even under NOT.
theorem unknown_never_passes : keeps .unknown = false ∧ keeps (negate .unknown) = false := by
  decide -- Both cases follow the explicit SQL truth table.
-- Filter first, then take the client's window.
def window (passes : Nat → Bool) (limit : Nat) (groups : List Nat) : List Nat :=
  (groups.filter passes).take limit -- A rejected group spends no output allowance.
-- A rejected first group never consumes LIMIT.
theorem rejected_prefix (passes : Nat → Bool) (limit group : Nat) (groups : List Nat)
    (rejected : passes group = false) : window passes limit (group :: groups) = window passes limit groups := by
  simp [window, rejected] -- Filtering removes it before pagination sees the list.
-- Adjacent integers above the floating exactness boundary remain distinct.
theorem exact_large_integer : (9007199254740993 : Int) > 9007199254740992 := by
  omega -- Integer comparison preserves the low bit rather than rounding it away.
-- A decimal literal is stored as the integer below it and whether anything is left over.
-- Rust: crates/database/pg-compat/src/handler/having/decimal.rs Decimal::order_of.
-- With numerator n over a positive denominator d, the literal is n / d.
def below (integer n d : Int) : Bool :=
  decide (integer < n / d) || (decide (integer = n / d) && decide (n % d ≠ 0)) -- Floor first, then the rest.
-- Comparing with the floor and the leftover is the same as comparing with the literal itself.
theorem literal_order_exact (integer n d : Int) (positive : 0 < d) :
    below integer n d = true ↔ integer * d < n := by
  have split := Int.ediv_add_emod n d -- n is the floor times d plus the leftover.
  have low := Int.emod_nonneg n (Int.ne_of_gt positive) -- The leftover is not negative.
  have high := Int.emod_lt_of_pos n positive -- It is less than one whole unit.
  simp only [below, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] -- Read the test as a statement.
  constructor -- Prove each direction on its own.
  · rintro (less | ⟨same, rest⟩) -- Below the floor, or at it with something left over.
    · have step : (integer + 1) * d ≤ (n / d) * d := -- One unit up is still at most the floor.
        Int.mul_le_mul_of_nonneg_right (by omega) (by omega)
      rw [Int.add_mul, Int.mul_comm (n / d) d] at step -- Expand both products.
      omega -- The leftover only adds.
    · rw [same, Int.mul_comm] -- The integer is the floor.
      omega -- A nonzero leftover puts the literal above it.
  · intro less -- The integer is below the literal.
    by_cases smaller : integer < n / d -- Compare it with the floor.
    · exact Or.inl smaller -- That is the first case.
    · have step : (n / d) * d ≤ integer * d := -- Otherwise the floor is at most the integer.
        Int.mul_le_mul_of_nonneg_right (by omega) (by omega)
      rw [Int.mul_comm (n / d) d] at step -- Match the shape of the split.
      have same : integer = n / d := by -- A larger integer would pass the literal.
        by_cases above : n / d < integer -- Suppose it is above the floor.
        · have more : (n / d + 1) * d ≤ integer * d := -- Then it is at least one unit above.
            Int.mul_le_mul_of_nonneg_right (by omega) (by omega)
          rw [Int.add_mul, Int.mul_comm (n / d) d] at more -- Expand the unit.
          omega -- That is past the literal, which is impossible.
        · omega -- So the two are equal.
      exact Or.inr ⟨same, by rw [same, Int.mul_comm] at less; omega⟩ -- Something must be left over.
-- LIKE after both operands are present: NOT flips a plain yes or no.
def likeTruth (negated matched : Bool) : Truth := if matched == negated then .no else .yes
-- Expression::evaluate in handler/having/expression.rs, in its order of checks.
-- `none` is an error; `some .unknown` is SQL NULL, which is not an error.
def like (pattern value : Bool) (escape : List Char) (dangling negated matched : Bool) :
    Option Truth :=
  if !pattern then some .unknown -- A missing pattern needs no escape string.
  else if escape.length > 1 then none -- pattern.rs escape_char refuses a second character.
  else if !value then some .unknown -- Missing text never reaches the matcher.
  else if dangling then none -- pattern.rs matches finds nothing after the escape.
  else some (likeTruth negated matched)
-- A missing pattern is unknown whatever else is wrong with the question.
theorem absent_pattern (v d n m : Bool) (e : List Char) :
    like false v e d n m = some .unknown := by
  rfl -- The first check decides.
-- With a pattern but no text, only a bad escape string is still an error.
theorem absent_text (e : List Char) (d n m : Bool) :
    like true false e d n m = (if e.length > 1 then none else some .unknown) := by
  simp [like] -- Neither the matcher nor NOT can change either branch.
-- A missing operand never keeps a group, with NOT or without it.
theorem absent_operand_never_passes (p v d n m : Bool) (e : List Char)
    (missing : p = false ∨ v = false) (t : Truth) (answer : like p v e d n m = some t) :
    keeps t = false := by
  -- A missing pattern answers unknown at once.
  cases p with
  | false => simp [like] at answer; subst answer; rfl
  | true =>
    -- So the text is what is missing, and the matcher is never reached.
    have absent : v = false := by simpa using missing
    subst absent
    rw [absent_text] at answer
    -- A bad escape string is an error, any other answer is unknown.
    split at answer
    · cases answer
    · cases answer; rfl
-- Reading fewer rows is safe when every row WHERE keeps is read.
theorem safe_read_filter (rows : List Nat) (read keep : Nat → Bool)
    (covers : ∀ row, keep row = true → read row = true) :
    (rows.filter read).filter keep = rows.filter keep := by
  -- Filtering twice keeps the rows that pass both, and `keep` implies `read`.
  rw [List.filter_filter]
  congr 1
  funext row
  cases kept : keep row with
  | false => simp -- WHERE rejects the row either way.
  | true => simp [covers row kept] -- The read kept it too.
-- The fetch reads _ as a plain character, so it can lose a row WHERE keeps.
theorem unsafe_read_filter :
    (([1, 2] : List Nat).filter (· == 2)).filter (· == 1) ≠ [1, 2].filter (· == 1) := by
  decide -- Row one passes WHERE but was never read.
-- An outer OFFSET skips within the inner LIMIT, even when it exhausts it.
theorem inner_limit_then_offset (groups : List Nat) (limit skip : Nat) :
    (groups.take limit).drop skip = (groups.drop skip).take (limit - skip) := by
  rw [List.drop_take] -- The remaining count saturates at zero.
-- LIMIT 0 asks for no projection, so none can fail.
theorem zero_page (rows : List Nat) (project : Nat → Option Nat) :
    (rows.take 0).map project = [] := by
  simp -- There is no row to project.
-- A timestamp is a wall-clock count of nanoseconds and a signed offset.
-- Rust: crates/database/pg-compat/src/handler/having/value.rs instant.
def instant (wall offset : Int) : Int := wall - offset -- Normalize to UTC.
-- Two spellings of the same instant give one grouping key.
theorem equal_instants (wall offset shift : Int) :
    instant (wall + shift) (offset + shift) = instant wall offset := by
  unfold instant -- Compare the two differences.
  omega -- Adding the same shift to both parts changes neither instant.
-- Instant ordering distinguishes neighboring nanoseconds.
theorem timestamp_order (wall offset : Int) :
    instant wall offset < instant (wall + 1) offset := by
  unfold instant -- Subtract the same offset.
  omega -- The second instant is one nanosecond later.
-- Rust: crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode.
-- A DISTINCT row can only be sorted by a projection of that very row.
theorem projected_order (a b : List Nat) (same : a = b) (index : Nat) :
    a[index]? = b[index]? := by
  rw [same] -- Equal output rows have equal values at each projected position.
end PgHavingExecution -- Finish the execution laws.
