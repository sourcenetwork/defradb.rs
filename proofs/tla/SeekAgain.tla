---------------------------- MODULE SeekAgain -------------------------------
\* Rust: crates/engine/storage/src/index/eq_iterator.rs and range_iterator.rs, seek.
\* Two ordered keys remain in the store after the scan reaches EOF.
EXTENDS Naturals                                               \* Order document identifiers.
CONSTANT Fault                                                  \* Inject one incorrect seek decision.
VARIABLES phase, kind, closed, target, found, result              \* A drained iterator, request and outcome.
vars == <<phase, kind, closed, target, found, result>>            \* Complete state.
Init == /\ phase = "eof" /\ kind \in {"exact", "forward", "reverse"} \* All three scans have reached the end.
        /\ closed \in BOOLEAN /\ target \in 0..3                \* An explicit close and in-range or missing targets.
        /\ found = FALSE /\ result = 0                          \* No current row.
Matches == {id \in {1,2} : IF kind = "reverse" THEN id <= target ELSE id >= target} \* Valid keys in scan direction.
Seek == /\ phase = "eof" /\ phase' = "next"                    \* Ask the scan to reposition.
        /\ found' = CASE Fault = "closed" /\ closed -> TRUE     \* A closed scan must not reopen.
                       [] Fault = "exact" /\ kind = "exact" -> FALSE \* Reject exhausted exact scans.
                       [] Fault = "range" /\ kind # "exact" -> FALSE \* Reject exhausted range scans.
                       [] Fault = "miss" -> ~closed             \* Mistake every miss for a hit.
                       [] OTHER -> ~closed /\ Matches # {}      \* Backend still owns an open cursor.
        /\ UNCHANGED <<kind, closed, target, result>>           \* Do not consume the first key.
Read == /\ phase = "next" /\ phase' = "done"                   \* Read the row at the new position.
        /\ result' = CASE ~found \/ Fault = "stale" -> 0        \* A stale EOF flag hides a successful seek.
                       [] Fault = "reverse" /\ kind = "reverse" -> 1 \* Ignore reverse order.
                       [] kind = "reverse" -> IF 2 \in Matches THEN 2 ELSE 1 \* Last qualifying key.
                       [] OTHER -> IF 1 \in Matches THEN 1 ELSE 2 \* First qualifying key.
        /\ UNCHANGED <<kind, closed, target, found>>            \* Preserve the seek result.
Next == Seek \/ Read                                            \* Observe seek then next.
\* A hit exposes the first matching key, and an explicit close or miss yields no row.
INV_Seek == phase = "done" =>                                  \* Check the returned boolean and key together.
    /\ found = (~closed /\ Matches # {})                         \* Exhaustion alone does not prevent success.
    /\ IF found THEN result \in Matches /\ (\A id \in Matches : IF kind = "reverse" THEN result >= id ELSE result <= id) \* Do not skip the target.
                ELSE result = 0                                 \* No phantom key.
Spec == Init /\ [][Next]_vars                                   \* Preserve state between calls.
=============================================================================
