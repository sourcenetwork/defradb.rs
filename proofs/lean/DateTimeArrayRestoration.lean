-- A document writer stores timestamps as ordinary text. When the reader knows
-- the field is a datetime list, it must put the time labels back before anyone
-- renders the field or rebuilds its keys. If even one slot is bad, the original
-- value must survive unchanged, not become a mix of old and new elements.
--
-- Requirement: defra.document.datetime_array_roundtrip.
-- Native Testo: mutation::add::field_kinds::typed_nillable_arrays::an_unrelated_update_preserves_stored_datetime_arrays
-- Its req_test tag is in tools/integration-test/tests/testo/mutation/add/field_kinds/typed_nillable_arrays.rs.
-- Rust anchors (paths relative to the repository root):
-- crates/building-blocks/document/src/encoding.rs: retype_stored_value,
-- normal_value_to_json, format_time_rfc3339_nano; encoding_cbor.rs:
-- normal_value_to_cbor and cbor_to_normal_value; document.rs: Document::load,
-- Document::from_cbor, Document::to_map. crates/building-blocks/crdt/src/stored.rs:
-- document_from_storage and materialize feed the legacy CBOR and local paths.
-- crates/engine/query/src/json_convert.rs: normal_value_to_json uses the same
-- datetime formatting and null handling for query results.
-- crates/database/db/src/definition/migration/reindex/page.rs: ReindexPage::walk;
-- crates/database/db/src/index/manager/value_extraction.rs: IndexManager::
-- expand_value_for_indexing and encode_index_key.
-- Regressions: crates/building-blocks/document/tests/integration/datetime_array_tests.rs
-- (a_stored_datetime_array_loads_as_times, a_stored_empty_json_array_loads_as_an_empty_time_array,
-- a_stored_null_element_json_array_loads_as_nillable_times, a_non_rfc3339_element_keeps_the_stored_array,
-- a_retyped_time_array_renders_its_shortest_fraction); crates/database/db/tests/
-- collection/validation.rs (stored_datetime_arrays_require_every_non_null_element_to_parse),
-- write/update.rs (updating_an_unrelated_field_preserves_stored_datetime_arrays),
-- and read/index_string_timestamp.rs (an_element_of_rfc3339_text_uses_the_datetime_array_index,
-- a_rebuilt_datetime_array_index_matches_the_live_one).
-- Text and timestamp labels are abstract. The live round trip assumes printing
-- then parsing a timestamp returns the same label. It does not prove the parser,
-- timestamp formatting rules, CBOR bytes, key bytes, query operators, or IO.

namespace DateTimeArrayRestoration -- Keep this proof's names local.

inductive Kind where -- Only the declared datetime array kinds opt in.
  | strict -- [DateTime!] permits time elements only.
  | nullable -- [DateTime] permits null elements too.
  | other -- This field gets no datetime coercion.

inductive Cell (Text : Type) where -- A possible slot in a JSON array.
  | text (value : Text) -- Parsing may still fail.
  | nil -- A null slot survives in a nullable list.
  | foreign (payload : Nat) -- A stand-in for any other JSON value.

inductive Stored (Text : Type) where -- Remember the tag as well as the exact slots.
  | strings (items : List Text) -- A string-only array from the decoder.
  | nullableStrings (items : List (Option Text)) -- Text-first, with possible nulls.
  | json (items : List (Cell Text)) -- The generic array used for empty and other shapes.
  | wholeNil -- A null field is not an empty array or a null element.
  | opaque (payload : Nat) -- All other representations, opaque to datetime retyping.

inductive Loaded (Text Stamp : Type) where -- The store loader publishes just one value.
  | original (value : Stored Text) -- Keep the exact old tag and payload.
  | times (items : List Stamp) -- All slots are typed timestamps.
  | nullableTimes (items : List (Option Stamp)) -- Timestamp slots and explicit nulls.

