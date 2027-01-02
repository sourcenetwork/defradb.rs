---- MODULE BackupMetadataRestore ----
\* The story, in plain words.
\*
\* A CAR backup restores a collection version whose definition blocks do not
\* carry all of its metadata. The version record carries whether a view is
\* materialized, whether a collection is embedded-only, the field defaults and
\* array sizes, and the automatic embedding configurations. A view's query
\* transform is a lens DAG linked from its definition block; the blocks travel
\* with the file, and the restore registers the rebuilt transform before the
\* view is served.
\*
\* The restore applies the version metadata and registers the view transform
\* before activation serves the version and before document records merge.
\* A metadata entry that names no rebuilt field, a default that is not JSON,
\* or a rebuilt transform CID that differs from the definition's CID is a
\* corrupt file and is refused rather than served.
\*
\* What must never happen:
\*   1. a valid restore activates a version before applying its record metadata
\*      (INV_MetadataBeforeServe);
\*   2. a view is served before its transform is registered
\*      (INV_TransformBeforeServe);
\*   3. a document merges before the version metadata, transform and activation
\*      are ready, or without the metadata being applied
\*      (INV_PreludeBeforeBody, INV_DocApplied);
\*   4. damaged metadata or a transform CID mismatch passes without a refusal
\*      (INV_BadMetadataRefused, INV_BadTransformRefused).
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore.rs Restore::prelude
\*     (relate, register_view_transforms, activate in that order);
\*   crates/database/db/src/backup/car_import/state.rs relate, apply_metadata,
\*     register_view_transforms, view_lens_config, lens_block, activate;
\*   crates/building-blocks/car/src/record/state.rs VersionState::with_materialized,
\*     VersionState::with_embedded_only, VersionState::with_field_metadata,
\*     VersionState::with_vector_embeddings, FieldMetadata,
\*     VectorEmbeddingState.
\*
\* What is abstracted: one stored collection version with one metadata record,
\* at most one linked view transform, one document whose merge reads the ready
\* version, and one ordered restore pass. The CAR byte encoding and the lens
\* WASM bytes are modelled by BackupVersionState and the lens proofs.
EXTENDS Naturals, Sequences

CONSTANTS
  Stream,          \* the restore order this run uses
  MetadataValid,   \* TRUE: every metadata entry names a rebuilt field and valid JSON
  TransformPresent,\* TRUE: the restored version is a view with a query transform
  TransformMatches,\* TRUE: rebuilding the transform gives the definition's CID
  CheckMetadata,   \* TRUE: apply_metadata performs its validation guard
  CheckTransform   \* TRUE: register_view_transforms checks the rebuilt transform CID

\* The contract's order: apply metadata, register a view transform, activate,
\* then merge documents.
GreenOrder ==
  <<"Metadata", "Transform", "Activate", "Body">>

\* Activation before transform registration leaves a view served without its
\* transform.
TransformAfterActivateOrder ==
  <<"Metadata", "Activate", "Transform", "Body">>

\* Activation before metadata application leaves a served version with defaults,
\* sizes, flags or embeddings missing.
MetadataAfterActivateOrder ==
  <<"Transform", "Activate", "Metadata", "Body">>

\* A document merge before metadata application reads an unready version.
BodyBeforeMetadataOrder ==
  <<"Transform", "Body", "Metadata", "Activate">>

\* The orders a configuration may choose.
Orders ==
  [green |-> GreenOrder,
   transformAfterActivate |-> TransformAfterActivateOrder,
   metadataAfterActivate |-> MetadataAfterActivateOrder,
   bodyBeforeMetadata |-> BodyBeforeMetadataOrder]

\* The step order selected by the configuration.
Order == Orders[Stream]

VARIABLES
  pos,          \* how many ordered steps have run
  metadata,     \* whether the version record's metadata is applied
  transform,    \* whether the view transform is registered (or none is needed)
  served,       \* whether activation has made the version active and served
  docsMerged,   \* whether the document record has merged
  docApplied,   \* whether the document merged against a ready version
  refused       \* the refusal reason, or the empty string

