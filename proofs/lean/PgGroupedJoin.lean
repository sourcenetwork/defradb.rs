-- Imagine one stack of receipts per group. A receipt may have no price.
-- COUNT(*) counts the receipts. The other counters and calculators see only prices.
-- A group with no prices must not get a made-up sum, average, minimum or maximum.
-- crates/database/pg-compat/src/handler/query_join/grouped.rs: AggregateState::add
-- and AggregateState::finish. We show all six requests side by side for one field.
-- We use exact integers and keep AVG as a fraction before conversion to FLOAT8;
-- wire rounding, numeric limits and the ordering of non-numeric types are outside this proof.
import Std -- Use Lean's list sum, minimum and maximum as independent answers.

namespace PgGroupedJoin -- Keep the receipt model separate from other proofs.

-- bridge/join.rs validate_with must check the whole unused query before ignoring it.
inductive Cte where -- Keep only the parts that affect whether a query can be skipped.
  | read -- A plain SELECT or VALUES.
  | blocked -- A write, SELECT INTO or unsupported TABLE.
  | wrapped (inner : Cte) -- Parentheses preserve the entire query.
  | both (left right : Cte) -- Set operands, or a nested query and its enclosing query.

def Cte.accepts : Cte → Bool -- Check each body as it is visited.
  | .read => true -- No effect would be lost.
  | .blocked => false -- Stop at the first refusal.
  | .wrapped q => q.accepts -- Look through the parentheses.
  | .both a b => a.accepts && b.accepts -- Neither side may hide a write.

def Cte.leaves : Cte → List Bool -- List the verdicts without any wrappers.
  | .read => [true] -- One read.
  | .blocked => [false] -- One refusal.
  | .wrapped q => q.leaves -- No new leaves.
  | .both a b => a.leaves ++ b.leaves -- Preserve every body on both sides.

-- This model assumes traversal reaches every nested body. The listener test
-- join_binding_agrees_on_describe_and_execute checks the Rust visitor's descent.
-- Given that traversal, acceptance means every leaf is allowed.
theorem cte_exact (q : Cte) : q.accepts = q.leaves.all id := by
  induction q <;> simp_all [Cte.accepts, Cte.leaves] -- Joining lists checks both halves.

-- BoundJoin::bind in handler/query_join/bind.rs checks equality before orienting ON.
inductive Kind where -- Distinguish scalar families that have different operators.
  | number | json | plain (id : Nat) -- Plain types can compare only with themselves.
  deriving DecidableEq -- Equality distinguishes different plain types.

-- A number also has equality with a JSON number; other families stay separate.
def comparable (a b : Kind) : Prop :=
  a = b ∨ (a = .number ∧ b = .json) ∨ (a = .json ∧ b = .number) -- The three legal shapes.

-- Swapping the operands for an index lookup never changes whether the join is legal.
theorem comparable_swap (a b : Kind) : comparable a b ↔ comparable b a := by
  unfold comparable -- Expand both operator checks.
  constructor <;> intro h <;> rcases h with h | ⟨x,y⟩ | ⟨x,y⟩ -- Check each direction and legal shape.
  all_goals first | exact Or.inl h.symm | exact Or.inr (Or.inl ⟨y,x⟩) | exact Or.inr (Or.inr ⟨y,x⟩) -- Reverse the evidence.

-- Key::on in grouped.rs shares a float key only when converting back recovers the JSON integer.
-- Even if two integers round to the same float, only the exact integer can match it.
theorem json_integer_match (n : Int) (rounded target : Nat) (recover : Nat → Int) -- Tickets name integral floats.
    (exact : recover target = n → rounded = target) : -- An exactly represented integer rounds to itself.
    (if recover rounded = n then some rounded else none) = some target ↔ recover target = n := by
  constructor -- Check both false matches and lost matches.
  · intro hit -- The keys matched.
    split at hit -- Was the conversion exact?
    · cases hit -- Matching tickets name the same float.
      assumption -- The guard recovered the original integer.
    · contradiction -- A withheld key cannot match.
  · intro h -- The target represents this integer exactly.
    simp [exact h, h] -- Rounding and recovering both succeed.

-- JoinRowEncoder::value in query_join.rs sends JSON strings with quotes around the escaped bytes.
-- A quoted string cannot be mistaken for a numeric token, even when their contents coincide.
theorem json_string_ne_number (escaped digits : List Char) (first : Char) (numeric : first ≠ '"') :
    ('"' :: escaped ++ ['"']) ≠ (first :: digits) := by -- A number starts with a digit or minus sign.
  simp [Ne.symm numeric] -- The first characters alone distinguish the two tokens.

structure State where -- The running totals after reading part of the stack.
  rows : Nat -- Count every receipt, even if its price is missing.
  priced : Nat -- Count only receipts with a price.
  total : Int -- Keep a running sum, starting at zero.
  low : Option Int -- There is no lowest price until one arrives.
  high : Option Int -- The same goes for the highest price.

def empty : State := ⟨0, 0, 0, none, none⟩ -- No receipts have arrived.

def add (s : State) : Option Int → State -- Offer one joined row to the calculators.
  | none => { s with rows := s.rows + 1 } -- A missing price affects only COUNT(*).
  | some x => ⟨s.rows + 1, s.priced + 1, s.total + x, -- Both counts grow and the sum gets this price.
      some (s.low.elim x (min x)), -- Keep the cheaper of the old minimum and this price.
      some (s.high.elim x (max x))⟩ -- Keep the more expensive of the two for MAX.

structure Answers where -- Compare the results by function, not by their aliases.
  star : Nat -- COUNT(*)
  count : Nat -- COUNT(price)
  sum : Option Int -- SUM(price) may be absent even when the group exists.
  avg : Option (Int × Nat) -- AVG(price) uses a numerator and a nonzero denominator.
  smallest : Option Int -- MIN(price)
  largest : Option Int -- MAX(price)

