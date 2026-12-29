-- A reader copies the schema up to each real empty body, inserts a field,
-- and resumes copying. Quoted defaults and comments must survive byte for byte.
-- crates/engine/query/src/sdl_parse/prescan.rs: preprocess_empty_types.
namespace SdlEmptyTypes -- Keep the reader's names together.
abbrev Bytes := List UInt8 -- UTF-8, including every byte of a multi-byte character.
inductive Span where -- Split at the body boundaries found by the scanner.
  | keep (text : Bytes) -- Ordinary source, including strings and comments.
  | empty -- A real empty body, including its braces.
  deriving DecidableEq -- Allow the examples to check exact lists.

def emit (field : Bytes) : List Span → Bytes -- The field includes its surrounding braces.
  | [] => [] -- At the end there is nothing to copy.
  | .keep text :: rest => text ++ emit field rest -- Copy unchanged source verbatim.
  | .empty :: rest => field ++ emit field rest -- Replace only a real empty body.

-- Splitting a scan at any span boundary cannot change its output.
theorem split (field : Bytes) (left right : List Span) : -- Choose any field and two runs.
    emit field (left ++ right) = emit field left ++ emit field right := by -- Join before or after copying.
  induction left with -- Peel off the first span of the left run.
  | nil => rfl -- An empty run adds no bytes.
  | cons piece rest ih => -- Use the rule already proved for the remaining spans.
    cases piece <;> simp [emit, ih, List.append_assoc] -- Either kind adds a single prefix.

-- Even between two edits, an arbitrary literal retains exactly its bytes.
theorem literal_intact (field text : Bytes) (before after : List Span) : -- Allow any surrounding source.
    emit field (before ++ [.empty, .keep text, .empty] ++ after) = -- Read the full input.
      emit field before ++ field ++ text ++ field ++ emit field after := by -- Only the two bodies change.
  simp [split, emit, List.append_assoc] -- Separate the three pieces and copy each one.

-- A reader that skips real definitions would fail this adjacent-body check.
theorem adjacent (field : Bytes) (rest : List Span) : -- Two neighboring bodies precede any tail.
    emit field (.empty :: .empty :: rest) = field ++ field ++ emit field rest := by -- Both get a field.
  simp [emit, List.append_assoc] -- Unfold both insertions.
end SdlEmptyTypes -- End of the byte-copying rules.
