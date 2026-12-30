--------------------------- MODULE ParseSyntax ---------------------------
\* A client pipelines a Parse and a second valid statement before Sync.
\* Bad syntax must never install either name or acknowledge either Parse. Sync must let the client retry.
\* A valid placeholder, an empty query and a comment-only query must never be rejected as malformed.
\* Rust: crates/database/pg-compat/src/handler/protocol.rs DefraQueryParser::parse_sql
EXTENDS Sequences                                                \* Append replies in the order the client receives them.
CONSTANT Fault                                                   \* Each red run changes one wire decision.
VARIABLES phase, input, recovering, installed, replies             \* Follow one pipeline and the retry after Sync.
vars == <<phase, input, recovering, installed, replies>>           \* Track both stored names and visible messages.
Bad == input="broken"                                             \* Only the malformed statement should fail.
Refused == (Bad /\ Fault#"accept") \/ (input="empty" /\ Fault="empty") \/ (input="parameter" /\ Fault="slot") \* Contrast the real parser with rejection faults.
Init == /\ phase="parse" /\ input \in {"broken","empty","comment","parameter"} \* Empty input and parameters are valid controls.
        /\ recovering=FALSE /\ installed={} /\ replies = <<>>         \* Begin a new group with no named statements.
First == /\ phase="parse" /\ phase'="next"                       \* Process the first statement.
         /\ recovering'=Refused /\ UNCHANGED input                \* An error skips messages through Sync.
         /\ installed'=IF Refused /\ Fault#"store" THEN {} ELSE {"first"} \* Refusal must leave no statement behind.
         /\ replies'=IF Refused /\ Fault#"ack" THEN <<"42601">> ELSE <<"complete">> \* The error replaces ParseComplete.
Second == /\ phase="next" /\ phase'="sync"                       \* A valid second Parse was already queued.
          /\ installed'=IF recovering /\ Fault#"skip" THEN installed ELSE installed \cup {"second"} \* Do not store it during recovery.
          /\ replies'=IF recovering THEN replies ELSE Append(replies,"complete") \* Skipped work sends no success reply.
          /\ UNCHANGED <<input,recovering>>                       \* Only Sync can end recovery.
Sync == /\ phase="sync" /\ phase'="retry"                         \* Complete this group and notify the client.
        /\ recovering'=(recovering /\ Fault="stuck")              \* A broken reset strands the next group.
        /\ replies'=Append(replies,"ready") /\ UNCHANGED <<input,installed>> \* Sync itself never registers a name.
Retry == /\ phase="retry" /\ phase'="done"                       \* Retry the skipped name only after a failed group.
         /\ installed'=IF Bad /\ ~recovering THEN installed \cup {"second"} ELSE installed \* Successful retry registers the second name.
         /\ replies'=IF Bad /\ ~recovering THEN Append(replies,"complete") ELSE replies \* Complete the retry normally.
         /\ UNCHANGED <<input,recovering>>                         \* The original outcome is fixed.
Next == First \/ Second \/ Sync \/ Retry                            \* Process messages in wire order.
\* A failed group leaves no names or successes before Sync; the retry succeeds and valid groups install both names.
INV_Parse == /\ (Bad /\ phase \in {"next","sync","retry"} => installed={}) \* Check the skipped name before retry could hide a leak.
             /\ (phase="done" => IF Bad THEN installed={"second"} /\ replies = <<"42601","ready","complete">> \* Recover once and retry.
                                 ELSE installed={"first","second"} /\ replies = <<"complete","complete","ready">>) \* Valid queries complete in order.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
