--------------------------- MODULE TextReplayBounds ---------------------------
(* Only the class of a count and where it is read are modeled. A version
   check reads an incoming count; a shortcut reads a critical block's count.
   Decoding operations (fresh concurrent edits or history) uses neither.
   The host range classes allow abstract boundary cases even though a
   critical count in the database came from a text the node could hold.
   No edit data, concrete counts, version equality, or replay errors are
   modeled. TextCrdt.tla checks the text of successful replay separately. *)

CONSTANTS CheckRecordedLength, CheckSignedSpan, UseWideBaseFallback
VARIABLES countClass, countUse, shortcutAvailable, phase

vars == <<countClass, countUse, shortcutAvailable, phase>>

Classes == {"outsideRecorded", "recordedOnly", "hostUnsigned", "hostSigned"}
FitsRecorded == countClass # "outsideRecorded"
FitsHostSize == countClass \in {"hostUnsigned", "hostSigned"}
FitsSpan == countClass = "hostSigned"

Init == /\ countClass \in Classes
        /\ countUse \in {"version", "edits", "shortcut"}
        /\ shortcutAvailable \in BOOLEAN
        /\ phase = "decoded"

\* TextField::check_version: the range check precedes version equality.
CheckVersion == /\ phase = "decoded" /\ countUse = "version"
                /\ phase' = IF CheckRecordedLength /\ ~FitsRecorded
                             THEN "versionError" ELSE "withinRange"

\* TextField::block_op: the operation does not depend on the count.
DecodeOps == /\ phase = "decoded" /\ countUse = "edits"
             /\ phase' = "operations"

\* TextField::merge_from checks usize; merge_text checks the signed span.
\* Only on success may the shortcut build a base span. When it is unavailable,
\* concurrent_value replays the whole history, not an empty or narrowed base.
SelectReplay == /\ phase = "decoded" /\ countUse = "shortcut"
                /\ phase' = IF ~shortcutAvailable THEN "fullHistory"
                            ELSE IF FitsHostSize /\ (FitsSpan \/ ~CheckSignedSpan)
                                 THEN "baseSpan"
                                 ELSE IF UseWideBaseFallback THEN "fullHistory" ELSE "noReplay"

Done == /\ phase # "decoded"
        /\ UNCHANGED phase

Next == /\ (CheckVersion \/ DecodeOps \/ SelectReplay \/ Done)
        /\ UNCHANGED <<countClass, countUse, shortcutAvailable>>

Spec == Init /\ [][Next]_vars

\* A version check's range decision uses the portable bound.
INV_RecordedLengthChecked ==
    /\ phase = "withinRange" => FitsRecorded
    /\ phase = "versionError" => ~FitsRecorded

\* Counts that are not used to verify a version or build a span are ignored.
INV_OperationReplayIgnoresCount ==
    (countUse = "edits" /\ phase # "decoded") => phase = "operations"

\* A base span must fit both host ranges.
INV_SpanWidthChecked == phase = "baseSpan" => FitsHostSize /\ FitsSpan

\* An unusable shortcut must still replay the full history.
INV_FallbackUsesFullReplay ==
    (countUse = "shortcut" /\ ~(shortcutAvailable /\ FitsHostSize /\ FitsSpan)
        /\ phase # "decoded") => phase = "fullHistory"

\* A usable and representable base can still take the ordinary shortcut.
INV_OrdinaryReplayAvailable ==
    (countUse = "shortcut" /\ FitsSpan /\ shortcutAvailable
        /\ phase # "decoded") => phase = "baseSpan"

=============================================================================
