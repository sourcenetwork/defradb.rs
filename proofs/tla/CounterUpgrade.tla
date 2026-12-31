------------------------- MODULE CounterUpgrade -------------------------
\* Rust: crates/database/db/src/definition/migration/counters.rs
\* `parse`, `plan_move`, `settle`
\* Rust: crates/database/db/src/definition/migration/shortid.rs
\* `move_crdt_keys`
\* One store can move a counter key and settle its total in the same open.
\* Try a public ID, a slash, a high byte, a longer number and decoy owners.
\* Reopening must give the same total and leave non-counter metadata alone.
EXTENDS Integers, Sequences                                 \* signed counters and raw key bytes
CONSTANT Mode                                               \* one injected mistake per red run
VARIABLES name, scope, counter, phase, total, pending        \* initial key, guards and persistent state
vars == <<name,scope,counter,phase,total,pending>>            \* the complete state of one migration
Public == <<98,97,101,45>>                                  \* a public name begins with ordinary text
Names == {Public,<<1>>,<<47>>,<<128>>,<<240,47>>,<<249,47,47>>} \* a number can end with two slashes
Stored == IF counter="signed" THEN 5 ELSE 7                 \* the original document value
Accum == CASE counter="signed" -> -3                       \* a decrement crossed zero
           [] counter="behind" -> 3                         \* some increments reached only the document
           [] OTHER -> 9                                    \* some increments reached only the accumulator
Init == /\ name \in Names /\ counter \in {"signed","behind","ahead"} \* try both sides of the max rule
        /\ scope \in {"ok","foreign","redirect","stale","metadata"} \* identity and version controls
        /\ phase = "start" /\ total = Stored /\ pending = TRUE \* the separate counter is still present
Key == name \o <<47,110,101,116>>                            \* delimiter followed by net
Width == IF Mode = "Slash" /\ 47 \in {name[1],name[Len(name)]} THEN Len(name)-1 ELSE Len(name) \* consume all bytes
Framed == /\ SubSeq(Key,Width+1,Len(Key)) = <<47,110,101,116>> \* skip the encoded ID before splitting
          /\ (Mode # "Text" \/ name[1] < 128)              \* binary need not decode as text
          /\ (Mode # "Lookup" \/ name = Public)             \* resolve short names, not as public text
          /\ (Mode # "Public" \/ name # Public)            \* keep the old public layout too
Owner == /\ (scope # "foreign" \/ Mode = "Root")           \* same collection
         /\ (scope # "redirect" \/ Mode = "Reverse")        \* reverse mapping agrees
         /\ (scope # "stale" \/ Mode = "Version")           \* document still stores this version
Move == /\ phase = "start" /\ Mode # "Stall"              \* settle the old key once
        /\ LET act == Framed /\ (scope # "metadata" \/ Mode = "Metadata") \* metadata is not a counter
               winner == IF counter="signed" \/ Mode="Max" THEN Accum \* only signed counters always use the accumulator
                         ELSE IF total > Accum \/ Mode="Keep" THEN total \* retain a larger mirror
                         ELSE Accum                         \* a larger increment-only total takes effect too
           IN /\ total' = IF act /\ Owner /\ Mode # "Drop" THEN winner ELSE total \* decide before deletion
              /\ pending' = (~act \/ Mode = "Leave")         \* delete just the completed key
        /\ phase' = "moved" /\ UNCHANGED <<name,scope,counter>> \* publish together
Reopen == /\ phase = "moved" /\ Mode # "Skip"              \* the next open must finish too
          /\ total' = IF Mode = "Twice" THEN total-3 ELSE total \* no duplicate settlement
          /\ phase' = "done" /\ UNCHANGED <<name,scope,counter,pending>> \* keep unrelated data
Next == Move \/ Reopen                                       \* one step per open
Expected == IF scope # "ok" THEN Stored                     \* do not change another document
            ELSE CASE counter="signed" -> -3                 \* the decrements must be visible
                   [] counter="ahead" -> 9                   \* retain the two extra increments
                   [] OTHER -> 7                             \* do not lose document-only increments
\* Both opens must preserve the exact winning value and leave only metadata behind.
INV_Total == /\ (phase # "done" => ENABLED Next)             \* no silent stall
             /\ (phase # "start" =>                         \* after either open
                   /\ total = Expected                       \* require the exact value on both opens
                   /\ pending = (scope = "metadata"))         \* remove only accumulators
Spec == Init /\ [][Next]_vars                                \* migrate, then open the same store again
================================================================================