-- Read left to right; do not return a list unless every conversion succeeds.
def collect (f : α → Option β) : List α → Option (List β)
  | [] => some [] -- An empty list succeeds without parsing anything.
  | x :: xs => do -- Both this slot and the rest have to succeed.
    let y ← f x -- A bad slot aborts the entire result.
    let ys ← collect f xs -- A later failure aborts even after a good slot.
    pure (y :: ys) -- Keep this item before the remaining ones.

-- Collecting a list succeeds with exactly its successful slot results in order.
theorem collect_matches (f : α → Option β) (xs : List α) (ys : List β) :
    collect f xs = some ys ↔ xs.map f = ys.map some := by -- Each output slot matches one input slot.
  induction xs generalizing ys with -- Prove the empty and nonempty list cases.
  | nil => cases ys <;> simp [collect] -- Only empty gives back empty.
  | cons x xs ih => -- Use the same promise on the remaining slots.
    cases hx : f x <;> cases ht : collect f xs <;> cases ys <;>
      simp_all [collect] -- Failure cannot equal a full list of successes.

-- A bad slot anywhere in the original list prevents collecting even a prefix.
theorem collect_rejects (f : α → Option β) (xs : List α)
    (bad : ∃ x ∈ xs, f x = none) : collect f xs = none := by -- At least one slot fails.
  induction xs with -- Find the failing head or pass the witness to the tail.
  | nil => simp at bad -- An empty list cannot contain the witness.
  | cons x xs ih => -- Inspect which slot failed.
    obtain ⟨b, hb, failed⟩ := bad -- Name the failing input.
    rcases List.mem_cons.mp hb with rfl | later -- Is it the first input?
    · simp [collect, failed] -- A failed head ends the attempt immediately.
    · have tailBad := ih ⟨b, later, failed⟩ -- Failure after the head is still failure.
      cases hx : f x <;> simp [collect, hx, tailBad] -- Neither head outcome publishes a list.

-- Translate a nullable text slot without confusing null with a parse error.
def optionalTime (parse : Text → Option Stamp) : Option Text → Option (Option Stamp)
  | none => some none -- Successful conversion of a null slot.
  | some text => (parse text).map some -- Failed text stays a failed conversion.

-- A nullable JSON slot must be text or null before it can be converted.
def jsonTime (parse : Text → Option Stamp) : Cell Text → Option (Option Stamp)
  | .text text => optionalTime parse (some text) -- The parser decides whether the text is valid.
  | .nil => some none -- Keep the null slot.
  | .foreign _ => none -- A non-text, non-null value invalidates the list.

-- This is the datetime portion of retype_stored_value; other kinds' own rules are out of scope.
def restore (parse : Text → Option Stamp) (kind : Kind) (raw : Stored Text) : Loaded Text Stamp :=
  let keep := Loaded.original raw -- Any unrecognized shape or failure returns this whole value.
  match kind, raw with -- Use both schema and the tag from the decoder.
  | .other, _ => keep -- Do not apply datetime rules to a different kind.
  | _, .strings xs => ((collect parse xs).map Loaded.times).getD keep -- Both kinds accept valid text lists.
  | _, .json [] => .times [] -- Empty JSON gets the plain time-array tag for either kind.
  | .nullable, .nullableStrings xs => -- Nullable text arrays require nullable declarations.
      ((collect (optionalTime parse) xs).map Loaded.nullableTimes).getD keep -- Publish only on full success.
  | .nullable, .json (x :: xs) => -- This remaining JSON list is nonempty.
      ((collect (jsonTime parse) (x :: xs)).map Loaded.nullableTimes).getD keep -- Check shape and parse result.
  | _, _ => keep -- This includes strict lists with nullable tags and whole-field null.

-- All-time input with known per-slot parse results restores those results in the same order.
theorem strings_in_order (parse : Text → Option Stamp) (xs : List Text) (ys : List Stamp)
    (slots : xs.map parse = ys.map some) : -- The promised result records every slot.
    restore parse .strict (.strings xs) = .times ys ∧
    restore parse .nullable (.strings xs) = .times ys := by -- Both declarations accept it.
  have ok := (collect_matches parse xs ys).mpr slots -- All elements succeed together.
  simp [restore, ok] -- Select the time-array result in both cases.

