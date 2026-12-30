-------------------------- MODULE PgPortalPaging -------------------------- \* One connection's pages.
\* One client can pause a query after a page of rows, read another query,
\* then come back. Each named query (portal) needs its own tally. When a
\* write finishes, the receipt must count all its rows, not just the last
\* page. A reused name must never inherit a tally. A full tally book must
\* stop a new paged write BEFORE it runs, not after it has changed data.
\* Ending a transaction must also close the portals themselves. Even a
\* name with no tally must be unknown until the client binds it again.
\* EndTransaction assumes dispatch has identified a transaction end.
\* Only the paging listener scenario exercises may_end_block: a Simple
\* Query returning to Idle ends the pipeline (including COMMIT and
\* ROLLBACK); a query that leaves the explicit transaction open does not.
\*
\* Rust: crates/database/pg-compat/src/wire/connection.rs begin_execute,
\* start_send and end_execute; wire/process.rs run, dispatch and report.
\* The connection handles one message at a time. We group the DataRows of
\* one Execute together; a client can switch portals between Executes only.
EXTENDS Naturals, Sequences, FiniteSets                  \* Counts, lists and sizes of sets.
CONSTANT Mode                                            \* Green, or one broken rule to try.

Slots == 2                                               \* Rust allows 128 suspended names per connection.
MaxBytes == 2                                            \* Rust allows 1024 bytes per saved name.
\* Only the empty wire name maps to "". The literal POSTGRESQL_DEFAULT_NAME is an ordinary named portal.
Names == {"", "a", "b", "cc", "ddd"}                     \* Unnamed, three that fit, and one too long.
Bytes(n) == CASE n = "" -> 0 [] n = "cc" -> 2            \* These names use one byte per letter.
                 [] n = "ddd" -> 3 [] OTHER -> 1         \* Test both sides of the byte limit.
Writes == {"INSERT 0 ", "UPDATE ", "DELETE "}             \* Keep the exact text before the decimal count.
Empty == [n \in Names |-> 0]                             \* Zero means no saved counter.
Blank == [n \in Names |-> <<>>]                          \* The client's independent record of rows seen.
Idle == [name |-> "", limit |-> 0, held |-> 0, track |-> FALSE]  \* No handler owns a counter.
NoPortals == [n \in Names |-> "Missing"]                 \* A name alone does not give the client a query.

VARIABLES phase, call, saved, seen, waiting, tagOK       \* Keep only the receipt comparison, not a state per tag.
VARIABLES portals, bound                                 \* The server's store and the names the client expects to exist.
vars == <<phase, call, saved, seen, waiting, tagOK, portals, bound>>  \* Together these describe one connection.
Init == /\ phase = "Ready" /\ call = Idle                \* Start after login, before any Execute.
        /\ portals = NoPortals /\ bound = {}             \* No Bind has run yet.
        /\ saved = Empty /\ seen = Blank                 \* Neither side has counted any rows.
        /\ waiting = FALSE /\ tagOK = TRUE               \* No error or bad receipt yet.

