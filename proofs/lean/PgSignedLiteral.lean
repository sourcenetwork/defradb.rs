-- The SQL bridge reads signs through casts. Writes, comparisons, lists and
-- range bounds all use the column type. Text keeps the spelling inside quotes,
-- but numbers must be parsed before applying an outer sign. Bad numeric text,
-- overflow and signs on non-numbers must never slip through.
-- Rust: crates/database/pg-compat/src/bridge/expr.rs
-- typed_graphql_value, translate_binary_op and translate_where.
namespace PgSignedLiteral -- Keep these SQL rules together.

inductive Op where -- The wrappers around a literal, outermost first.
  | plus -- No change to the numeric value.
  | minus -- Reverse the numeric sign.
  | cast -- Look inside for the literal.

structure FiniteFloat where -- Use the result of Rust's float conversion, not a second rounding algorithm.
  negative : Bool -- Keep the sign even for negative zero.
  magnitude : String -- The unsigned spelling from the JSON number formatter.

abbrev FloatParser := String → Option FiniteFloat -- Invalid or nonfinite inputs have no result.

inductive Kind where -- The destination column decides whether quoted text can coerce.
  | numeric -- An integer column needs a signed 64-bit value.
  | floating (parse : FloatParser) -- Both float column types use the same finite number conversion.
  | text -- Keep quoted text as text; a numeric token becomes quoted text.
  | bool -- Only unsigned, case-insensitive true and false lose their quotes.
  | other -- Without a hint, a numeric token stays numeric and quoted text stays quoted.

inductive Literal where -- Keep the original spelling until we know the column type.
  | number (digits : String) -- An unquoted unsigned numeric token.
  | quotedNumber (text : String) -- A quoted candidate, not necessarily valid numeric text.
  | other (value : Option Bool) -- A Boolean or null, never a way to bypass parsing a string.

structure Signs where -- The information needed after reading every wrapper.
  negative : Bool -- Whether an odd number of minuses occurred.
  hasSign : Bool -- Even two minuses require a number or a numeric destination.

def signs : List Op → Signs -- Combine the effects of all the wrappers.
  | [] => ⟨false, false⟩ -- No sign so far.
  | .cast :: ops => signs ops -- A cast hides no signs.
  | .plus :: ops => { signs ops with hasSign := true } -- The plus leaves the value unchanged.
  | .minus :: ops => { signs ops with negative := !(signs ops).negative, hasSign := true } -- Flip once.

def numberValue (s : Signs) (n : String) : String := -- Only an odd number of minuses shows.
  if s.negative then "-" ++ n else n -- A plus is never printed on a bare number.

def parseInteger (text : String) : Option Int := -- Read at most one sign inside the quotes, then digits only.
  match text.data with -- The sign here is part of the string, not a SQL operator.
  | '+' :: ds => (String.mk ds).toNat?.map Int.ofNat -- Parsing drops the plus and leading zeroes.
  | '-' :: ds => (String.mk ds).toNat?.map (fun n => -Int.ofNat n) -- Negate the value, not its spelling.
  | _ => text.toNat?.map Int.ofNat -- Empty input or any nondigit fails.

def fitsInteger (n : Int) : Bool := -- Lean integers are unbounded, but Rust's i64 is not.
  decide (-9223372036854775808 ≤ n ∧ n ≤ 9223372036854775807) -- The negative end has one extra value.

def signedInteger (negative : Bool) (n : Int) : Int := -- Apply all outer minuses together.
  if negative then -n else n -- An even count leaves even the smallest integer alone.

def checkedInteger (negative : Bool) (n : Int) : Option String := -- Check both parsing and negation.
  let result := signedInteger negative n -- Compute in unbounded arithmetic so we can detect overflow.
  if fitsInteger n && fitsInteger result then some (toString result) else none -- Neither step may overflow.

def render (kind : Kind) (ops : List Op) : Literal → Option String -- Failure means no usable operand.
  | .other value => -- Only Booleans and null arrive here.
    if (signs ops).hasSign then none else some ((value.map toString).getD "null") -- Neither accepts signs.
  | .number n => -- Format once without parsing the digits.
    match kind with -- The same hint applies in writes and predicates.
    | .text => some ("\"" ++ numberValue (signs ops) n ++ "\"") -- A text column quotes the number.
    | _ => some (numberValue (signs ops) n) -- Otherwise keep it bare.
  | .quotedNumber text => -- Do not assume that quoted text will parse.
    match kind with -- Only numeric and Boolean columns can remove the quotes.
    | .bool => -- Rust's ASCII comparison accepts either case without trimming.
      if (signs ops).hasSign then none else -- A sign never applies to Boolean text.
      let lower := text.toLower -- Recognize the two Boolean spellings.
      if lower == "true" || lower == "false" then some lower else some ("\"" ++ text ++ "\"") -- Preserve other text, apart from JSON escaping.
    | .numeric => (parseInteger text).bind (checkedInteger (signs ops).negative) -- Parse even with no outer sign.
    | .floating parse => (parse text).map fun f => -- Use only the finite, formatted value.
      if f.negative != (signs ops).negative then "-" ++ f.magnitude else f.magnitude -- Two negatives cancel.
    | _ => if (signs ops).hasSign then none else some ("\"" ++ text ++ "\"") -- Preserve text, apart from JSON escaping.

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