-- Nullable text lists retain the successful timestamp or null at each position.
theorem nullable_strings_in_order (parse : Text → Option Stamp)
    (xs : List (Option Text)) (ys : List (Option Stamp))
    (slots : xs.map (optionalTime parse) = ys.map some) : -- Null is a successful slot when allowed.
    restore parse .nullable (.nullableStrings xs) = .nullableTimes ys := by
  simp [restore, (collect_matches _ _ _).mpr slots] -- Choose the complete nullable time list.

-- A nonempty nullable JSON list retains the successful timestamp or null at each position.
theorem json_in_order (parse : Text → Option Stamp) (x : Cell Text) (xs : List (Cell Text))
    (ys : List (Option Stamp)) (slots : (x :: xs).map (jsonTime parse) = ys.map some) :
    restore parse .nullable (.json (x :: xs)) = .nullableTimes ys := by -- Head and tail keep their places.
  simp [restore, (collect_matches _ _ _).mpr slots] -- Publish the whole parsed list.

-- Both declarations restore empty JSON as an empty plain time list, never as null.
theorem empty_is_time_array (parse : Text → Option Stamp) :
    restore parse .strict (.json []) = .times [] ∧ restore parse .nullable (.json []) = .times [] := by
  exact ⟨rfl, rfl⟩ -- The empty case is decided before parsing.

-- A wrong kind, a strict list with a nullable shape, or a whole null field keeps the exact stored value.
theorem skipped_shapes_stay_raw (parse : Text → Option Stamp) (raw : Stored Text)
    (xs : List (Option Text)) (x : Cell Text) (tail : List (Cell Text)) (kind : Kind) :
    restore parse .other raw = .original raw ∧ -- Wrong schema kind.
    restore parse .strict (.nullableStrings xs) = .original (.nullableStrings xs) ∧ -- Strict text-list gate.
    restore parse .strict (.json (x :: tail)) = .original (.json (x :: tail)) ∧ -- Strict JSON gate.
    restore parse kind .wholeNil = .original .wholeNil := by -- Null is not an empty list.
  cases kind <;> cases raw <;> simp [restore] -- Each branch returns the original tag and payload.
  all_goals rename_i items; cases items <;> rfl -- Neither JSON list shape changes under the wrong kind.

-- A failing slot in any candidate list leaves its exact representation, including successfully parsed neighbors.
theorem bad_slot_keeps_value (parse : Text → Option Stamp)
    (texts : List Text) (nullable : List (Option Text)) (x : Cell Text) (xs : List (Cell Text)) :
    ((∃ t ∈ texts, parse t = none) → -- One bad text in an all-text array.
      restore parse .strict (.strings texts) = .original (.strings texts) ∧
      restore parse .nullable (.strings texts) = .original (.strings texts)) ∧
    ((∃ t ∈ nullable, optionalTime parse t = none) → -- One bad text in a nullable text array.
      restore parse .nullable (.nullableStrings nullable) = .original (.nullableStrings nullable)) ∧
    ((∃ t ∈ x :: xs, jsonTime parse t = none) → -- One bad text or foreign value in generic JSON.
      restore parse .nullable (.json (x :: xs)) = .original (.json (x :: xs))) := by
  refine ⟨?_, ?_, ?_⟩ -- Prove rejection for all three storage tags.
  · intro bad -- Use the same failed collection for both date kinds.
    simp [restore, collect_rejects parse texts bad] -- Both candidates fall back to the original string list.
  · intro bad -- The null-preserving parser still rejects bad text.
    simp [restore, collect_rejects (optionalTime parse) nullable bad] -- Restore no part of the nullable strings.
  · intro bad -- The JSON parser also rejects a foreign JSON value.
    simp [restore, collect_rejects (jsonTime parse) _ bad] -- Keep the original JSON tag and payload.

