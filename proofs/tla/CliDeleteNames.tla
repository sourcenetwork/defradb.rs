--------------------------- MODULE CliDeleteNames ---------------------------
\* A CLI user can select collections for deletion with repeated name flags
\* or one positional list. The client must never discard a flag, split one
\* operation, change active-only mode or send a request for missing or mixed
\* name sources.
\* Rust: crates/entry-points/cli/src/commands/client/collection/mod.rs CollectionDeleteArgs, CollectionArgs::execute
EXTENDS Sequences                                                          \* Names are kept in request order.
CONSTANT Fault                                                             \* Exercise a bad selection or wire encoding.
VARIABLES phase, flags, positional, active, sent, mode                       \* Compare the whole request with the parsed sources.
vars == <<phase,flags,positional,active,sent,mode>>                          \* The active-only switch belongs to the whole batch.
Init == /\ phase = "select" /\ flags \in {<<>>,<<1>>,<<1,2,3>>}             \* A flag may be repeated and each occurrence can hold a list.
        /\ positional \in {<<>>,<<4,5>>} /\ active \in BOOLEAN              \* The positional spelling is still available.
        /\ sent = <<>> /\ mode = FALSE                                      \* The client has not issued a request yet.
Select == IF flags = <<>> THEN positional                                   \* Preserve the positional form when used alone.
          ELSE IF positional # <<>> /\ Fault # "mixed" THEN <<>>             \* Refuse two different sources.
          ELSE IF Fault = "ignore" THEN <<>> ELSE flags                     \* Do not drop a supplied flag list.
Send == /\ phase = "select" /\ phase' = "done"                              \* One complete request or no request.
        /\ sent' = IF Fault = "empty" /\ Select = <<>> THEN <<<<>>>>        \* Empty requests are not valid deletes.
                   ELSE IF Select = <<>> THEN <<>>                          \* No request for a rejected command.
                   ELSE IF Fault = "split" /\ Len(Select) \notin {0,1} THEN <<<<Head(Select)>>,Tail(Select)>> \* Splitting can leave partial results.
                   ELSE <<Select>>                                          \* Carry the entire ordered list at once.
        /\ mode' = (active /\ Fault # "mode")                               \* Forward the selected mode unchanged.
        /\ UNCHANGED <<flags,positional,active>>                            \* Keep the input for checking.
Next == Send                                                               \* Dispatch follows argument selection.
\* Missing or mixed input sends nothing; one valid source sends exactly one ordered request in the selected mode.
INV_Names == phase = "done" =>                                              \* Inspect observable requests only.
  (IF (flags = <<>>) = (positional = <<>>) THEN sent = <<>>                  \* Zero or two sources must be refused.
   ELSE sent = <<flags \o positional>> /\ mode = active)                    \* The one nonempty list reaches the server intact.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