-- No additional signs, casts or field hints can make a signed Boolean or null valid.
theorem reject_non_number (kind : Kind) (ops : List Op) (s : Option Bool) : -- Pick either Boolean or null.
    render kind (.plus :: ops) (.other s) = none ∧ render kind (.minus :: ops) (.other s) = none := by -- Either sign fails.
  simp [render, signs] -- Both signs set the flag checked on non-numbers.

theorem signed_boolean_text (ops : List Op) (text : String) : -- Even cancelling signs make a Boolean operand invalid.
    render .bool (.plus :: ops) (.quotedNumber text) = none ∧ -- A plus still requires a number.
    render .bool (.minus :: ops) (.quotedNumber text) = none := by -- So does a minus.
  simp [render, signs] -- Neither sign can reach the text fallback.

example : render .bool [] (.quotedNumber "TRUE") = some "true" ∧ -- Strip quotes only from Boolean words.
    render .bool [] (.quotedNumber "FaLsE") = some "false" ∧ -- Mixed case is valid.
    render .bool [] (.quotedNumber "Alice") = some "\"Alice\"" := by decide +kernel -- Preserve the original spelling.

-- A text column casts the numeric value after the sign applies, so an explicit plus drops.
theorem text_plus (n : String) : -- No leading plus in the stored text.
    render .text [.plus] (.number n) = some ("\"" ++ n ++ "\"") := by -- Same digits, quoted without a sign.
  simp [render, numberValue, signs] -- A single plus changes neither the sign nor the digits.

-- A plus on quoted numeric input preserves both success and failure for either numeric type.
theorem quoted_number_plus (ops : List Op) (n : String) (parse : FloatParser) : -- Allow any float conversion.
    render .numeric (.plus :: ops) (.quotedNumber n) = render .numeric ops (.quotedNumber n) ∧ -- Integers keep both checks.
    render (.floating parse) (.plus :: ops) (.quotedNumber n) = render (.floating parse) ops (.quotedNumber n) := by -- Floats keep their sign.
  exact ⟨rfl, rfl⟩ -- Neither numeric conversion uses the flag that records an explicit plus.

-- A parsed integer succeeds exactly when both the input and the signed result fit, with only the result printed.
theorem quoted_integer_checked (ops : List Op) (text out : String) (n : Int) -- Allow any spelling and proposed output.
    (parsed : parseInteger text = some n) : -- Start with the mathematical value of the digits.
    render .numeric ops (.quotedNumber text) = some out ↔ -- Characterize every successful output.
    fitsInteger n = true ∧ fitsInteger (signedInteger (signs ops).negative n) = true ∧ -- Both values must fit.
    toString (signedInteger (signs ops).negative n) = out := by -- The old spelling cannot leak through.
  cases h : fitsInteger n <;> cases k : fitsInteger (signedInteger (signs ops).negative n) <;> -- Try both range checks.
    simp [render, parsed, checkedInteger, h, k] -- Only two successful checks leave an output.

-- Failed numeric conversions are refused even if the input has no outer sign.
theorem invalid_quoted_number (ops : List Op) (s : String) (parse : FloatParser) : -- Include unsigned inputs and cancelling signs.
    (parseInteger s = none → render .numeric ops (.quotedNumber s) = none) ∧ -- Invalid integer text cannot become a string.
    (parse s = none → render (.floating parse) ops (.quotedNumber s) = none) := by -- Nor can an invalid or nonfinite float.
  constructor <;> intro h <;> simp [render, h] -- Neither branch can format a missing number.

-- An outer minus flips a parsed float's sign without changing its formatted magnitude.
theorem quoted_float_negates (parse : FloatParser) (s : String) (f : FiniteFloat) -- Allow any finite value.
    (parsed : parse s = some f) : -- Use the result of parsing, not the raw string.
    render (.floating parse) [.minus] (.quotedNumber s) = -- Negate exactly once.
    some (if f.negative then f.magnitude else "-" ++ f.magnitude) := by -- Print at most one minus.
  cases h : f.negative <;> simp [render, signs, parsed, h] -- The original minus cancels or a new one appears.

-- The same signed quoted string still fails for text or another nonnumeric destination.
theorem signed_quoted_text (ops : List Op) (n : String) : -- Try either sign outside a numeric column.
    render .text (.plus :: ops) (.quotedNumber n) = none ∧ -- A plus on text is not part of the quoted spelling.
    render .other (.minus :: ops) (.quotedNumber n) = none := by -- Never strip a sign from text.
  simp [render, signs] -- Both signs are refused before rendering.

