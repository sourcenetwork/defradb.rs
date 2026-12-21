--------------------- MODULE DateTimeArrayRestoration ---------------------
\* A writer puts times on disk as text. A reader uses the field's declaration to
\* put the time labels back before rendering the document or rebuilding its keys.
\* A bad element must leave the entire value alone, including its original type.
\*
\* Requirement: defra.document.datetime_array_roundtrip.
\* Native Testo: mutation::add::field_kinds::typed_nillable_arrays::an_unrelated_update_preserves_stored_datetime_arrays
\* Its req_test tag is in tools/integration-test/tests/testo/mutation/add/field_kinds/typed_nillable_arrays.rs.
\* Rust correspondence (paths relative to the repository root):
\* crates/building-blocks/document/src/encoding_cbor.rs: normal_value_to_cbor,
\* cbor_to_normal_value; encoding.rs: retype_stored_value, normal_value_to_json,
\* format_time_rfc3339_nano; document.rs: Document::{from_cbor,load,to_map}.
\* crates/building-blocks/crdt/src/stored.rs: document_from_storage, materialize
\* (the local stored-field format and legacy CBOR both reach Document::load).
\* crates/engine/query/src/json_convert.rs: normal_value_to_json renders the
\* same time and null slots at the query boundary.
\* crates/database/db/src/definition/migration/reindex/page.rs: ReindexPage::walk
\* sends loaded rows to reindex_document; crates/database/db/src/index/manager/
\* value_extraction.rs: IndexManager::{expand_value_for_indexing,encode_index_key}.
\* Regression anchors: crates/building-blocks/document/tests/integration/datetime_array_tests.rs
\* (typed, empty, null-first, invalid and shortest-fraction render) and
\* crates/database/db/tests/{collection/validation.rs,write/update.rs,
\* read/index_string_timestamp.rs} (validation, unrelated update and rebuild lookup).
\* The live index lookup is a baseline; Testo also checks a lookup after backfill.
\*
\* This is one field, one decode/load/observe sequence, and at most three slots.
\* Time labels stand for parse results, not an RFC3339 grammar or a clock. Keys
\* stand for typed index components with the document and index context fixed;
\* this does not model bytes, migrations, query planning or disk scheduling.

EXTENDS Naturals, Sequences \* Count positions and keep lists in order.
CONSTANT Fault             \* A single named bug, or "None" for the real guards.
VARIABLES kind, stored, loaded, rendered, rebuilt, phase \* One field at each step.
vars == <<kind, stored, loaded, rendered, rebuilt, phase>> \* What a step can change.

Canonical == {"a", "b"}                  \* Two distinguishable printed times.
Text == Canonical \cup {"alias-a", "bad"}  \* One alternate spelling and one bad string.
Cells == Text \cup {"nil", "foreign"}      \* A slot can also hold null or a non-string.
Kinds == {"strict", "nullable", "other", "missing"} \* Two datetime kinds and two non-matches.
Positions(s) == 1..Len(s)                \* All the places in this list, including none for empty.
Map(s, f(_)) == [i \in Positions(s) |-> f(s[i])] \* Replace elements without moving slots.
Value(tag, items) == [tag |-> tag, items |-> items] \* Remember the NormalValue tag, not just its contents.

\* The decoder doesn't know the schema and decides the initial tag from the slots.
Decode(s) ==
  IF Len(s) = 0 THEN Value("json", s)                  \* Empty has no first element to infer from.
  ELSE IF \A i \in Positions(s): s[i] \in Text THEN Value("strings", s) \* All text.
  ELSE IF s[1] \in Text /\ \A i \in Positions(s): s[i] \in Text \cup {"nil"} \* Text first, only text or null.
       THEN Value("nullableStrings", s)                \* A text-first list may contain nulls.
       ELSE Value("json", s)                           \* Null-first or heterogeneous arrays here.