-- If every printed slot parses back, collecting all of them also parses back in order.
theorem collect_printed (parse : Text → Option Stamp) (print : α → Text)
    (recover : α → Stamp) (roundtrip : ∀ t, parse (print t) = some (recover t)) (xs : List α) :
    collect parse (xs.map print) = some (xs.map recover) := by -- This works for times and nullable slots.
  induction xs with -- Check each slot without changing its neighbors.
  | nil => rfl -- There are no conversions to perform.
  | cons x xs ih => simp [collect, roundtrip, ih] -- Restore the first slot ahead of the restored tail.

-- Abstract just the storage tags of a valid live write, leaving CBOR bytes to the Rust tests.
def storeStrict (print : Stamp → Text) : List Stamp → Stored Text
  | [] => .json [] -- Empty CBOR has no first element to infer from.
  | x :: xs => .strings ((x :: xs).map print) -- With no nulls, the decoder sees an all-text list.

-- Write a nullable slot as text or JSON null.
def jsonCell (print : Stamp → Text) : Option Stamp → Cell Text
  | none => .nil -- Leave a null on disk.
  | some t => .text (print t) -- Store a timestamp as ordinary text.

def storeNullable (print : Stamp → Text) : List (Option Stamp) → Stored Text
  | [] => .json [] -- Empty arrays share the same untyped storage shape.
  | none :: xs => .json ((none :: xs).map (jsonCell print)) -- Null first uses JSON.
  | some x :: xs => -- First text lets the decoder recognize a text array.
      match collect id (some x :: xs) with -- Classify by null presence, unaffected by printing.
      | some times => .strings (times.map print) -- No nulls: choose the plain string tag.
      | none => .nullableStrings ((some x :: xs).map (Option.map print)) -- A later null needs the nullable tag.

-- Once restored, expose the slots used by both JSON rendering and index expansion.
def typedSlots : Loaded Text Stamp → Option (List (Option Stamp))
  | .original _ => none -- No claim about rendering/indexing wrong or malformed inputs.
  | .times xs => some (xs.map some) -- Every slot is a timestamp.
  | .nullableTimes xs => some xs -- Keep nulls at their original positions.

-- A valid strict write restores exactly its timestamp slots after storage and load.
theorem strict_roundtrip (parse : Text → Option Stamp) (print : Stamp → Text)
    (parse_print : ∀ t, parse (print t) = some t) (xs : List Stamp) :
    typedSlots (restore parse .strict (storeStrict print xs)) = some (xs.map some) := by
  cases xs with -- The empty and all-text storage cases use different tags.
  | nil => rfl -- Empty becomes a typed list without any slots.
  | cons x xs => -- A nonempty list is decoded as plain strings.
    have ok : collect parse ((x :: xs).map print) = some (x :: xs) := by -- The text carries all times.
      simpa using (collect_printed parse print id parse_print (x :: xs)) -- Each printed slot parses back.
    simp only [storeStrict, restore, ok, Option.map, Option.getD, typedSlots] -- Publish the complete list.

