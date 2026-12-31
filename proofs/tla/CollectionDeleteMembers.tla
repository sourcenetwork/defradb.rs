------------------------- MODULE CollectionDeleteMembers -------------------------
\* A caller lists collections to delete over HTTP or through the CLI.
\* HTTP keeps spaces. The CLI trims each name and rejects an empty one before sending.
\* Neither may drop a gap, mistake a padded HTTP name for another name, or refuse a valid repeat.
\* An empty or unknown name must leave every collection intact, even the valid ones.
\* Rust: crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names
\* Rust: crates/entry-points/cli/src/commands/client/collection/document.rs execute
\* Rust: crates/database/db/src/collection/ops/delete.rs delete_collections_as
EXTENDS Naturals, Sequences                                    \* Count positions and work with ordered lists.
CONSTANT Mode                                                  \* Follow the real rules or introduce one bug.
VARIABLES phase, client, raw, batch, refused, remaining         \* Track the step, caller, split names, processed names, decision and survivors.
vars == <<phase,client,raw,batch,refused,remaining>>             \* These are all the facts that can change during a request.
Start == {"Users","Books"}                                     \* Each collection starts with one version and can be deleted.
Inputs == {<<"","Users">>,<<"Users","">>,<<"Users","","Books">>,<<"Users"," ","Books">>, \* Try gaps at either end, in the middle and filled with a space.
            <<" Books">>,<<"Users"," Books">>,<<"Users","Missing">>,<<"Users","Users">>,<<"Users","Books">>} \* Try padding, a missing name, a repeat and a valid pair.
Trim(s) == CASE s=" " -> "" [] s=" Books" -> "Books" [] OTHER -> s \* Remove the padding found in these examples.
Normalize(xs) == [i \in 1..Len(xs) |-> Trim(xs[i])]             \* Trim each entry without losing its place.
Init == /\ phase="read" /\ client \in {"http","cli"} /\ raw \in Inputs \* Choose a client and a list already split at commas.
        /\ batch = <<>> /\ refused=FALSE /\ remaining=Start    \* No names have been processed and both collections exist.
Read == /\ phase="read" /\ phase'="apply"                      \* Prepare the list for a decision.
        /\ LET parsed == IF (client="cli" /\ Mode#"Literal") \/ Mode="Trim" THEN Normalize(raw) ELSE raw \* Only the CLI trims unless a bug skips it or also trims HTTP.
           IN batch'=(IF Mode=client THEN SelectSeq(parsed,LAMBDA s: s#"") ELSE parsed) \* A bug named for a client drops its empty entries.
        /\ UNCHANGED <<client,raw,refused,remaining>>           \* Keep the original request and leave both collections alone.
Targets(xs) == {xs[i]: i \in 1..Len(xs)}                       \* A repeated name selects just one collection.
Apply == /\ phase="apply" /\ phase'="done"                     \* Combine client and database validation into one final decision.
         /\ refused'=(~(Targets(batch) \subseteq Start) \/ (Mode="Duplicate" /\ batch = <<"Users","Users">>)) \* Reject unknown or empty names; only the duplicate bug rejects two Users entries.
         /\ remaining'=(IF refused' /\ Mode#"Partial" THEN Start ELSE Start \ Targets(batch)) \* Only the partial deletion bug removes collections after refusal.
         /\ UNCHANGED <<client,raw,batch>>                     \* Keep both lists for comparison after the decision.
Next == Read \/ Apply                                          \* Either prepare the names or finish the request.
Wanted == IF client="cli" THEN Normalize(raw) ELSE raw          \* Derive the expected names from the original input without any bugs.
\* A finished request must preserve the expected list and delete exactly its targets if all exist, or nothing otherwise.
INV_Batch == phase="done" =>                                   \* Check the result only after the caller gets a decision.
    /\ batch=Wanted                                            \* Compare every position, including gaps and repeats.
    /\ refused=(~(Targets(Wanted) \subseteq Start))             \* Refuse exactly when some expected name does not exist.
    /\ remaining=(IF refused THEN Start ELSE Start \ Targets(Wanted)) \* Keep everything on refusal and only unrequested collections on success.
Spec == Init /\ [][Next]_vars                                  \* Start with one request and allow each step or a pause.
================================================================================
