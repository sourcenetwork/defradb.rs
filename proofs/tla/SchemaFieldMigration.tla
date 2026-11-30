---- MODULE SchemaFieldMigration ----
\* A client patches one existing field. The patch may change only the field's
\* name, kind or CRDT type, and only by creating a new collection version whose
\* edge carries a lens migration. Every unsupported property change is refused.
\* The model checks that a field change never lands in place and never becomes
\* visible to documents without the lens gate.
\* Rust: crates/foundation/schema/src/definition_validation/field_mutation.rs
\* and crates/database/db/src/definition/patch/store.rs.
EXTENDS Naturals

\* `RequireLens` is the lens gate; `CreateVersion` is the new-version gate.
CONSTANTS RequireLens, CreateVersion
\* `oldVersion` is the source version; `activeVersion` is the visible version.
\* `fieldChanged` says this patch changes the field. `hasLens` says the patch
\* edge carries a migration. `docProjected` says old documents are projected
\* through that edge. `done` marks the one patch step finished.
VARIABLES oldVersion, activeVersion, fieldChanged, hasLens, docProjected, done

vars == <<oldVersion, activeVersion, fieldChanged, hasLens, docProjected, done>>

\* Start with one source version and any allowed patch request.
Init ==
    /\ oldVersion = 1
    /\ activeVersion = 1
    /\ fieldChanged \in BOOLEAN
    /\ hasLens \in BOOLEAN
    /\ docProjected = FALSE
    /\ done = FALSE

\* The patch either refuses a change without its required lens, or creates a
\* new visible version and projects old documents through the lens edge.
Patch ==
    /\ ~done
    /\ done' = TRUE
    /\ activeVersion' =
        IF fieldChanged /\ (~RequireLens \/ hasLens) /\ CreateVersion
        THEN oldVersion + 1
        ELSE activeVersion
    /\ docProjected' =
        IF fieldChanged /\ (~RequireLens \/ hasLens)
        THEN TRUE
        ELSE docProjected
    /\ UNCHANGED <<oldVersion, fieldChanged, hasLens>>

\* One patch step, followed by stuttering.
Next == Patch
\* The complete patch behaviour.
Spec == Init /\ [][Next]_vars

\* A lensed field change is never visible on the old version in place.
INV_NoInPlace ==
    done /\ fieldChanged /\ hasLens => activeVersion # oldVersion

\* A changed field is never visible without a lens edge for old documents.
INV_NoUnmigratedChange ==
    done /\ fieldChanged /\ (~RequireLens \/ hasLens) /\ CreateVersion =>
        hasLens /\ docProjected

\* A refused change leaves the version and its documents untouched.
INV_RefusalStable ==
    done /\ fieldChanged /\ ~hasLens =>
        activeVersion = oldVersion /\ docProjected = FALSE

====
