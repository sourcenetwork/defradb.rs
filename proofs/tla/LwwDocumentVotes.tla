------------------------- MODULE LwwDocumentVotes -------------------------
\* One JSON leaf in an immutable object, and one timestamp in an array.
\* Scope: the model checks JSON number spelling, unsigned precision, signed
\* zero, float write results and offsets. JSON retains distinct integers;
\* a declared float rounds each input at its field precision before comparison
\* or return. A scalar here also represents one non-null array element.
\* It does not model typed arrays changing variant or NaN payload equality.
\* Rust DB tests in crates/database/db/tests/write/unchanged_fields.rs cover
\* those cases: typed_json_arrays_compare_with_their_materialized_register
\* and nan_payload_changes_do_not_write_another_register_vote, respectively.
\* Rust: crates/building-blocks/document/src/encoding_cbor.rs register_json_to_cbor,
\* crates/building-blocks/document/src/encoding.rs register_number,
\* same_register_json, same_register_json_array and float64_to_json,
\* crates/database/db/src/collection/validation.rs validate_immutable_fields,
\* crates/database/db/src/merge/merge_handler/field_state.rs reseed_from_document,
\* crates/database/db/src/collection/value.rs same_register and the two write filters.
EXTENDS Naturals  \* Count priorities and compute the local hour minus its offset.
CONSTANT Mode  \* Red controls change one codec or omit one comparison.
VARIABLES input, saved, repaired, request, accepted, stamp, wanted  \* Track the JSON votes, rewrite decision and timestamp pair.
vars == <<input, saved, repaired, request, accepted, stamp, wanted>>  \* A pause must preserve this entire state.
\* Scale the binary precision boundary down to 4. In two significant bits
\* the halfway value 5 rounds to 4 (ties to even), as 2^53+1 does to 2^53.
Int(n) == <<0, n>>  \* Integer wire tag followed by magnitude.
Float(n) == <<1, n>>  \* A distinct wire tag, even when the fraction is zero.
NegativeZero == <<2, 0>>  \* The float sign survives even at magnitude zero.
Numbers == {Int(0), Float(0), NegativeZero, Int(1), Float(1), Int(4), Float(4), Int(5), Int(8), Float(8), Int(9)}  \* 8 stands for the unsigned boundary.
Rounded(x) == Float(IF x[2] < 4 THEN x[2] ELSE 2 * (x[2] \div 2))  \* Lossy document-ID codec.
Read(x) == IF x[1] = 1 THEN Int(x[2]) ELSE x  \* Materialize the integral floats in this domain.
Encode(x) == IF Mode = "Raw" THEN x ELSE Read(x)  \* Normalize before choosing the register tag.
Compare(x) == IF Mode = "Immutable" THEN Rounded(x)  \* Red rounds exact integers.
              ELSE IF Mode = "Unsigned" /\ x[2] >= 8 THEN Rounded(x)  \* Red rounds 9 to 8 only above the signed range.
              ELSE IF Mode = "Sign" /\ x = NegativeZero THEN Int(0)  \* Red collapses opposite zero signs.
              ELSE IF Mode = "Spelling" THEN x ELSE Encode(x)  \* Red compares unnormalized JSON numbers.
Seed(x) == Encode(IF Mode = "Seed" THEN Rounded(x) ELSE x)  \* Recover from the document, not an ID.
\* The typed patch returns the same rounded vote a later read observes.
Narrow(x) == IF x = NegativeZero THEN x ELSE Rounded(x)  \* Retain the zero sign.
Result(x) == IF Mode = "Input" THEN x ELSE Narrow(x)  \* Red returns the integer input unchanged.
\* Repeating a write using its returned value cannot change the stored vote.
FloatResult == Result(request) = Narrow(request) /\ Narrow(Result(request)) = Narrow(request)
\* A negative CBOR integer with argument n denotes -1-n. Scale i64::MAX
\* down to 7. Argument 8 cannot be rounded back into the accepted range.
Rejected == <<3, 0>>  \* This is not a stored vote.
Negative(n) == IF n <= 7 THEN Int(n) ELSE IF Mode = "Overflow" THEN Int(7) ELSE Rejected
\* Exercise the same argument as a negative CBOR integer in a peer block.
JsonRange == LET n == request[2] IN Negative(n) = (IF n <= 7 THEN Int(n) ELSE Rejected)
\* Time is (local hour, offset). Both 00Z and 01+01 represent instant zero.
Times == {<<0, 0>>, <<1, 1>>, <<1, 0>>}  \* Try two spellings of midnight and a later instant.
Instant(t) == t[1] - t[2]  \* Ordinary DateTime equality drops the stored offset.
Init == /\ input \in Numbers /\ saved = Encode(input)  \* The local write commits its vote.
        /\ repaired = <<1, Int(1)>>  \* The merge register still has priority one.
        /\ request = input /\ accepted = TRUE  \* Creation succeeded.
        /\ stamp \in Times /\ wanted = stamp  \* The committed timestamp.
Rewrite(n) == /\ request' = n  \* Compare the read-back document with the new input.
              /\ accepted' = (Compare(Read(saved)) = Compare(n))  \* Only an equal vote may replace an immutable value.
              /\ saved' = IF accepted' THEN Encode(n) ELSE saved  \* A refusal leaves storage alone.
              /\ UNCHANGED <<input, repaired, stamp, wanted>>  \* The merge register and timestamps do not move.
\* Join by priority, then by integer wire value for these canonical seeds.
Join(a, b) == IF a[1] > b[1] \/ (a[1] = b[1] /\ a[2][2] >= b[2][2]) THEN a ELSE b  \* Break a priority tie by magnitude.
Replay(n) == LET local == <<2, Seed(Read(saved))>>  \* Rebuild and join a stale block.
             IN /\ repaired' = Join(Join(repaired, local), <<1, Encode(n)>>)  \* Seed before replaying the late block.
                /\ UNCHANGED <<input, saved, request, accepted, stamp, wanted>>  \* Replay changes only the register.
Save(t) == LET changed == Instant(stamp) # Instant(t) \/ (Mode # "Offset" /\ stamp[2] # t[2])  \* Red ignores the changed offset at the same instant.
           IN /\ wanted' = t  \* Remember what the caller supplied, not the filter decision.
              /\ stamp' = IF changed THEN t ELSE stamp  \* Reuse the prior document when skipped.
              /\ UNCHANGED <<input, saved, repaired, request, accepted>>  \* A time write leaves JSON alone.
Next == \/ \E n \in Numbers : Rewrite(n) \/ Replay(n)  \* Try any input as a rewrite or delayed block.
        \/ \E t \in Times : Save(t)  \* A timestamp replacement can interleave with either.
Spec == Init /\ [][Next]_vars  \* Start from creation and allow any sequence of operations and pauses.
\* Compare the magnitude and zero sign, ignoring integer versus float spelling.
Meaning(x) == <<x = NegativeZero, x[2]>>  \* A zero sign matters but the spelling of a positive integer does not.
Immutable == accepted = (Meaning(request) = Meaning(input)) /\ Meaning(saved) = Meaning(input)  \* Rewrites preserve the original vote.
RoundTrip == Encode(Read(saved)) = saved  \* Materialization cannot change the next vote.
SeedExact == repaired[1] = 2 => repaired[2] = saved  \* A losing block must still repair the register.
OffsetVisible == stamp = wanted  \* A read exposes local time and offset, not just an instant.
=============================================================================