abbrev Operand := List Op × Literal -- One wrapped value from a predicate.
-- Inline SELECT and UPDATE predicates check the signed result. DELETE binds a wider JSON integer.
def predicateValue (kind : Kind) (ops : List Op) (v : Literal) : Option String := -- Check after rendering.
  (render kind ops v).bind fun text => -- Quoted integers have already passed both checks.
    match kind, parseInteger text with -- Decimal and exponent literals are not integers.
    | .numeric, some n => if fitsInteger n then some text else none -- Check the final sign.
    | _, _ => some text -- Leave every other operand alone.

theorem bare_integer_checked (ops : List Op) (digits : String) (n : Int) -- Use the signed token, not the magnitude.
    (parsed : parseInteger (numberValue (signs ops) digits) = some n) : -- The token is an integer.
    predicateValue .numeric ops (.number digits) = -- Keep the original digits exactly when the result fits.
      if fitsInteger n then some (numberValue (signs ops) digits) else none := by -- Include the minimum.
  simp [predicateValue, render, parsed] -- Rendering has already combined the signs.

def predicate (kind : Kind) : List Operand → Option (List String) -- One comparison, both bounds or the entire IN list.
  | [] => some [] -- No further operands to check.
  | x :: xs => (predicateValue kind x.1 x.2).bind fun s => (predicate kind xs).map (s :: ·) -- Carry the same hint through every operand.

-- A refusal anywhere in a predicate refuses the whole predicate for that column.
theorem predicate_rejects (kind : Kind) (xs ys : List Operand) (x : Operand) -- Pick any position.
    (bad : predicateValue kind x.1 x.2 = none) : -- This operand cannot be converted for this column.
    predicate kind (xs ++ (x :: ys)) = none := by -- It cannot be silently skipped.
  induction xs with -- Peel off earlier operands.
  | nil => simp [predicate, bad] -- The rejected operand comes first.
  | cons y xs ih => -- An earlier success cannot turn failure into success.
    simp only [List.cons_append, predicate, ih] -- The rest of the list already fails.
    cases predicateValue kind y.1 y.2 <;> rfl -- The first operand either fails too or passes the failure on.

-- Integer predicates normalize quoted spellings before applying any outer minus.
example : predicate .numeric [([], .quotedNumber "007"), ([], .quotedNumber "+42"), -- Discard leading zeroes and plus.
    ([.minus], .quotedNumber "-42"), ([.minus], .quotedNumber "007")] = -- Negate the parsed numbers.
    some ["7", "42", "42", "-7"] := by decide +kernel -- Compare the whole list in order.

-- A text predicate keeps the spelling inside quotes, unlike a plus on a numeric token.
example : predicate .text [([], .quotedNumber "3.50"), ([], .quotedNumber "+42"), ([.plus], .number "42")] = -- Mix text and a number.
    some ["\"3.50\"", "\"+42\"", "\"42\""] := by decide -- Only the outer plus disappears.

-- The float formatter's spelling reaches both range bounds, including the negated one.
example (parse : FloatParser) (h : parse "3.50" = some ⟨false, "3.5"⟩) : -- Supply Rust's finite conversion result.
    predicate (.floating parse) [([.minus], .quotedNumber "3.50"), ([], .quotedNumber "3.50")] = -- Same hint on both bounds.
    some ["-3.5", "3.5"] := by -- Neither bound reuses the trailing zero.
  simp [predicate, predicateValue, render, signs, h] -- Both operands use the parsed magnitude.

-- An unsigned invalid integer after a valid operand still fails the predicate.
example : predicate .numeric [([], .quotedNumber "007"), ([], .quotedNumber "Alice")] = none := by decide +kernel -- No text fallback.

-- Overflow before or after negation fails, but two outer minuses leave the minimum alone.
example : render .numeric [.minus] (.quotedNumber "9223372036854775808") = none ∧ -- Too large even if negation would make it fit.
    render .numeric [.minus] (.quotedNumber "-9223372036854775808") = none ∧ -- Negating the smallest value overflows.
    render .numeric [.minus, .minus] (.quotedNumber "-9223372036854775808") = some "-9223372036854775808" := by decide +kernel -- No intermediate negation.

-- Bare magnitude 2^63 needs a negative final sign; quoted positive 2^63 fails even before sign application.
example : predicate .numeric [([.minus], .number "9223372036854775808")] = some ["-9223372036854775808"] ∧ -- Minimum fits.
    predicate .numeric [([.minus, .minus], .number "9223372036854775808")] = none ∧ -- The positive result does not.
    predicate .numeric [([.minus, .minus], .quotedNumber "9223372036854775808")] = none := by decide +kernel -- Invalid input.

-- Adding a plus at any numeric position preserves the whole predicate, including errors elsewhere.
theorem predicate_preserves (kind : Kind) (xs ys : List Operand) (ops : List Op) (n : String) : -- Pick any column and surrounding operands.
    predicate kind (xs ++ ((.plus :: ops, .number n) :: ys)) = -- Add a plus at the chosen position.
    predicate kind (xs ++ ((ops, .number n) :: ys)) := by -- Compare with the original.
  induction xs with -- Work through the operands before the chosen one.
  | nil => simp only [List.nil_append, predicate, predicateValue, plus_preserves kind] -- A plus leaves the range check unchanged.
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
