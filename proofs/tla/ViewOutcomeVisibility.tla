---- MODULE ViewOutcomeVisibility ----
\* A commit loses its reply and callbacks. Recovery learns whether it landed.
\* If it landed, reload the live catalog before telling a subscriber it is done.
\* If reloading fails, keep the action uncompleted rather than announce failure.
\* Rust: DB::restore_completed_view_actions in
\* crates/database/db/src/database/action/view_outcome.rs, for both recovery callers.
\* Regression: crates/database/db/tests/access/external_view_outcome.rs
\* a_landed_add_view_reports_completion_without_commit_callbacks.
\*
\* An AddView whose commit answer is lost has one more job: its stored views
\* may exist with their build records written, and only it will build them.
\* Its evidence is its standalone cleanup obligation, which the commit
\* retires: "owed" proves the commit did not land, "retired" proves it did,
\* "none" means it held no obligation (no document ACP provider), and
\* "readError" means the read failed. Unless the obligation is owed, it
\* reloads the catalog and builds whatever landed; when nothing landed there
\* is nothing to build. What must never happen: a landed AddView whose
\* catalog reload works is left unbuilt (PROP_LandedAddViewBuilt), or a build
\* runs for views that did not land (INV_BuildOnlyLanded).
\* Rust: DbTransactionRegistry::settle_failed_add_view and
\* DB::restore_landed_views in crates/database/db/src/txn/registry/views.rs.
\* Regression: crates/database/db/tests/access/external_view_outcome.rs
\* an_add_view_without_a_document_acp_provider_builds_what_landed,
\* a_landed_add_view_is_not_failed_when_its_action_read_fails.

\* This switch guards notification until the live catalog is ready.
CONSTANT RequireReload
\* This switch keeps a failed reload from announcing completion.
CONSTANT GuardReloadError
\* TRUE: an AddView builds what landed unless its obligation is owed;
\* FALSE (bug): it builds only when its obligation proves the commit landed.
CONSTANT BuildWithoutProof
\* The durable outcome is fixed; the remaining flags describe local recovery.
VARIABLES landed, published, reloadError, completed, failed, evidence, built
\* A state contains these seven facts.
vars == <<landed, published, reloadError, completed, failed, evidence, built>>

\* What an AddView's cleanup obligation read can say, given whether it landed:
\* a landed commit retired it, an unlanded one left it owed, and either can
\* have held none or have its read fail.
Evidence(l) == IF l THEN {"retired", "none", "readError"} ELSE {"owed", "none", "readError"}

\* Start once for each known durable outcome, with no cache update or event.
Init ==
    /\ landed \in BOOLEAN
    /\ published = FALSE
    /\ reloadError = FALSE
    /\ completed = FALSE
    /\ failed = FALSE
    \* The AddView's obligation read answers one way consistent with the outcome.
    /\ evidence \in Evidence(landed)
    \* No stored view has been built yet.
    /\ built = FALSE

\* Only a landed action needs recovery of its committed catalog.
NeedsReload == landed /\ ~published /\ ~completed /\ ~reloadError

\* A successful reload publishes the durable catalog to live readers.
Reload ==
    /\ NeedsReload
    /\ published' = TRUE
    /\ UNCHANGED <<landed, reloadError, completed, failed, evidence, built>>

\* A reload error ends this recovery call without changing the action outcome.
ReloadError ==
    /\ NeedsReload
    /\ reloadError' = TRUE
    /\ UNCHANGED <<landed, published, completed, failed, evidence, built>>

\* Completion announces a landed action only after its reload succeeds.
Notify ==
    /\ landed /\ ~completed
    \* A failed reload leaves the action pending, so nothing is announced.
    /\ (~GuardReloadError \/ ~reloadError)
    /\ (~RequireReload \/ published)
    /\ completed' = TRUE
    /\ UNCHANGED <<landed, published, reloadError, failed, evidence, built>>

\* A known nonlanded action can be reported as failed, never completed.
ReportFailure ==
    /\ ~landed /\ ~failed
    /\ failed' = TRUE
    /\ UNCHANGED <<landed, published, reloadError, completed, evidence, built>>

\* Whether the AddView goes on to build: always unless its obligation is
\* owed, or under the bug only when the obligation proves the commit landed.
WillBuild == IF BuildWithoutProof THEN evidence # "owed" ELSE evidence = "retired"

\* Once the catalog is reloaded, the AddView builds the stored views that
\* landed. An unlanded commit left none in the catalog, so its build does nothing.
Build ==
    /\ published /\ WillBuild /\ ~built
    \* Only views the reloaded catalog holds are built.
    /\ built' = landed
    \* Building changes no outcome, reload or event.
    /\ UNCHANGED <<landed, published, reloadError, completed, failed, evidence>>

\* The call moves by one of these steps; it can also stop where it is.
Next == Reload \/ ReloadError \/ Notify \/ ReportFailure \/ Build
Spec == Init /\ [][Next]_vars
\* The same, with every step that is owed eventually taken: a reload that can
\* run runs, and a build that can run runs.
LiveSpec == Spec /\ WF_vars(Reload) /\ WF_vars(Build)

\* A completion event promises that the committed catalog is live.
INV_CompletionImpliesDurableCatalogPublished == completed => (landed /\ published)
\* A reload error neither completes the action nor falsely marks it failed.
INV_ReloadErrorLeavesOutcomePending == reloadError => (~completed /\ ~failed)
\* Only views that landed are ever built.
INV_BuildOnlyLanded == built => landed
\* A landed AddView is built, whatever its obligation read said, unless its
\* catalog reload failed.
PROP_LandedAddViewBuilt == landed ~> (built \/ reloadError)
====