def finish (s : State) : Answers := -- Turn the calculators into SQL results.
  ⟨s.rows, s.priced, -- The two kinds of count can differ.
   if s.priced = 0 then none else some s.total, -- Distinguish a missing sum from an actual zero.
   if s.priced = 0 then none else some (s.total, s.priced), -- Never divide by zero or by the row tally.
   s.low, s.high⟩ -- Return the actual extreme values.

-- Picking the cheapest of three prices is independent of which pair we look at first.
local instance : Std.Associative (min : Int → Int → Int) := ⟨by intros; omega⟩ -- Compare the possible orders.
-- Picking the most expensive of three prices works the same way.
local instance : Std.Associative (max : Int → Int → Int) := ⟨by intros; omega⟩ -- Compare the possible orders.

-- The running state agrees with counting receipts and separately listing just the prices.
theorem fold_exact (stack : List (Option Int)) : -- Put the newest receipt at the front for induction.
    stack.foldr (fun x s => add s x) empty = -- Start at the back and process each receipt once.
      let prices := stack.filterMap id -- Drop missing prices but keep every duplicate.
      (⟨stack.length, prices.length, prices.sum, prices.min?, prices.max?⟩ : State) := by -- Ask the list for each answer.
  induction stack with -- Consider how the next receipt changes an already correct stack.
  | nil => rfl -- An empty stack has no prices, no extrema and zero totals.
  | cons x xs ih => -- Take the newest receipt off the stack.
    rw [List.foldr_cons, ih] -- Use the known totals of the older receipts.
    cases x <;> simp [add, List.min?_cons, List.max?_cons, Int.add_comm] -- A missing price disappears; a real price updates every total.

-- For any joined group, the six results match SQL applied to its non-null prices and its full row count.
theorem finish_exact (rows : List (Option Int)) : -- This time read rows in arrival order, as the handler does.
    finish (rows.foldl add empty) = -- Produce the answers after the last row.
      match (rows.filterMap id).reverse with -- Read the price list newest first, just as in the proof above.
      | [] => ⟨rows.length, 0, none, none, none, none⟩ -- Even a nonempty group can have no prices.
      | x :: xs => -- At least one price exists, so all four calculators have answers.
        let prices := x :: xs -- Keep repeated values, including prices that sum to zero.
        ⟨rows.length, prices.length, some prices.sum, some (prices.sum, prices.length), -- Use only the price count for the average.
         prices.min?, prices.max?⟩ := by -- Compare the extremes with those of the whole price list.
  rw [List.foldl_eq_foldr_reverse, fold_exact] -- Turn the arriving rows into the stack just proved correct.
  simp only [List.length_reverse rows, List.filterMap_reverse] -- Reversing changes neither which prices exist nor how many receipts there are.
  cases (rows.filterMap id).reverse <;> simp [finish] -- Split on whether there is a price to report.

-- A mean can be updated by a difference or by separate shares of the new value and old mean.
-- Clear the common denominator n + 1; these identities do not assert floating-point precision.
theorem mean_update (m x n : Int) : -- m is the old mean, x the new value, n the old count.
    m * (n + 1) + (x - m) = m * n + x ∧ -- Add one share of the difference for like signs.
    m * (n + 1) - m + x = m * n + x := by -- Subtract one old share first for opposite signs.
  simp only [Int.mul_add, Int.mul_one] -- Expand the new denominator.
  omega -- Both sides have n old shares and one new value.

-- A successful debit for group keys, calculators, distinct values or encoded rows preserves the budget.
theorem debit_exact (remaining charge : Nat) (fits : charge ≤ remaining) : -- Check before accepting more state.
    remaining - charge + charge = remaining := by -- Returning the charge restores exactly the original allowance.
  omega -- There is no subtraction past zero.

-- A failed check stops the walk before subtracting or accepting another allocation.
def spend (remaining : Nat) : List Nat → Option Nat -- The unused allowance, or a refusal.
  | [] => some remaining -- Nothing else needs space.
  | charge :: rest => -- Check the next allocation against the current allowance.
    if charge ≤ remaining then spend (remaining - charge) rest else none -- Never wrap on rejection.

-- The check at each step admits exactly those sequences whose total fits.
theorem spend_exact (charges : List Nat) (remaining : Nat) : -- Start with any finite allowance.
    spend remaining charges = -- Follow the handler's successive checked subtractions.
      if charges.sum ≤ remaining then some (remaining - charges.sum) else none := by -- Compare with one total.
  induction charges generalizing remaining with -- The allowance shrinks at each step.
  | nil => simp [spend] -- The empty sequence fits.
  | cons charge rest ih => -- Separate the first allocation from later ones.
    rw [spend, List.sum_cons] -- Expose the check and the total charge.
    split -- Decide whether the first allocation fits.
    · rw [ih] -- Apply the result to the smaller allowance.
      split <;> split <;> first | omega | congr 1 <;> omega -- Compare the two totals.
    · rw [if_neg (by omega)] -- A single excessive charge already exceeds the total budget.

-- handle_join reserves each request through collection, then releases it.
-- Only the first input's rows remain when the second request is dispatched.
theorem request_space (cap first rows second more : Nat) :
    (first ≤ cap ∧ rows ≤ cap - first ∧ second ≤ cap - rows ∧ more ≤ cap - rows - second) ↔
      max (first + rows) (rows + second + more) ≤ cap := by
  rw [Nat.max_le] -- Compare the two fetch peaks, not the sum of both requests.
  omega -- The request checks prevent truncated subtraction from admitting an oversized request.

end PgGroupedJoin -- End of the receipt model.
