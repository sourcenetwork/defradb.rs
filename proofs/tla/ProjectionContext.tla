-------------------------- MODULE ProjectionContext --------------------------
\* A transaction carries immutable owner metadata, shared by all namespace views.
\* The guarantee covers DB::new_db_txn / DB::transact_db with a configured projector.
\* A DB factory with no projector, or a direct BasicTxn/raw datastore::transact,
\* is bare. Parked replay uses that raw path, so its projection is not guaranteed.
\* A projecting factory dispatches before committing staged document writes.
\* The caller propagates dispatch errors: an attempt aborts, or an explicit
\* statement rolls back. Ignoring a low-level mutation error is outside this model.
\* Init is after configuration, when namespace views borrow the owner's final value.
\* No owner means no configured projector; a foreign owner must be refused.
\* A genesis-only projector (projects_documents() is false, such as GenesisReaders)
\* is still DB's owner, so it answers genesis read access, but it runs no projection.
\* Rust anchors: BasicTxn::set_owner_context (crates/engine/datastore/src/txn.rs),
\* NamespaceView::owner_context (crates/engine/datastore/src/multistore.rs), and
\* bound/project_document/project_host_source_change/has_document_projector
\* (crates/database/db/src/document_projection.rs), and the projects_documents
\* gate in DB::reconcile_document_projector (crates/database/db/src/database/mod.rs).
EXTENDS TLC
\* Each switch plants one missing guard; production keeps all switches false.
CONSTANTS SkipProjection, IgnoreForeign, DropFactoryContext, IgnoreCapability
\* Kind identifies who supplied the metadata; phase records this one attempt.
VARIABLES kind, phase, owner, projected
\* TLC follows every changing fact, including whether the projection ran.
vars == <<kind, phase, owner, projected>>
\* Start with a bare attempt, a projecting DB-factory attempt, a DB-factory
\* attempt whose projector only answers genesis access, or a foreign owner.
Init == /\ kind \in {"bare", "projectingFactory", "genesisOnlyFactory", "foreign"}
        \* A DB factory with a projector installs its own context, whatever it projects.
        /\ owner = IF kind = "foreign" THEN "foreign"
                    ELSE IF kind = "genesisOnlyFactory" THEN "db"
                    ELSE IF kind = "projectingFactory" /\ ~DropFactoryContext
                         THEN "db" ELSE "absent"
        \* Nothing has been staged or projected yet.
        /\ phase = "prepared" /\ projected = FALSE
\* A document write first stages its changes in the transaction.
Stage == /\ phase = "prepared" /\ phase' = "staged"
         \* Staging does not replace shared owner metadata or run the projector.
         /\ UNCHANGED <<kind, owner, projected>>
\* The bound projector says whether it projects documents; only the genesis-only
\* kind says no. The RED bug ignores that answer and treats every DB owner as projecting.
Projects == kind # "genesisOnlyFactory" \/ IgnoreCapability
\* Dispatch checks the same immutable metadata every view observes.
Dispatch == /\ phase = "staged"
            \* The trusted DB owner runs its projection if its projector projects,
            \* unless the RED bug skips it.
            /\ projected' = (owner = "db" /\ Projects /\ ~SkipProjection)
            \* An unexpected owner refuses the attempt; absence is valid for a bare txn.
            /\ phase' = IF owner = "foreign" /\ ~IgnoreForeign THEN "refused" ELSE "ready"
            \* Neither dispatch branch changes who owns this transaction.
            /\ UNCHANGED <<kind, owner>>
\* Only an admitted dispatch may commit its staged writes.
Commit == /\ phase = "ready" /\ phase' = "committed"
          \* Commit preserves the projection fact and immutable metadata.
          /\ UNCHANGED <<kind, owner, projected>>
\* A refused dispatch aborts, so it never publishes its staged writes.
Abort == /\ phase = "refused" /\ phase' = "aborted"
         \* Abort does not turn refusal into successful projection.
         /\ UNCHANGED <<kind, owner, projected>>
\* One step stages, dispatches, commits, or aborts this attempt.
Next == Stage \/ Dispatch \/ Commit \/ Abort
\* The model includes idle steps after the attempt reaches its outcome.
Spec == Init /\ [][Next]_vars
\* A projecting DB-factory attempt cannot commit without running its projection.
FactoryProjects == (kind = "projectingFactory" /\ phase = "committed") => projected
\* Foreign metadata can never authorize a DB mutation to commit.
ForeignRefused == kind = "foreign" => phase # "committed"
\* A genesis-only projector never pays for a projection it does not run.
GenesisOnlySkips == kind = "genesisOnlyFactory" => ~projected
\* A genesis-only attempt is DB's own, so it is admitted, never refused as foreign.
GenesisOnlyAdmitted == kind = "genesisOnlyFactory" => phase # "refused" /\ phase # "aborted"
\* A transaction with no configured projection remains admissible.
BareAdmitted == kind = "bare" => phase # "refused" /\ phase # "aborted"
=============================================================================
