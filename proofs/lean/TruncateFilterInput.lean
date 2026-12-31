/-!
A user asks the CLI to truncate a collection. Only leaving out `--filter`
calls for a DELETE with no body. Rust rejects empty text, whitespace alone,
malformed JSON and JSON null. The CLI must never send a request on failure
or drop a successful result: the HTTP client puts that value under `filter`.
This proof takes the parser's answer as given and checks the CLI's choice.

Rust: crates/entry-points/cli/src/commands/client/collection/document.rs
`execute`, `parse_truncate_filter`
Rust: crates/entry-points/cli/src/commands/client/http_client/collection.rs
`collection_truncate`
-/
namespace TruncateFilterInput -- Keep the CLI's choices and promises together.

inductive Request (α : Type) where -- A choice can carry whatever value the parser returns.
  | all | refuse | filtered (value : α) -- Ask for all documents, stop, or pass on the filter.

def choose (parse : String → Option α) : Option String → Request α -- Decide what to do with the optional flag.
  | none => .all -- The user left out the flag, so no body is needed.
  | some raw => match parse raw with -- Parse every supplied string, even one with no characters.
    | none => .refuse -- A parse error stops the command before it sends anything.
    | some value => .filtered value -- Give the HTTP client the parsed value.

-- The CLI chooses a bodyless truncate exactly when the user omits the flag.
theorem all_iff_missing (parse : String → Option α) (flag : Option String) : -- Consider any parser and flag.
    choose parse flag = .all ↔ flag = none := by -- Check both directions of the rule.
  cases flag with -- Separate omission from supplied text.
  | none => simp [choose] -- Omission selects all documents directly.
  | some raw => cases h : parse raw <;> simp [choose, h] -- Neither parser outcome selects all documents.

-- If the parser rejects supplied text, the CLI refuses the request.
theorem invalid (parse : String → Option α) (raw : String) (h : parse raw = none) : -- Assume parsing failed.
    choose parse (some raw) = .refuse := by simp [choose, h] -- That failure selects the stop branch.

-- If parsing succeeds, the CLI passes along the exact value it received.
theorem supplied (parse : String → Option α) (raw : String) (value : α) -- Name the input and its parsed value.
    (h : parse raw = some value) : choose parse (some raw) = .filtered value := by -- Expect that value in the filtered choice.
  simp [choose, h] -- Following the success branch gives the same value.

end TruncateFilterInput -- Finish the checks on the CLI's choice.
