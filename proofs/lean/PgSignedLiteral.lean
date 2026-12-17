-- The SQL bridge reads signs through casts. A numeric plus changes no
-- comparison, list entry or range bound, and a text column casts the
-- unsigned number, so `+42` stores `42`. A signed non-number must fail,
-- even if two signs cancel or a write would otherwise accept the literal.
-- Rust: crates/database/pg-compat/src/bridge/expr.rs
-- typed_graphql_value, translate_binary_op and translate_where.
namespace PgSignedLiteral -- Keep these SQL rules together.

inductive Op where -- The wrappers around a literal, outermost first.
  | plus -- No change to the numeric value.
  | minus -- Reverse the numeric sign.
  | cast -- Look inside for the literal.

inductive Kind where -- The destination column decides whether quoted text can coerce.
  | numeric -- Parse quoted numeric text and apply the sign to it.
  | text -- Keep quoted text as text; a numeric token becomes quoted text.
  | other -- Boolean or untyped destination; a numeric token stays numeric.

inductive Literal where -- Keep the original spelling, not a rounded number.
  | number (digits : String) -- An unquoted unsigned numeric token.
  | quotedNumber (digits : String) -- Quoted text that parses as a number.
  | other (rendered : String) -- A nonnumeric string, boolean or null in GraphQL form.

structure Signs where -- The information needed after reading every wrapper.
  negative : Bool -- Whether an odd number of minuses occurred.
  hasSign : Bool -- Even two minuses require a number or a numeric destination.

def signs : List Op → Signs -- Combine the effects of all the wrappers.
  | [] => ⟨false, false⟩ -- No sign so far.
  | .cast :: ops => signs ops -- A cast hides no signs.
  | .plus :: ops => { signs ops with hasSign := true } -- The plus leaves the value unchanged.
  | .minus :: ops => { signs ops with negative := !(signs ops).negative, hasSign := true } -- Flip once.

def numberValue (s : Signs) (n : String) : String := -- Only an odd number of minuses shows.
  if s.negative then "-" ++ n else n

def render (kind : Kind) (ops : List Op) : Literal → Option String -- Failure means no usable operand.
  | .other s => if (signs ops).hasSign then none else some s -- Never strip a sign from a non-number.
  | .number n => -- Format once without parsing the digits.
    match kind with
    | .text => some ("\"" ++ numberValue (signs ops) n ++ "\"") -- A typed text write quotes the number.
    | _ => some (numberValue (signs ops) n) -- Predicates and numeric writes keep it bare.
  | .quotedNumber n => -- Quoted numeric text depends on its destination.
    match kind with
    | .numeric => some (numberValue (signs ops) n) -- Coerce, then apply the sign to the number.
    | _ => if (signs ops).hasSign then none else some ("\"" ++ n ++ "\"") -- Signed text outside a numeric column fails.

-- A leading plus leaves any numeric operand unchanged, even under more signs.
theorem plus_preserves (kind : Kind) (ops : List Op) (n : String) : -- Allow every destination and inner wrapper list.
    render kind (.plus :: ops) (.number n) = render kind ops (.number n) := by -- Predicates and writes share this.
  cases kind <;> simp [render, numberValue, signs] -- Only the unused hasSign flag changes.

-- An outer minus reverses the sign without changing the digits.
theorem minus_negates (ops : List Op) (n : String) : -- Try either original sign.
    render .numeric (.minus :: ops) (.number n) = some (if (signs ops).negative then n else "-" ++ n) := by -- Flip once.
  cases h : (signs ops).negative <;> simp [render, numberValue, signs, h] -- Two minuses cancel; one remains visible.

-- A cast around any signed or unsigned value preserves success and refusal alike.
theorem cast_preserves (kind : Kind) (ops : List Op) (v : Literal) : -- Try every destination and literal kind.
    render kind (.cast :: ops) v = render kind ops v := by -- Look through the cast.
  cases kind <;> cases v <;> rfl -- Every branch sees the same signs.

