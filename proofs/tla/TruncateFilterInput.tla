------------------------- MODULE TruncateFilterInput -------------------------
\* A user asks the CLI to truncate a collection. Only an omitted --filter
\* should send a DELETE without a body. Empty text, whitespace alone, malformed
\* JSON and JSON null must stop the command without sending anything.
\* Other JSON must reach the node under the "filter" key. The faulty runs
\* try refusing omission, sending despite bad input, or losing the value or its key.
\* Rust: crates/entry-points/cli/src/commands/client/collection/document.rs execute, parse_truncate_filter
\* Rust: crates/entry-points/cli/src/commands/client/http_client/collection.rs collection_truncate
EXTENDS Naturals, Sequences                                 \* Use a list to record the bodies of outgoing requests.
CONSTANT Mode                                                \* Run the normal CLI or plant one mistake.
VARIABLES phase, flag, selected, sent, refused                 \* Track the step, input, decision, requests and error report.
vars == <<phase,flag,selected,sent,refused>>                  \* These are all the facts that a step can change.
Bad == {"empty","spaces","malformed","null"}                 \* Rust rejects empty text, whitespace alone, broken JSON and null.
Valid == {"name","number","array"}                            \* A name test, 1 and [] all parse; the node checks their meaning.
Init == /\ phase="parse" /\ flag \in Bad \cup Valid \cup {"missing"} \* Start with any example or no flag at all.
        /\ selected="none" /\ sent = <<>> /\ refused=FALSE    \* Nothing has been decided, sent or refused.
Parse == /\ phase="parse" /\ phase'="dispatch"                 \* Choose what the CLI should send before contacting the node.
         /\ selected'=(IF flag="missing" THEN (IF Mode="Omit" THEN "error" ELSE "all") \* Only the Omit bug rejects an absent flag.
              ELSE IF flag \in Bad THEN (IF Mode=flag THEN "all" ELSE "error") \* The matching bug mistakes this error for omission.
              ELSE IF Mode="Drop" THEN "all" ELSE flag)      \* Keep the parsed value unless the Drop bug discards it.
         /\ UNCHANGED <<flag,sent,refused>>                   \* Parsing alone sends nothing and reports nothing yet.
Dispatch == /\ phase="dispatch" /\ phase'="done"              \* Record the final result of the command.
            /\ refused'=(selected="error")                    \* Report failure when parsing chose an error.
            /\ sent'=(IF refused' /\ Mode#"Late" THEN <<>> ELSE IF selected="all" \/ refused' \* Stop on error unless the Late bug lets a DELETE through.
                      THEN <<[kind |-> "bodyless", value |-> "none"]>> \* An unfiltered DELETE has no body.
                      ELSE <<[kind |-> IF Mode="Bare" THEN "raw" ELSE "filter", value |-> selected]>>) \* Only Bare sends the value without its filter key.
            /\ UNCHANGED <<flag,selected>>                    \* Remember the original input and decision.
Next == Parse \/ Dispatch                                     \* Take the step allowed by the current phase.

\* A completed command must send nothing on bad input, one bodyless DELETE on omission, or one DELETE with the exact filter under its key.
INV_Request == phase="done" =>                                \* Check the result once the command finishes.
  /\ refused=(flag \in Bad)                                   \* Report an error exactly for the rejected inputs.
  /\ sent=(IF flag \in Bad THEN <<>> ELSE IF flag="missing"   \* Errors must leave the request list empty; otherwise check for omission.
           THEN <<[kind |-> "bodyless", value |-> "none"]>> ELSE <<[kind |-> "filter", value |-> flag]>>) \* Expect one request, without a body only on omission.
Spec == Init /\ [][Next]_vars                                 \* Start with one input and allow each step or a pause.
================================================================================