-- A valid nullable write restores exactly its timestamp and null slots after storage and load.
theorem nullable_roundtrip (parse : Text → Option Stamp) (print : Stamp → Text)
    (parse_print : ∀ t, parse (print t) = some t) (xs : List (Option Stamp)) :
    typedSlots (restore parse .nullable (storeNullable print xs)) = some xs := by
  have plain (ts : List Stamp) : collect parse (ts.map print) = some ts := by -- All slots contained timestamps.
    simpa using (collect_printed parse print id parse_print ts) -- Parse each printed label back unchanged.
  have nullable (ts : List (Option Stamp)) :
      collect (optionalTime parse) (ts.map (Option.map print)) = some ts := by -- Keep nulls in text-tagged lists.
    simpa using (collect_printed (optionalTime parse) (Option.map print) id
      (fun t => by cases t <;> simp [optionalTime, parse_print]) ts) -- Both null and timestamps round trip.
  have json (ts : List (Option Stamp)) :
      collect (jsonTime parse) (ts.map (jsonCell print)) = some ts := by -- Parse back generic JSON slots.
    simpa using (collect_printed (jsonTime parse) (jsonCell print) id
      (fun t => by cases t <;> simp [jsonCell, jsonTime, optionalTime, parse_print]) ts) -- Same slots after JSON decoding.
  cases xs with -- Empty, null-first and text-first take different routes.
  | nil => rfl -- Empty takes the plain time tag but has the same slots.
  | cons h ts => -- The first slot decides which decoder branch applies.
    cases h with -- Consider the null and timestamp cases.
    | none => -- Null first is generic JSON and each slot can be recovered.
      have ok := json (none :: ts) -- Keep that null and the rest.
      change collect (jsonTime parse) (.nil :: ts.map (jsonCell print)) = some (none :: ts) at ok -- Decode the head.
      change typedSlots (restore parse .nullable (.json (.nil :: ts.map (jsonCell print)))) = some (none :: ts)
      simp only [restore, ok, Option.map, Option.getD, typedSlots] -- Publish the entire list.
    | some x => -- Text first might still have a later null.
      cases seen : collect id (some x :: ts) with -- Separate nullable and plain text tags.
      | none => -- A later null makes the text array nullable.
        simp only [storeNullable, seen, restore, nullable, Option.map, Option.getD, typedSlots] -- Restore as nullable times.
      | some times => -- All slots were timestamps, so the plain tag is correct.
        have slots := (collect_matches id (some x :: ts) times).mp seen -- Show no slots were lost by classification.
        have same : some x :: ts = times.map some := by simpa using slots -- The plain result still has exactly these slots.
        simp only [storeNullable, seen, restore, plain, Option.map, Option.getD, typedSlots] -- Restore as times.
        rw [same] -- Compare its slots with the original nullable input.

inductive Key (Stamp : Type) where -- The ordinary per-field index component has a type tag.
  | nil -- The null component used for null slots and for empty arrays.
  | time (value : Stamp) -- A datetime component is not a text component.
  deriving BEq -- Deduplicate like index array expansion does.

-- Expand one field into typed key components before adding fixed index/document context.
def keys [BEq Stamp] : List (Option Stamp) → List (Key Stamp)
  | [] => [.nil] -- An empty array still has a null index component.
  | x :: xs => ((x :: xs).map fun t => (t.map Key.time).getD .nil).eraseDups -- Equal components need only one entry.

-- The loaded value from a valid strict write renders and indexes just like the live value.
theorem strict_render_and_key_identity [BEq Stamp] (parse : Text → Option Stamp)
    (print : Stamp → Text) (parse_print : ∀ t, parse (print t) = some t) (times : List Stamp) :
    let live := times.map some -- A strict list has no null slot.
    let loaded := typedSlots (restore parse .strict (storeStrict print times)) -- Restore from storage first.
    loaded.map (List.map (Option.map print)) = some (live.map (Option.map print)) ∧ -- Same JSON slots.
    loaded.map keys = some (keys live) := by -- Same typed time and null key components.
  simp [strict_roundtrip parse print parse_print times] -- Replace the restored slots with the live ones.

-- The loaded value from a valid nullable write also renders and indexes just like the live value.
theorem nullable_render_and_key_identity [BEq Stamp] (parse : Text → Option Stamp)
    (print : Stamp → Text) (parse_print : ∀ t, parse (print t) = some t) (live : List (Option Stamp)) :
    let loaded := typedSlots (restore parse .nullable (storeNullable print live)) -- Restore from storage first.
    loaded.map (List.map (Option.map print)) = some (live.map (Option.map print)) ∧ -- Preserve text and null slots.
    loaded.map keys = some (keys live) := by -- Preserve typed keys, including the null component.
  simp [nullable_roundtrip parse print parse_print live] -- The observer inputs are identical.

end DateTimeArrayRestoration -- End the scoped proof.
