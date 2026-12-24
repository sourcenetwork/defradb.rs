---- MODULE SchemaFieldMigration ----
\* A client patches one existing field. The patch may change only the field's
\* name, kind or CRDT type, and only by creating a new collection version whose
\* edge carries a lens migration. A kind change needs a lens that converts the
\* values, and a rename one that moves them to the new name, so an empty lens
\* carries neither; the lens is the patch's, else one registered beforehand. A patch that adds a version
\* under a new version ID carries no lens at all, so a field change there is
\* refused. Every unsupported property change is refused.
\* The model checks that a field change never lands in place, never becomes
\* visible to documents without the lens gate, and never changes a kind or a
\* name through an empty lens.
\* The same gate guards the lens a later migration registration would store
\* over such an edge: a registration that replaces a rename's or kind change's
\* converting lens with an empty one is refused, so the stored value keeps
\* moving. That rule is the same `RequireConvertingLens` and
\* `RequireMovingLens`, applied to the replacing lens.
\* A rename keeps the field's identity, and every index names its fields by
\* name. So the new version must carry each index that named the old name to
\* the new one, or the index points at a field the version no longer has and
\* the patch is refused. An index over a field the patch drops is not carried:
\* the version has no field for it either way.
\* The model follows one edge. A patch that versions several collections
\* gives its lens to each new version (DB::patch_collection_with_txn in
\* crates/database/db/src/definition/patch/mod.rs), and each edge passes
\* this gate on its own.
\* Rust: crates/foundation/schema/src/field_rename.rs (field_renames,
\* carry_field_renames), crates/foundation/schema/src/collection.rs
\* (missing_index_fields), crates/foundation/schema/src/definition_validation/field_mutation.rs
\* (ExistingFieldMutation::requires_lens, changes_kind, renames, unsupported),
\* crates/foundation/schema/src/definition_validation/update_validators.rs
\* (validate_field_not_mutated), crates/database/db/src/definition/patch/store.rs
\* (DB::store_new_version) and crates/database/db/src/definition/migration/set.rs
\* (DB::stage_migration).
EXTENDS Naturals

\* `RequireLens` is the lens gate; `CreateVersion` is the new-version gate;
\* `RequireConvertingLens` refuses a kind change through an empty lens;
\* `RequireMovingLens` refuses a rename through an empty lens;
\* `RefuseAddedChange` refuses a field change on the added-version route;
\* `CarryIndexes` carries every index over a renamed field to its new name.
\* Each is TRUE in the code; a RED configuration sets one FALSE.
CONSTANTS RequireLens, CreateVersion, RequireConvertingLens, RequireMovingLens,
          RefuseAddedChange, CarryIndexes

\* `oldVersion` is the source version; `activeVersion` is the visible version.
\* `indexNames` is whether an index names the old field name in the new
\* version after a rename.
\* `fieldChanged` says this patch changes the field, `kindChanged` that the
\* change includes its kind, `renamed` that it includes its name. `added` says the patch adds the version under a
\* new version ID. `hasLens` says the patch edge carries a migration and
\* `lensEmpty` that the migration has no lens module. `docProjected` says old
\* documents are projected through that edge. `done` marks the one patch
\* step finished.
VARIABLES oldVersion, activeVersion, fieldChanged, kindChanged, renamed, added,
          hasLens, lensEmpty, docProjected, indexNames, done

\* Every variable, for stuttering.
vars == <<oldVersion, activeVersion, fieldChanged, kindChanged, renamed, added,
          hasLens, lensEmpty, docProjected, indexNames, done>>

\* Start with one source version and any patch request.
Init ==
    \* One source version, visible.
    /\ oldVersion = 1
    /\ activeVersion = 1
    \* Any change, kind or not.
    /\ fieldChanged \in BOOLEAN
    /\ kindChanged \in BOOLEAN
    /\ kindChanged => fieldChanged
    /\ renamed \in BOOLEAN
    /\ renamed => fieldChanged
    \* Either route; an added version carries no lens.
    /\ added \in BOOLEAN
    /\ hasLens \in BOOLEAN
    /\ added => ~hasLens
    \* An empty lens is still a lens.
    /\ lensEmpty \in BOOLEAN
    /\ lensEmpty => hasLens
    \* Nothing projected, nothing done.
    /\ docProjected = FALSE
    \* Whether an index of the new version still names the old field name.
    /\ indexNames \in BOOLEAN
    /\ indexNames => renamed
    /\ done = FALSE

\* Whether the code lets the field change through.
Accepted ==
    \* A field change at all...
    /\ fieldChanged
    \* ...on the added route only without its refusal...
    /\ IF added
       THEN ~RefuseAddedChange
       \* ...and otherwise past the lens gate and the converting-lens gate.
       ELSE /\ (~RequireLens \/ hasLens)
            /\ ~(RequireConvertingLens /\ kindChanged /\ lensEmpty)
            /\ ~(RequireMovingLens /\ renamed /\ lensEmpty)

\* The patch either refuses the change, or makes a new visible version (in
\* place without the version gate) and projects old documents through the edge.
Patch ==
    \* One step.
    /\ ~done
    /\ done' = TRUE
    \* A new version when accepted (an added version is one by definition),
    \* in place without the version gate.
    /\ activeVersion' =
        IF Accepted /\ (CreateVersion \/ added)
        THEN oldVersion + 1
        ELSE activeVersion
    \* Old documents are read through the change once it is accepted.
    /\ docProjected' = IF Accepted THEN TRUE ELSE docProjected
    \* An accepted rename is carried by every index that names the field, when
    \* the guard holds; a refused change leaves the version as it was, so its
    \* indexes still name the surviving field.
    /\ indexNames' =
        IF ~(Accepted /\ renamed) \/ CarryIndexes
        THEN FALSE
        ELSE indexNames
    \* The request does not change.
    /\ UNCHANGED <<oldVersion, fieldChanged, kindChanged, renamed, added, hasLens, lensEmpty>>

\* One patch step, followed by stuttering.
Next == Patch
\* The complete patch behaviour.
Spec == Init /\ [][Next]_vars

\* A lensed field change is never visible on the old version in place.
INV_NoInPlace ==
    \* Accepted with a lens means a new version.
    done /\ fieldChanged /\ hasLens /\ docProjected => activeVersion # oldVersion

\* A changed field is never visible without a lens edge for old documents.
INV_NoUnmigratedChange ==
    \* Whatever was projected came through a lens.
    done /\ fieldChanged /\ docProjected => hasLens

\* A kind change is never carried by an empty lens.
INV_KindConverted ==
    \* A projected kind change had a converting lens.
    done /\ kindChanged /\ docProjected => ~lensEmpty

\* A rename is never carried by an empty lens, which leaves the values under
\* the old name.
INV_RenameMoved ==
    \* A projected rename had a lens that moves the values.
    done /\ renamed /\ docProjected => ~lensEmpty

\* A refused change leaves the version and its documents untouched.
\* An index of the new version never names the field a rename moved away.
INV_IndexFollowsRename ==
    ~(done /\ renamed /\ docProjected /\ indexNames)

INV_RefusalStable ==
    \* No lens, nothing changed.
    done /\ fieldChanged /\ ~hasLens =>
        activeVersion = oldVersion /\ docProjected = FALSE

====