-- No additional signs, casts or field hints can make a signed non-number valid.
theorem reject_non_number (kind : Kind) (ops : List Op) (s : String) : -- Pick any non-number.
    render kind (.plus :: ops) (.other s) = none ∧ render kind (.minus :: ops) (.other s) = none := by -- Either sign fails.
  simp [render, signs] -- Both signs set the flag checked on non-numbers.

-- A text column casts the numeric value after the sign applies, so an explicit plus drops.
theorem text_plus (n : String) : -- No leading plus in the stored text.
    render .text [.plus] (.number n) = some ("\"" ++ n ++ "\"") := by -- Same digits, quoted without a sign.
  simp [render, numberValue, signs] -- A single plus changes neither the sign nor the digits.

-- A quoted numeric string coerces only for a numeric destination; the sign applies there too.
theorem quoted_number_plus (ops : List Op) (n : String) : -- Try any surrounding wrappers.
    render .numeric (.plus :: ops) (.quotedNumber n) = render .numeric ops (.quotedNumber n) := by -- Explicit plus changes no value.
  simp [render, numberValue, signs] -- Only hasSign changes and it is unused for a numeric destination.

-- The same signed quoted string still fails for text or another nonnumeric destination.
theorem signed_quoted_text (ops : List Op) (n : String) : -- Try either sign outside a numeric column.
    render .text (.plus :: ops) (.quotedNumber n) = none ∧
    render .other (.minus :: ops) (.quotedNumber n) = none := by -- Never strip a sign from text.
  simp [render, signs] -- Both signs are refused before rendering.

abbrev Operand := List Op × Literal -- One wrapped value from a predicate.
def predicate : List Operand → Option (List String) -- One comparison, both bounds or the entire IN list.
  | [] => some [] -- No further operands to check.
  | x :: xs => (render .numeric x.1 x.2).bind fun s => (predicate xs).map (s :: ·) -- Preserve order and propagate errors.

-- Adding a plus at any numeric position preserves the whole predicate, including errors elsewhere.
theorem predicate_preserves (xs ys : List Operand) (ops : List Op) (n : String) : -- Pick any surrounding operands.
    predicate (xs ++ ((.plus :: ops, .number n) :: ys)) = -- Add a plus at the chosen position.
    predicate (xs ++ ((ops, .number n) :: ys)) := by -- Compare with the original.
  induction xs with -- Work through the operands before the chosen one.
  | nil => simp only [List.nil_append, predicate, plus_preserves .numeric] -- At this position only the number matters.
  | cons x xs ih => simp only [List.cons_append, predicate, ih] -- Earlier entries see an unchanged tail.

-- Before the sign walk, parameter_literal in crates/database/pg-compat/src/bridge/params.rs
-- joins a bare number to the SQL prefix. Only the adjacent characters can start a comment.
def splice (left first : Char) (tail : List Char) : List Char := -- Keep the rest of the number unchanged.
  if left = '-' ∧ first = '-' then left :: ' ' :: first :: tail -- Separate the two minus tokens.
  else left :: first :: tail -- Leave every other boundary alone.

-- No choice of preceding character or numeric spelling creates a line comment at the join.
theorem no_bound_comment (left first : Char) (tail rest : List Char) : -- Allow any remaining SQL.
    splice left first tail ≠ '-' :: '-' :: rest := by -- The first two characters cannot both be minus.
  unfold splice -- Inspect the boundary guard.
  split <;> simp_all -- A space separates two minuses; otherwise at least one character differs.

-- Binding a negative number after unary minus preserves both tokens and all digits.
theorem negative_binding (digits : List Char) : -- No width or precision limit.
    splice '-' '-' digits = '-' :: ' ' :: '-' :: digits := by -- The parser sees minus, space, minus.
  simp [splice] -- Both characters satisfy the guard.

-- No other binding gains whitespace or loses any part of its spelling.
theorem other_binding (left first : Char) (tail : List Char) (h : ¬ (left = '-' ∧ first = '-')) : -- Not a comment opener.
    splice left first tail = left :: first :: tail := by -- Keep both original fragments.
  simp [splice, h] -- The guard is false.

end PgSignedLiteral -- End of the SQL conversion rules.
