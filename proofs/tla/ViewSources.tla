----------------------------- MODULE ViewSources ------------------------------
\* Rust: crates/entry-points/cli/src/commands/client/view.rs, ViewAddArgs.
\* Resolve conflicts before the first query or SDL file read and before a POST.
CONSTANT Fault                                               \* Omit one argument check.
VARIABLES phase, query, schema, read, sent                    \* Flag pairs and observable IO.
vars == <<phase, query, schema, read, sent>>                  \* Complete state.
Sources == {"none", "inline", "file", "both"}                \* Presence of two flags.
Init == /\ phase = "parse" /\ query \in Sources /\ schema \in Sources \* Independent source choices.
        /\ read = FALSE /\ sent = FALSE                      \* No IO has happened.
Parse == /\ phase = "parse"                                  \* Reject either conflict now.
         /\ phase' = IF (query = "both" /\ Fault # "query") \/ (schema = "both" /\ Fault # "schema") THEN "done" ELSE "execute" \* No access on refusal.
         /\ UNCHANGED <<query, schema, read, sent>>            \* Validation alone cannot cause IO.
Execute == /\ phase = "execute" /\ phase' = "done"           \* Select values for one request.
           /\ read' = (query = "file" \/ (query # "none" /\ schema = "file")) \* Query is resolved first.
           /\ sent' = (query # "none" /\ schema # "none")     \* Model successful reads only.
           /\ UNCHANGED <<query, schema>>                     \* Retain the arguments.
Next == Parse \/ Execute                                      \* Parsing precedes execution.
\* No conflict permits IO, and every complete unambiguous input reaches the node when its files can be read.
INV_Sources == /\ ("both" \in {query, schema} => ~read /\ ~sent) \* Reject rather than prefer inline values.
               /\ (phase = "done" => sent = ({query, schema} \subseteq {"inline", "file"})) \* Mixed choices are legal.
Spec == Init /\ [][Next]_vars                                 \* Allow completed states to stutter.
=============================================================================
