------------------------------- MODULE DocKey ---------------------------------
\* Rust: DocID PartialEq and Hash. Look up a CID-backed key using an ID
\* reconstructed from the two components of its public representation.
EXTENDS Naturals                                         \* Small representative key pairs.
CONSTANT Fault                                           \* Exactly one identity mistake.
VARIABLES version, uuid, cid, equal, input, phase          \* A second ID, equality and hash input.
vars == <<version, uuid, cid, equal, input, phase>>        \* All state variables.
Init == /\ version \in {0, 1} /\ uuid \in {10, 11}        \* Vary each public component separately.
        /\ cid \in {"source", "absent"}                  \* Both retained and discarded metadata.
        /\ equal = FALSE /\ input = <<>> /\ phase = "lookup" \* Before comparing the IDs.
Key == <<version, uuid>>                                 \* Canonical hash input, not a hash result.
Match == Key = <<0, 10>>                                 \* Stored entry has CID "source".
Compare == CASE Fault = "cid" -> Match /\ cid = "source" \* Derived equality wrongly includes the CID.
             [] Fault = "version" -> uuid = 10           \* Ignore the ID version.
             [] Fault = "uuid" -> version = 0            \* Ignore the UUID.
             [] OTHER -> Match                           \* Equality follows public identity.
Next == /\ phase = "lookup" /\ equal' = Compare           \* Compare against the stored entry.
        /\ input' = IF Fault = "hash" THEN <<version, uuid, cid>> ELSE Key \* Same projection.
        /\ phase' = "done" /\ UNCHANGED <<version, uuid, cid>> \* No metadata mutation.
INV_Key == phase = "done" => (equal = Match /\ input = Key) \* No reliance on collision freedom.
Spec == Init /\ [][Next]_vars                            \* One lookup or stuttering.
=============================================================================
