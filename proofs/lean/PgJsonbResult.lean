-- A client reads a cell according to its column, not its appearance. A string
-- of digits must survive one JSON parse as a string, and a Boolean needs the
-- full JSON word. Missing and null cells have no bytes to parse at all.
-- Rust: crates/database/pg-compat/src/encode.rs encode_value
namespace PgJsonbResult -- Only the choice of text encoder is modeled here.

inductive Value where -- Carry numbers and containers whole; the codec owns their interiors.
  | text (s : String) -- A string can look exactly like a number or a Boolean.
  | flag (b : Bool) -- A JSON Boolean, not the word naming it.
  | number (digits : String) -- Keep the original numeric precision.
  | array (body : String) -- Elements can themselves contain nulls.
  | object (body : String) -- Keep the key and value pairs together.

inductive Token where -- Model JSON tokens, leaving byte escaping to the JSON library.
  | quoted (s : String) -- The content inside an escaped JSON string.
  | bare (s : String) -- An unquoted word or raw SQL text.
  | number (digits : String) -- A complete numeric token.
  | array (body : String) -- An array, including its brackets.
  | object (body : String) -- An object, including its braces.

def json : Value → Token -- Give the JSON codec the whole value, not just its contents.
  | .text s => .quoted s -- Keep the string boundary even around digits.
  | .flag b => .bare (if b then "true" else "false") -- Both words must be complete.
  | .number n => .number n -- Do not round or quote a number.
  | .array a => .array a -- Do not quote the array.
  | .object o => .object o -- Do not quote the object.

def ordinary : Value → Token -- The two SQL scalar spellings differ from JSON.
  | .text s => .bare s -- TEXT has no surrounding quotes.
  | .flag b => .bare (if b then "t" else "f") -- BOOL uses one letter.
  | v => json v -- Other token shapes are unchanged at this boundary.

inductive Input where -- Only present values can be handed to a codec.
  | missing -- The document lacks the field.
  | null -- The document has an explicit null.
  | present (v : Value) -- A non-null field.

def encode (jsonb : Bool) : Input → Option Token -- No token means a SQL NULL.
  | .missing | .null => none -- Check for absence before inspecting the column.
  | .present v => some (if jsonb then json v else ordinary v) -- Use the declared type.

def parse : Token → Option Value -- Read one JSON token, including the two old failure cases.
  | .quoted s => some (.text s) -- Even digits in quotes are always text.
  | .bare "true" => some (.flag true) -- Recognize the positive JSON word.
  | .bare "false" => some (.flag false) -- Recognize the negative JSON word.
  | .bare s => if !s.data.isEmpty && s.data.all Char.isDigit then some (.number s) else none -- Only bare digits count here.
  | .number n => some (.number n) -- Keep the complete numeric token.
  | .array a => some (.array a) -- One parse yields the array itself.
  | .object o => some (.object o) -- One parse yields the object itself.

-- Reading one JSONB cell once recovers every non-null input, including its kind.
theorem round_trip (v : Value) : (encode true (.present v)).bind parse = some v := by -- No second parse.
  cases v with -- Check every token shape, not just strings.
  | flag b => cases b <;> rfl -- Check both words separately.
  | _ => rfl -- The decoder sees the corresponding token directly.

-- Only missing fields and top-level nulls may lack a token, regardless of type.
theorem sql_null (j : Bool) (i : Input) : encode j i = none ↔ i = .missing ∨ i = .null := by -- Both directions matter.
  cases i <;> simp [encode] -- A present value always emits one token.

-- Ordinary text and Boolean fields retain their SQL spellings.
theorem native (s : String) (b : Bool) : -- Use arbitrary text and either truth value.
    encode false (.present (.text s)) = some (.bare s) ∧ -- Never add quotes to a text field.
    encode false (.present (.flag b)) = some (.bare (if b then "t" else "f")) := by -- No long words here.
  exact ⟨rfl, rfl⟩ -- Both cases take the ordinary route.

-- Using SQL spellings for JSON would change the type of digits and lose both Booleans.
theorem wrong_codec (b : Bool) : -- Check the discarded choice against a JSON client.
    parse (ordinary (.text "123")) = some (.number "123") ∧ -- Unquoted digits become a number.
    parse (ordinary (.flag b)) = none := by -- Neither abbreviation is JSON.
  cases b <;> exact ⟨rfl, rfl⟩ -- Evaluate both concrete failures.

end PgJsonbResult -- The wire tests also check the actual escaping and length prefix.
