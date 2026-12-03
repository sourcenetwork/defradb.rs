---- MODULE QueryFunctionFields ----
\* The story, in plain words.
\*
\* A collection version declares a virtual field computed by a Lens transform.
\* A peer that syncs the version fetches the transform and merges the version;
\* only a merged version's field can be queried. A reader asks for the field:
\* the node reads the stored document, runs the transform on it and answers in
\* memory. A writer updates the stored document, and the update's response
\* carries the field too. A request may also leave the field out: it neither
\* selects, filters, orders, groups nor aggregates on it.
\*
\* Who acts: the sync step that fetches the transform, the sync step that
\* merges the version, a writer, and a reader.
\*
\* What must never happen:
\*   1. a version is merged before its transform is registered -
\*      INV_TransformBeforeVersion (the guard is `FetchBeforeMerge`, which
\*      fails the merge when the fetch has not registered the transform);
\*   2. an answer differs from the transform of the document it was read
\*      from, for a read or for an update's response - INV_AnswerOfStored
\*      (the guard is `RecomputeAfterUpdate`: an update's response is
\*      computed from the updated document, not kept from the read before);
\*   3. a computed value reaches storage - INV_ReadNoWrite (the guard is
\*      `SkipVirtualOnSave`: a save writes only stored fields);
\*   4. an answer that does not fit the field's declared kind is returned -
\*      INV_KindFits (the guard is `CheckKind`: a mismatch is a query error);
\*   5. a request that does not reference the field runs its transform, or
\*      fails because of it - INV_UnreferencedRunsNone and
\*      INV_UnreferencedNotFailed (the guard is `ComputeReferencedOnly`: the
\*      planner hands the fetcher the fields the request references, and the
\*      fetcher computes only those).
\*
\* Each guard has a RED configuration that turns it off and must violate its
\* invariant.
\*
\* Rust: crates/database/db/src/read/lensed/functions.rs
\* apply_function_fields; crates/database/db/src/write/autocommit/update.rs
\* run_update_attempt; crates/building-blocks/document/src/document.rs
\* stored fields of a save; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs
\* sync (sync_lens before merge_schema_history);
\* crates/engine/query/src/function_fields.rs FunctionFields::of_select and
\* crates/engine/query/src/runner/query/select.rs execute_select_internal
\* (the scope a request reads with).
EXTENDS Naturals

CONSTANTS
  S1, S2, S3,           \* the values a stored document may hold
  O1, O2,               \* the transform's outputs for S1 and S2, of the kind
  Bad,                  \* its output for S3, which does not fit the kind
  Error,                \* the query error a misfit answer becomes
  None,                 \* stands for "no answer yet"
  MaxSteps,             \* how many steps a run takes (bounds TLC)
  FetchBeforeMerge,     \* guard 1
  RecomputeAfterUpdate, \* guard 2
  SkipVirtualOnSave,    \* guard 3
  CheckKind,            \* guard 4
  ComputeReferencedOnly \* guard 5

\* The values a stored document may hold.
StoredValues == {S1, S2, S3}

\* The transform: a deterministic function of the stored value.
Transform(v) == CASE v = S1 -> O1 [] v = S2 -> O2 [] OTHER -> Bad

\* Every output of the transform.
Outputs == {O1, O2, Bad}

VARIABLES
  registered, \* TRUE once the transform is registered on this peer
  merged,     \* TRUE once the version declaring the field is merged
  stored,     \* the stored document value
  virtual,    \* a computed value a save wrote to storage, or None
  answer,     \* the last answer (read or update response), or None
  from,       \* the stored value that answer was computed from
  refd,       \* whether the last request referenced the field
  ran,        \* whether the last request ran the transform
  failed,     \* whether the last request failed on the transform's output
  steps       \* how many steps have run