\* Every variable a transition may change.
vars == <<pos, metadata, transform, served, docsMerged, docApplied, refused>>

\* Whether every ordered step has run.
done == pos = Len(Order)

\* The type invariant.
TypeOK ==
  /\ pos \in 0..Len(Order)
  /\ metadata \in BOOLEAN
  /\ transform \in BOOLEAN
  /\ served \in BOOLEAN
  /\ docsMerged \in BOOLEAN
  /\ docApplied \in BOOLEAN
  /\ refused \in {"", "UnknownField", "TransformMismatch"}

\* The initial state: nothing restored and no refusal recorded.
Init ==
  /\ pos = 0
  /\ metadata = FALSE
  /\ transform = FALSE
  /\ served = FALSE
  /\ docsMerged = FALSE
  /\ docApplied = FALSE
  /\ refused = ""

\* apply_metadata: apply the version metadata, or refuse a bad field entry when
\* the validation guard is present.
MetadataAction ==
  /\ metadata' = IF CheckMetadata /\ ~MetadataValid THEN metadata ELSE TRUE
  /\ refused' = IF CheckMetadata /\ ~MetadataValid THEN "UnknownField" ELSE refused
  /\ UNCHANGED <<transform, served, docsMerged, docApplied>>

\* register_view_transforms: mark a version ready for serving after rebuilding
\* and checking its transform, or refuse a CID mismatch when the guard is present.
TransformAction ==
  /\ transform' = IF ~TransformPresent THEN TRUE
                  ELSE IF CheckTransform /\ ~TransformMatches THEN transform
                  ELSE TRUE
  /\ refused' = IF TransformPresent /\ CheckTransform /\ ~TransformMatches
                 THEN "TransformMismatch"
                 ELSE refused
  /\ UNCHANGED <<metadata, served, docsMerged, docApplied>>

\* activate: make the restored version active and served, provided the restore
\* has not refused the file.
ActivateAction ==
  /\ refused = ""
  /\ served' = TRUE
  /\ UNCHANGED <<metadata, transform, docsMerged, docApplied, refused>>

\* body: merge a document only against the ready, served version; its applied
\* fields depend on the metadata and transform being ready.
BodyAction ==
  /\ refused = ""
  /\ docsMerged' = TRUE
  /\ docApplied' = (metadata /\ transform /\ served)
  /\ UNCHANGED <<metadata, transform, served, refused>>

\* Run the action named by one step of the selected order.
Step(name) ==
  CASE name = "Metadata" -> MetadataAction
    [] name = "Transform" -> TransformAction
    [] name = "Activate" -> ActivateAction
    [] name = "Body" -> BodyAction

\* Advance the restore by one step, or stutter once every step has run.
Next ==
  \/ done /\ UNCHANGED vars
  \/ ~done /\ Step(Order[pos + 1]) /\ pos' = pos + 1

\* The complete behavior of one restore.
Spec == Init /\ [][Next]_vars

\* A served version has its record metadata applied.
INV_MetadataBeforeServe ==
  served => metadata

\* A served view has its transform registered.
INV_TransformBeforeServe ==
  served /\ TransformPresent => transform

\* Documents merge only after metadata, transform and activation are ready.
INV_PreludeBeforeBody ==
  docsMerged => (metadata /\ transform /\ served)

\* A merged document saw the ready version and therefore received its metadata.
INV_DocApplied ==
  docsMerged => docApplied

\* Invalid field metadata is refused rather than applied.
INV_BadMetadataRefused ==
  metadata /\ ~MetadataValid => refused = "UnknownField"

\* A view transform whose rebuilt CID differs from the definition is refused.
INV_BadTransformRefused ==
  transform /\ TransformPresent /\ ~TransformMatches => refused = "TransformMismatch"

====
