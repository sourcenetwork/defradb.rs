-- The SQL bridge reads signs through casts. A numeric plus changes no
-- comparison, list entry or range bound. A signed non-number must fail,
-- even if two signs cancel or a write would otherwise accept the literal.
-- Rust: crates/database/pg-compat/src/bridge/expr.rs expr_to_graphql_value,
-- typed_graphql_value, translate_binary_op and translate_where.
namespace PgSignedLiteral -- Keep these SQL rules together.

inductive Op where -- The wrappers around a literal, outermost first.
  | plus -- No change to the numeric value.
  | minus -- Reverse the numeric sign.
  | cast -- Look inside for the literal.

inductive Literal where -- Keep the original spelling, not a rounded number.
  | number (digits : String) -- The unsigned token, including any decimal part.
  | other (rendered : String) -- A string, boolean or null in GraphQL form.

structure Signs where -- The information needed after reading every wrapper.
  negative : Bool -- Whether an odd number of minuses occurred.
  explicitPlus : Bool -- Whether to keep a plus in a nonnegative text field.
  hasSign : Bool -- Even two minuses require a number.

def signs : List Op → Signs -- Combine the effects of all the wrappers.
  | [] => ⟨false, false, false⟩ -- No sign so far.
  | .cast :: ops => signs ops -- A cast hides no signs.
  | .plus :: ops => { signs ops with explicitPlus := true, hasSign := true } -- Remember the plus.
  | .minus :: ops => { signs ops with negative := !(signs ops).negative, hasSign := true } -- Flip once.

def render (text : Bool) (ops : List Op) : Literal → Option String -- Failure means no usable operand.
  | .other s => if (signs ops).hasSign then none else some s -- Never strip a sign from a non-number.
  | .number n => -- Format once without parsing the digits.
    let value := if (signs ops).negative then "-" ++ n -- An odd number of minuses wins.
                 else if text && (signs ops).explicitPlus then "+" ++ n else n -- Numeric plus preserves the token.
    some (if text then "\"" ++ value ++ "\"" else value) -- Only typed text writes use quotes.

-- A leading plus leaves any numeric predicate operand unchanged, even under more signs.
theorem plus_preserves (ops : List Op) (n : String) : -- Allow every spelling and inner wrapper list.
    render false (.plus :: ops) (.number n) = render false ops (.number n) := by -- Predicates use numbers.
  rfl -- Only the two flags unused for numeric predicates changed.

-- An outer minus reverses the sign without changing the digits.
theorem minus_negates (ops : List Op) (n : String) : -- Try either original sign.
    render false (.minus :: ops) (.number n) = some (if (signs ops).negative then n else "-" ++ n) := by -- Flip once.
  cases h : (signs ops).negative <;> simp [render, signs, h] -- Two minuses cancel; one remains visible.

-- A cast around any signed or unsigned value preserves success and refusal alike.
theorem cast_preserves (text : Bool) (ops : List Op) (v : Literal) : -- Try both kinds of field.
    render text (.cast :: ops) v = render text ops v := by -- Look through the cast.
  cases v <;> rfl -- Both branches see the same signs.

-- No additional signs, casts or field hints can make a signed non-number valid.
theorem reject_non_number (text : Bool) (ops : List Op) (s : String) : -- Pick any non-number.
    render text (.plus :: ops) (.other s) = none ∧ render text (.minus :: ops) (.other s) = none := by -- Either sign fails.
  exact ⟨rfl, rfl⟩ -- Both signs set the flag checked on non-numbers.

-- An explicit plus is part of a text key, unlike the same sign in a numeric predicate.
theorem text_plus (n : String) : -- Keep the plus inside the quotes.
    render true [.plus] (.number n) = some ("\"" ++ ("+" ++ n) ++ "\"") := by -- Same digits, quoted.
  rfl -- A single plus sets the text marker without negating.

abbrev Operand := List Op × Literal -- One wrapped value from a predicate.
def predicate : List Operand → Option (List String) -- One comparison, both bounds or the entire IN list.
  | [] => some [] -- No further operands to check.
  | x :: xs => (render false x.1 x.2).bind fun s => (predicate xs).map (s :: ·) -- Preserve order and propagate errors.

-- Adding a plus at any numeric position preserves the whole predicate, including errors elsewhere.
theorem predicate_preserves (xs ys : List Operand) (ops : List Op) (n : String) : -- Pick any surrounding operands.
    predicate (xs ++ ((.plus :: ops, .number n) :: ys)) = -- Add a plus at the chosen position.
    predicate (xs ++ ((ops, .number n) :: ys)) := by -- Compare with the original.
  induction xs with -- Work through the operands before the chosen one.
  | nil => simp only [List.nil_append, predicate, plus_preserves] -- At this position only the number matters.
  | cons x xs ih => simp only [List.cons_append, predicate, ih] -- Earlier entries see an unchanged tail.

end PgSignedLiteral -- End of the SQL conversion rules.