vars == <<registered, merged, stored, virtual, answer, from, refd, ran, failed, steps>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ registered \in BOOLEAN
  /\ merged \in BOOLEAN
  /\ stored \in StoredValues
  /\ virtual \in Outputs \cup {None}
  /\ answer \in Outputs \cup {Error, None}
  /\ from \in StoredValues
  /\ refd \in BOOLEAN
  /\ ran \in BOOLEAN
  /\ failed \in BOOLEAN
  /\ steps \in 0..MaxSteps

\* Nothing synced yet, some document stored, and no answer.
Init ==
  /\ registered = FALSE
  /\ merged = FALSE
  /\ stored \in StoredValues
  /\ virtual = None
  /\ answer = None
  /\ from = stored
  /\ refd = FALSE
  /\ ran = FALSE
  /\ failed = FALSE
  /\ steps = 0

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* What a query answers for stored value v: the transform's output, or the
\* query error when the output does not fit and the kind is checked.
Answer(v) == IF CheckKind /\ Transform(v) = Bad THEN Error ELSE Transform(v)

\* Whether a request that references the field (r) runs its transform: with
\* the guard on only then, without it always.
Runs(r) == r \/ ~ComputeReferencedOnly

\* A request that runs the transform on stored value v fails when the output
\* is a query error.
Fails(r, v) == Runs(r) /\ Answer(v) = Error

\* The sync step registers the transform it fetched.
FetchTransform ==
  /\ Step
  /\ registered' = TRUE
  /\ UNCHANGED <<merged, stored, virtual, answer, from, refd, ran, failed>>

\* The sync step merges the version; with the guard on, only after the fetch.
Merge ==
  /\ Step
  /\ registered \/ ~FetchBeforeMerge
  /\ merged' = TRUE
  /\ UNCHANGED <<registered, stored, virtual, answer, from, refd, ran, failed>>

\* A reader, whose request references the field or not (r), computes the
\* field from the document it reads when it runs the transform; only a
\* request that references the field answers it.
Read(r) ==
  /\ Step
  /\ merged /\ registered
  /\ refd' = r
  /\ ran' = Runs(r)
  /\ failed' = Fails(r, stored)
  /\ answer' = IF r THEN Answer(stored) ELSE answer
  /\ from' = IF r THEN stored ELSE from
  /\ UNCHANGED <<registered, merged, stored, virtual>>

\* A writer updates the document to v, its response referencing the field or
\* not (r). The update read the document first, computing the field from the
\* old value; its response recomputes it from v unless the guard is off. A
\* save without the guard also writes the field. An update whose response
\* fails writes nothing.
Update(v, r) ==
  /\ Step
  /\ merged /\ registered
  /\ v \in StoredValues
  /\ refd' = r
  /\ ran' = Runs(r)
  /\ failed' = Fails(r, v)
  /\ stored' = IF failed' THEN stored ELSE v
  /\ answer' = IF ~r THEN answer
               ELSE IF RecomputeAfterUpdate THEN Answer(v) ELSE Answer(stored)
  /\ from' = IF r THEN v ELSE from
  /\ virtual' = IF SkipVirtualOnSave THEN virtual ELSE Transform(stored)
  /\ UNCHANGED <<registered, merged>>

Next ==
  \/ FetchTransform
  \/ Merge
  \/ \E r \in BOOLEAN : Read(r)
  \/ \E v \in StoredValues, r \in BOOLEAN : Update(v, r)

Spec == Init /\ [][Next]_vars

\* A version is merged only after its transform is registered.
INV_TransformBeforeVersion == merged => registered

\* An answer is what the transform gives for the document it was read from.
INV_AnswerOfStored == answer \in {None, Error} \/ answer = Transform(from)

\* No computed value reaches storage.
INV_ReadNoWrite == virtual = None

\* No answer that misfits the declared kind is returned.
INV_KindFits == answer # Bad

\* A request that does not reference the field runs no transform.
INV_UnreferencedRunsNone == ~refd => ~ran

\* A request that does not reference the field is not failed by it.
INV_UnreferencedNotFailed == ~refd => ~failed

====
