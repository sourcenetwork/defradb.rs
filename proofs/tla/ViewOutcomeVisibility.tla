---- MODULE ViewOutcomeVisibility ----
\* A commit loses its reply and callbacks. Recovery learns whether it landed.
\* If it landed, reload the live catalog before telling a subscriber it is done.
\* If reloading fails, keep the action uncompleted rather than announce failure.
\* Rust: DB::restore_completed_view_actions in
\* crates/database/db/src/database/action/view_outcome.rs, for both recovery callers.
\* Regression: crates/database/db/tests/access/external_view_outcome.rs
\* a_landed_add_view_reports_completion_without_commit_callbacks.

\* This switch guards notification until the live catalog is ready.
CONSTANT RequireReload
\* This switch keeps a failed reload from announcing completion.
CONSTANT GuardReloadError
\* The durable outcome is fixed; the remaining flags describe local recovery.
VARIABLES landed, published, reloadError, completed, failed
\* A state contains these five facts.
vars == <<landed, published, reloadError, completed, failed>>

\* Start once for each known durable outcome, with no cache update or event.
Init ==
    /\ landed \in BOOLEAN
    /\ published = FALSE
    /\ reloadError = FALSE
    /\ completed = FALSE
    /\ failed = FALSE

\* Only a landed action needs recovery of its committed catalog.
NeedsReload == landed /\ ~published /\ ~completed /\ ~reloadError

\* A successful reload publishes the durable catalog to live readers.
Reload ==
    /\ NeedsReload
    /\ published' = TRUE
    /\ UNCHANGED <<landed, reloadError, completed, failed>>

\* A reload error ends this recovery call without changing the action outcome.
ReloadError ==
    /\ NeedsReload
    /\ reloadError' = TRUE
    /\ UNCHANGED <<landed, published, completed, failed>>

\* Completion announces a landed action only after its reload succeeds.
Notify ==
    /\ landed /\ ~completed
    \* A failed reload leaves the action pending, so nothing is announced.
    /\ (~GuardReloadError \/ ~reloadError)
    /\ (~RequireReload \/ published)
    /\ completed' = TRUE
    /\ UNCHANGED <<landed, published, reloadError, failed>>

\* A known nonlanded action can be reported as failed, never completed.
ReportFailure ==
    /\ ~landed /\ ~failed
    /\ failed' = TRUE
    /\ UNCHANGED <<landed, published, reloadError, completed>>

\* The call moves by one of these steps; it can also stop where it is.
Next == Reload \/ ReloadError \/ Notify \/ ReportFailure
Spec == Init /\ [][Next]_vars

\* A completion event promises that the committed catalog is live.
INV_CompletionImpliesDurableCatalogPublished == completed => (landed /\ published)
\* A reload error neither completes the action nor falsely marks it failed.
INV_ReloadErrorLeavesOutcomePending == reloadError => (~completed /\ ~failed)
====