\* begin_execute: a resume borrows its old slot even for an unlimited drain.
Blocked(n, m) ==                                         \* Would we need a new key that cannot fit?
    /\ n # ""                                            \* The unnamed portal cannot be resumed.
    /\ m > 0 \/ Mode = "Unlimited"                       \* A fresh unlimited call needs no entry.
    /\ saved[n] = 0 \/ Mode = "Resume"                   \* A saved name already owns its slot.
    /\ \/ (Bytes(n) > MaxBytes /\ Mode # "Bytes")       \* Reject an oversized key before copying it.
       \/ (Cardinality({p \in Names : saved[p] > 0}) >= Slots /\ Mode # "Capacity")  \* No free slot.

\* A portal can exist without a tally. Look it up separately, even on a drain.
Admission(n, m, portal, aborted) ==                       \* Decide which reply the client will get.
    IF saved[n] > 0 /\ aborted /\ Mode # "Aborted" THEN "25P02"  \* Never resume a failed block.
    ELSE IF Blocked(n, m)                                 \* Only a fresh stream needs space.
            /\ (portal # "Finished" \/ Mode = "Finished")  \* A finished portal only sends NoData.
            /\ (portal # "Missing" \/ Mode = "Missing")    \* A missing portal reports its own error.
         THEN "54000"                                     \* Refuse before running a write.
         ELSE CASE portal = "Missing" -> "26000"           \* pgwire handles missing names.
                [] portal = "Finished" -> "NoData"         \* No stream or counter to resume.
                [] OTHER -> "Dispatch"                     \* Hand off to the ordinary Execute path.

Borrow(n) ==                                             \* Take back the rows for this name alone.
    LET others == {p \in Names : p # n /\ saved[p] > 0}  \* A second paused portal may have another total.
    IN IF Mode = "Cross" /\ saved[n] > 0 /\ others # {}  \* Bug: pick someone else's running total.
       THEN saved[CHOOSE p \in others : TRUE]            \* Interleaving can expose the mix-up.
       ELSE saved[n]                                     \* No previous page means start from zero.

Begin(n, m) ==                                           \* dispatch decides whether to call on_execute.
    LET portal == IF Mode = "IgnorePortal" THEN "Live" ELSE portals[n]  \* A new Bind is needed after a close.
        reply == Admission(n, m, portal, FALSE)          \* The ordinary path is outside a failed block.
        refuse == reply # "Dispatch"                     \* Neither 26000 nor 54000 can start a stream.
        track == /\ ~refuse /\ (n # "" \/ Mode = "Unnamed")  \* Don't count a refused or anonymous call.
                 /\ m > 0 \/ (saved[n] > 0 /\ Mode # "Drain")  \* Count a limited call or a resume.
    IN /\ phase = "Ready" \/ (phase = "AwaitingSync" /\ Mode = "Skip")  \* Normally drop calls after an error.
       /\ reply # "NoData"                               \* A finished portal's reply changes nothing (a stutter).
       /\ phase' = IF refuse THEN "AwaitingSync" ELSE "Executing"  \* Only Executing can run the handler.
       /\ waiting' = (waiting \/ refuse)                 \* A refusal owes the client error recovery.
       /\ call' = [name |-> n, limit |-> m, track |-> track,  \* Keep the request for the admission check.
                    held |-> IF track THEN Borrow(n) ELSE 0]  \* Load the total before sending new rows.
       /\ saved' = IF track THEN [saved EXCEPT ![n] = 0] ELSE saved  \* The handler now owns that counter.
       /\ UNCHANGED <<seen, tagOK, portals, bound>>      \* Lookup alone changes no rows or bindings.

\* Named portals can pause or finish. The unnamed portal disappears either way.
Finish(result) ==                                        \* Return from a successful Execute.
    LET n == call.name                                   \* No other portal changes.
    IN /\ phase = "Executing" /\ call' = Idle            \* The handler has released its page.
       /\ phase' = "Ready" /\ waiting' = FALSE           \* Success permits another frontend message.
       /\ portals' = [portals EXCEPT ![n] =              \* pgwire keeps only named entries.
            IF n = "" /\ Mode # "KeepUnnamed" THEN "Missing" ELSE result]  \* No unnamed resume.
       /\ bound' = IF n = "" THEN bound \ {n} ELSE bound  \* The client knows which name it can reuse.

Suspend ==                                               \* The full page ended without CommandComplete.
    LET n == call.name                                   \* Only this portal's rows were sent.
        m == call.limit                                  \* A suspended page filled its positive limit.
        total == IF Mode = "Overwrite" THEN m ELSE call.held + m  \* Each DataRow adds one to the old tally.
    IN /\ Finish("Live") /\ m > 0                        \* A named page can resume; unlimited Execute never pauses.
       /\ Len(seen[n]) + m <= 3                          \* Explore up to three rows before the final page.
       /\ saved' = IF call.track THEN [saved EXCEPT ![n] = total] ELSE saved  \* Save named pages only.
       /\ seen' = IF n = "" THEN seen ELSE               \* The client cannot resume an unnamed call.
                    [seen EXCEPT ![n] = @ \o [i \in 1..m |-> "row"]]  \* Record each delivered row, not a total.
       /\ UNCHANGED tagOK                                \* A pause is not a completion.

Rewrite(verb) ==                                         \* start_send corrects only resumed write receipts.
    /\ call.track /\ (call.held > 0 \/ Mode = "Fresh")  \* An unpaged affected count is already correct.
    /\ verb \in Writes \/ Mode = "Other"                 \* Leave SELECT and other receipts alone.
    /\ ~(verb = "INSERT 0 " /\ Mode = "Insert")          \* Try omitting the INSERT correction.
    /\ ~(verb = "UPDATE " /\ Mode = "Update")            \* Try omitting the UPDATE correction.
    /\ ~(verb = "DELETE " /\ Mode = "Delete")            \* Try omitting the DELETE correction.

Complete(verb, rows, raw) ==                             \* raw is pgwire's count; rows counts final DataRows.
    LET n == call.name                                   \* A write without RETURNING can affect rows yet send none.
        sent == IF Rewrite(verb) THEN call.held + rows ELSE raw  \* Leave the prefix untouched.
        wanted == IF verb \in Writes /\ seen[n] # <<>>   \* A client adds all returned pages of this write.
                  THEN Len(seen[n]) + rows ELSE raw      \* Otherwise keep pgwire's original receipt.
    IN /\ Finish("Finished")                             \* Another Execute gets NoData, not another write.
       /\ tagOK' = (<<verb, sent>> = <<verb, wanted>>)   \* Compare prefix and count before forgetting the receipt.
       /\ saved' = IF Mode = "Complete" THEN [saved EXCEPT ![n] = call.held] ELSE saved  \* No second pause.
       /\ seen' = [seen EXCEPT ![n] = <<>>]              \* This portal's next use starts fresh.

Fail == /\ phase = "Executing"                           \* on_execute returned an error, not a valid page.
        /\ phase' = IF Mode = "Wait" THEN "Ready" ELSE "AwaitingSync"  \* report must enter recovery.
        /\ waiting' = TRUE /\ call' = Idle               \* The client must send Sync before another request.
        /\ saved' = IF Mode = "Failed" THEN [saved EXCEPT ![call.name] = call.held] ELSE saved  \* Drop the failed page.
        /\ seen' = [seen EXCEPT ![call.name] = <<>>]     \* No future receipt may count that page.
        /\ UNCHANGED <<tagOK, portals, bound>>           \* No receipt; Sync will clear the store before reuse.

Reset(n, reason) ==                                      \* Only an unnamed or free portal may be bound.
    /\ phase = "Ready"                                   \* Neither runs during recovery.
    /\ (reason # "Bind" \/ n = "" \/ n \notin bound)       \* An occupied name is handled by Duplicate.
    /\ portals' = IF reason = "Bind"                     \* A replacement starts a new, live query.
                  THEN IF Mode = "DropBind" THEN portals ELSE [portals EXCEPT ![n] = "Live"]  \* Install it.
                  ELSE IF Mode = "KeepClose" THEN portals ELSE [portals EXCEPT ![n] = "Missing"]  \* Remove it.
    /\ bound' = IF reason = "Bind" THEN bound \cup {n} ELSE bound \ {n}  \* Record the client's request separately.
    /\ saved' = IF Mode = "Close" /\ reason = "Close" THEN saved ELSE [saved EXCEPT ![n] = 0]  \* Forget only the affected name.
    /\ seen' = [seen EXCEPT ![n] = <<>>]                 \* The client expects a new tally under that name.
    /\ UNCHANGED <<phase, call, waiting, tagOK>>         \* Other connection state stays put.

Duplicate(n) ==                                          \* A rejected named Bind waits for recovery without losing the tally.
    /\ phase = "Ready" /\ n # "" /\ n \in bound           \* Only an occupied named portal can conflict.
    /\ phase' = "AwaitingSync" /\ waiting' = TRUE         \* The client must sync before sending more work.
    /\ saved' = IF Mode = "Bind" THEN [saved EXCEPT ![n] = 0] ELSE saved \* Early removal loses the suspended count.
    /\ UNCHANGED <<call, portals, bound, seen, tagOK>>     \* A refusal cannot replace the original query or its history.

Sync == /\ phase # "Executing"                           \* Sync works both normally and after an error.
        /\ saved' = IF Mode = (IF phase = "Ready" THEN "Sync" ELSE "Recovery")  \* Break just one dispatch branch.
                    THEN saved ELSE Empty                \* pgwire closes every portal on either path.
        /\ portals' = IF Mode = "KeepSync" THEN portals ELSE NoPortals  \* Both paths call pgwire's on_sync.
        /\ bound' = {} /\ seen' = Blank                  \* The client must bind again, even after recovery.
        /\ phase' = "Ready" /\ call' = Idle              \* Messages run again.
        /\ waiting' = FALSE /\ UNCHANGED tagOK           \* Sync ends recovery without a command receipt.

\* Returning to Idle ends the transaction immediately, without waiting for Sync.
EndTransaction(tallyBug, portalBug) ==                    \* Break each cleanup independently on either path.
    /\ phase = "Ready"                                   \* No other message is being handled.
    /\ saved' = IF Mode = tallyBug THEN saved ELSE Empty  \* Forget the suspended row counts.
    /\ portals' = IF Mode = portalBug THEN portals ELSE NoPortals  \* Drop even portals with no counter.
    /\ bound' = {} /\ seen' = Blank                      \* The client has no valid names or old pages left.
    /\ UNCHANGED <<phase, call, waiting, tagOK>>         \* A new request can arrive right away.

Next == \/ \E n \in Names, m \in 0..2 : Begin(n, m)       \* Zero drains; positive limits can pause.
        \/ Suspend \/ Fail                               \* The call can pause or return an error.
        \/ \E verb \in Writes \cup {"SELECT "} :          \* Try each final command text.
             \/ \E rows \in 0..2 :                       \* A short page, including an empty last page.
                  /\ call.limit = 0 \/ rows < call.limit  \* Otherwise a full limited page would pause.
                  /\ Complete(verb, rows, rows)          \* pgwire counted only this page of results.
             \/ /\ verb \in Writes /\ seen[call.name] = <<>>  \* A fresh write may omit RETURNING.
                /\ Complete(verb, 0, 2)                  \* It affected two rows but sent no DataRow.
        \/ \E n \in Names, reason \in {"Bind", "Close"} : Reset(n, reason)  \* A name can be reused.
        \/ \E n \in Names : Duplicate(n)                     \* A repeated name reports an error before any replacement.
        \/ Sync                                          \* Other ignored messages leave everything unchanged.
        \/ EndTransaction("EndBlock", "KeepEndBlock")    \* COMMIT or ROLLBACK ends an explicit block.
        \/ EndTransaction("Implicit", "KeepImplicit")    \* A Simple Query outside BEGIN ends the pipeline.
Spec == Init /\ [][Next]_vars                            \* Check every ordering, including pauses.

\* Only names still bound by the client may exist, and only live ones may run.
INV_Portals ==                                           \* Check the store even when every tally is zero.
    /\ {n \in Names : portals[n] # "Missing"} = bound    \* End, Sync and Close revoke names until a new Bind.
    /\ phase = "Executing" => portals[call.name] = "Live"  \* No dispatch of missing or finished portals.

\* Missing, finished and aborted requests must get their own replies, even at capacity.
INV_Special == phase = "Ready" =>                        \* Probe each possible Execute before it runs.
    \A n \in Names, m \in 0..2 :                         \* Include the unnamed portal and an unlimited drain.
        /\ n \notin bound => Admission(n, m, portals[n], FALSE) = "26000"  \* Never charge an unknown name.
        /\ portals[n] = "Finished" => Admission(n, m, portals[n], FALSE) = "NoData"  \* No new stream.
        /\ seen[n] # <<>> => Admission(n, m, portals[n], TRUE) = "25P02"  \* No resume in a failed block.

\* Ordinary live portals outside a failed block: only fresh limited names must fit.
INV_Admission ==                                         \* Decide independently from what the client has seen.
    LET paused == {p \in Names : seen[p] # <<>>}         \* Count names, not rows or Execute calls.
        free == Cardinality(paused) < Slots              \* Is there a slot for one more name?
        allowed == \/ call.name = "" \/ call.limit = 0   \* Neither needs a new key.
                   \/ call.name \in paused               \* Resumes work even in a full book.
                   \/ (free /\ Bytes(call.name) <= MaxBytes)  \* Fresh, bounded entry.
    IN (phase = "Executing" \/ call # Idle) =>           \* Check dispatch, not just later storage.
        ((phase = "Executing") = (call.name \in bound /\ allowed))  \* Room alone cannot revive a missing name.

\* Only named, paged or resumed calls can borrow a counter, and only theirs.
INV_Tracking == phase = "Executing" =>                    \* Check this before the first DataRow.
    /\ call.track = (call.name # "" /\ (call.limit > 0 \/ seen[call.name] # <<>>))  \* No anonymous tracking.
    /\ call.held = Len(seen[call.name])                  \* No rows borrowed from a different portal.

\* Every paused portal has exactly its own rows, apart from a counter in use.
INV_Tally == \A n \in Names :                             \* Check even the names not touched by this message.
    saved[n] = IF phase = "Executing" /\ call.name = n   \* A running page temporarily owns the count.
               THEN 0 ELSE Len(seen[n])                  \* Otherwise the book matches the client's record.

\* A completion must report the full write count without changing unrelated tags.
INV_Tag == tagOK                                         \* Include a possibly empty last page exactly once.

\* After an error only Sync can let the next query run.
INV_Recovery == waiting = (phase = "AwaitingSync")       \* No early dispatch or lingering error state.
============================================================================= \* End of the connection model.