\* Direct loads can also supply a JSON array or a value outside the candidate tags.
Inputs ==
  LET lists == UNION {[1..n -> Cells] : n \in 0..3} IN  \* Include repeats and failures at every position.
    {Decode(s) : s \in lists} \cup {Value("json", s) : s \in lists} \* Either schema-blind decode or direct JSON load.
    \cup {Value("opaque", <<"foreign">>), Value("wholeNil", <<>>)} \* Not empty arrays.

\* Look up an abstract parse result. Bad text and foreign values do not parse.
Parsed(x) == CASE x \in {"a", "alias-a"} -> "A"         \* Two texts can spell the same time.
               [] x = "b" -> "B"                      \* Keep a second time distinct.
               [] x = "nil" -> "nil"                  \* This was a null, not a parsed time.
               [] OTHER -> "reject"                    \* No time for this slot.
Printed(x) == CASE x = "A" -> "a" [] x = "B" -> "b" [] OTHER -> x \* Canonical text; null stays null.
Untrimmed(x) == IF x = "A" THEN "alias-a" ELSE Printed(x) \* One time keeps its extra fractional digits in the render bug.

\* Parse each element before deciding whether to replace the original value.
Restore(k, v) ==
  LET parse(x) == CASE Fault = "AcceptBadText" /\ x = "bad" -> "A" \* Bug: forgive unparseable text.
                     [] Fault = "AcceptForeign" /\ x = "foreign" -> "A" \* Bug: treat non-text as a time.
                     [] Fault = "ReplaceNil" /\ x = "nil" -> "A" \* Bug: invent a time for null.
                     [] OTHER -> Parsed(x)             \* Otherwise keep the actual parse result.
      items == Map(v.items, parse)                     \* Do not publish an intermediate list.
      finish(tag) ==
        IF "reject" \in {items[i] : i \in Positions(items)} \* Did any slot fail?
        THEN IF Fault = "PartialCoercion" /\ \E i \in Positions(items): items[i] # "reject" \* At least one slot succeeded.
             THEN Value(tag, SelectSeq(items, LAMBDA x: x # "reject")) \* Bug: publish the good slots and lose the bad ones.
             ELSE v                                    \* Preserve the entire original tag and slots.
        ELSE Value(tag, IF Fault = "Reverse" THEN [i \in Positions(items) |-> items[Len(items) + 1 - i]] \* Bug: reverse slots.
                       ELSE items)                    \* Keep slots in order instead of walking backwards.
  IN IF k # "strict" /\ k # "nullable" /\ Fault # "IgnoreKind" THEN v \* Leave non-datetime kinds alone.
     ELSE IF v.tag = "strings" THEN finish("times")     \* Both kinds accept an all-text list when every string parses.
     ELSE IF v.tag = "nullableStrings" /\ (k = "nullable" \/ Fault = "AllowStrictStringNil") /\ Fault # "SkipNullableStrings" \* Nullable text gate.
          THEN finish("nullableTimes")                  \* Keep an explicit null in its original slot.
     ELSE IF v.tag = "json" /\ Len(v.items) = 0 /\ Fault # "SkipEmpty" \* Empty takes the plain time variant.
          THEN Value("times", <<>>)                     \* No slots need parsing.
     ELSE IF v.tag = "json" /\ (k = "nullable" \/ Fault = "AllowStrictJson") /\ Fault # "SkipJson" \* Nullable JSON gate.
          THEN finish("nullableTimes")                  \* Check every JSON element before replacing anything.
     ELSE v                                             \* This representation doesn't belong to the declared kind.

\* Describe the promise separately from the implementation's collect-or-revert step.
DeclaredDateTime == kind \in {"strict", "nullable"}      \* Only the two datetime declarations qualify.
EmptyJson == stored.tag = "json" /\ Len(stored.items) = 0 \* No elements is not whole-list null.
AllTimes == \A i \in Positions(stored.items): stored.items[i] \in Canonical \cup {"alias-a"} \* Every slot parses.
AllTimesOrNil == \A i \in Positions(stored.items): stored.items[i] \in Canonical \cup {"alias-a", "nil"} \* Null also counts.
Accepted == DeclaredDateTime /\ (EmptyJson             \* Empty JSON is valid for both kinds.
  \/ (stored.tag = "strings" /\ AllTimes)              \* Text-only inputs require a time per slot.
  \/ (kind = "nullable" /\ stored.tag \in {"nullableStrings", "json"} /\ AllTimesOrNil)) \* Allow null here.
ExpectedItems == Map(stored.items, Parsed)              \* The live writer's typed elements in order.
ExpectedTag == IF EmptyJson \/ stored.tag = "strings" THEN "times" ELSE "nullableTimes" \* Match the restored variant.
Typed(v) == v.tag \in {"times", "nullableTimes"}        \* Storage strings are not time keys.

\* Key expansion supplies one null marker for an empty array and deduplicates slots.
Keys(s, tag) == IF Len(s) = 0 THEN {<<"nil">>} \* Even an empty array has one null key.
                ELSE {IF s[i] = "nil" THEN <<"nil">> ELSE <<tag, s[i]>> : i \in Positions(s)} \* One key per distinct slot.

\* Start with any of the small stored inputs and no published result.
Init ==
  /\ kind \in Kinds /\ stored \in Inputs               \* Schema and storage are chosen independently.
  /\ loaded = stored /\ rendered = <<>> /\ rebuilt = {} \* No work has been done yet.
  /\ phase = "stored"                                  \* The next step is the document load.

\* Loading with no definition leaves old fields by name; a known field goes through retyping.
Load ==
  /\ phase = "stored"                                  \* Read just once.
  /\ loaded' = IF kind = "missing" \/ Fault = "SkipLoad" THEN stored ELSE Restore(kind, stored) \* Retype before publication.
  /\ phase' = "loaded"                                 \* The fully loaded field is now visible.
  /\ UNCHANGED <<kind, stored, rendered, rebuilt>>      \* No write or observer yet.

\* Inspect the read value as client JSON and as the values sent to the index encoder.
Observe ==
  /\ phase = "loaded"                                  \* Both observers need a loaded field.
  /\ rendered' = IF ~Typed(loaded) THEN loaded.items   \* Non-time fields need no timestamp formatter here.
                  ELSE IF Fault = "RawRender" THEN Map(loaded.items, Untrimmed) \* Bug: keep unnecessary digits.
                  ELSE Map(loaded.items, Printed)     \* Normal JSON rendering prints shortest fractions.
  /\ rebuilt' = IF ~Typed(loaded) \/ Fault = "TextKey" THEN Keys(Map(loaded.items, Printed), "text") \* Text is not a time key.
                 ELSE IF Fault = "DropNilKey" THEN Keys(loaded.items, "time") \ {<<"nil">>} \* Bug: omit null keys.
                 ELSE Keys(loaded.items, "time")      \* The same typed components a live write would supply.
  /\ phase' = "observed"                               \* Both results are ready to compare.
  /\ UNCHANGED <<kind, stored, loaded>>                 \* Observation doesn't edit a document.

Next == Load \/ Observe \/ (phase = "observed" /\ UNCHANGED vars) \* Stop changing once both results exist.

\* Accepted fields regain the proper time variant with every element still in its slot.
AcceptedInOrder == (phase # "stored" /\ Accepted) => loaded = Value(ExpectedTag, ExpectedItems)
\* A wrong kind, unsupported tag or bad element leaves the exact stored value intact.
RejectedUnchanged == (phase # "stored" /\ ~Accepted) => loaded = stored
\* Rendering an accepted field uses the canonical time strings and the original null slots.
RenderPreserved == (phase = "observed" /\ Accepted) => rendered = Map(ExpectedItems, Printed)
\* Rebuilding an unchanged valid field gives exactly the live writer's typed key components.
LiveRebuiltKeys == (phase = "observed" /\ Accepted) => rebuilt = Keys(ExpectedItems, "time")
=============================================================================
