---- MODULE QueryFunctionFields ----
\* The story, in plain words.
\*
\* A collection version declares a virtual field computed by a Lens transform.
\* A peer that syncs the version fetches the transform and merges the version;
\* only a merged version's field can be queried. A reader asks for the field:
\* the node reads the stored document, runs the transform on it and answers in
\* memory. A writer updates the stored document, and the update's response
\* carries the field too. A later mutation in the same request reads the
\* document the earlier mutation staged, computes the field from that staged
\* value, and decides its filter on it. A request may also leave the field
\* out: it neither selects, filters, orders, groups nor aggregates on it.
\*
\* A create's, an update's and an upsert's response carries the field too: the
\* written document is read back and the field computed from it.
\*
\* The collection may be gated by a policy: a scan reads every stored document,
\* then the permission filter drops the ones the caller may not read. A caller
\* who may not read a document must learn nothing of it, so an answer that
\* does not fit the kind must not carry its value (the guard is
\* `RedactHiddenOutput`: the error of a gated collection names no value).
\*
\* Who acts: the sync step that fetches the transform, the sync step that
\* merges the version, a writer, the commit of what it staged, a second writer
\* in the same request that filters on the field, and a reader.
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
\*      fetcher computes only those);
\*   6. an answer on a gated collection discloses the stored value of a
\*      document its caller may not read - INV_NoGatedDisclosure, for a misfit
\*      answer (the guard is `RedactHiddenOutput`) and for a failed transform
\*      (the guard is `RedactGuestError`: a redacted error names the field
\*      alone, never the value the guest quoted);
\*   7. a document its caller may not read is transformed - INV_NoHiddenTransform
\*      (the guard is `ComputeAfterPermission`: a gated collection's transform
\*      runs above the permission filter, on an admitted document, so a hidden
\*      document's transform never runs and can neither fail the request nor
\*      decide a condition on its field);
\*   8. an update whose response failed commits - INV_FailedWriteRollsBack, and
\*      a committed update answers a failure - the commit decision is taken
\*      from the response the update actually produces (the guard is
\*      `DeriveCommitFromResponse`, so the two cannot disagree);
\*   9. a later mutation's filter reads the committed document where an earlier
\*      mutation of the same request staged one - INV_FilterReadsStaged (the
\*      guard is `FilterReadsStaged`: the filter computes from the staged
\*      document, not from what storage still holds);
\*  10. a top-level aggregate answers an admitted document of a gated
\*      collection without its computed field (SUM 0, MAX null) -
\*      INV_AnswerOfStored again (the guard is `ComputeOnAggregate`: an
\*      aggregate reads its documents with no permission filter above the
\*      scan, which computed nothing on a gated collection, so it computes the
\*      field itself on the documents its own access check admits);
\*  11. a later write compares against an obsolete committed value and loses
\*      an accepted replacement - INV_StageMatchesLastWrite (the guard is
\*      `CompareStagedTarget`: compare against the latest staged document);
\*  12. a later mutation computes its field but ignores whether its predicate
\*      matches - INV_FilterDecision (the guard is `CheckLaterPredicate`);
\*  13. a denied document stages a write, including when no response field is
\*      selected - INV_HiddenNoWrite (`ComputeAfterPermission` retains admission).
\*
\* The predicate split has its algebraic law in the Lean model
\* (QueryFunctionFields.lean `partition_preserves`: splitting a conjunction
\* into the conditions evaluated before and after the computation decides the
\* same documents when the early conditions are stable under computation;
\* an `_or` is never split, because splitting one would add a conjunct).
\* INV_FilterReadsStaged is the execution-stage correspondence: the
\* conditions deferred above the compute point read the same document the
\* stored ones were read from.
\*
\* Each guard has a RED configuration that turns it off and must violate the
\* invariant it names.
\*
\* Rust: crates/database/db/src/read/lensed/functions.rs
\* apply_function_fields; crates/database/db/src/write/autocommit/update.rs
\* run_update_attempt; crates/building-blocks/document/src/document.rs
\* stored fields of a save; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs
\* sync (sync_lens before merge_schema_history);
\* crates/engine/query/src/plan/function_field.rs AuthorizedFunctionFields,
\* AuthorizedFunctionFieldsHandle (Arc on native, Rc on the one WASM executor;
\* the immutable record's sharing changes no admission or computed value),
\* declared_function_fields and extend_mapping, and
\* crates/engine/query/src/plan/permission_filter.rs PermissionFilterNode::next
\* (the one compute point: a gated collection's transform runs above the
\* permission filter, on an admitted document, from the stored inputs the scan
\* carried);
\* crates/database/db/src/read/lensed/autocommit/mod.rs
\* LensedAutoCommitFetcher::open_raw_collection_stream and open_raw_index_stream
\* (a collection with function fields falls back to the computing path; the
\* raw stream only returns stored values, and the gate uses its own snapshot);
\* crates/engine/query/src/runner/plan.rs split_function_field_filter_parts,
\* split_function_field_filter_parts_with_aliases, partition_conditions,
\* selected_aliases, recheck_filter and materialized_mapping (a condition on
\* the field decides above the filter, an `_alias` naming one too, a write that
\* named its documents by ID evaluates the whole predicate, and a materialized
\* row carries every stored field from one snapshot);
\* crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
\* and crates/engine/query/src/planner/joins/child_plan.rs
\* build_relation_child_plan (a child collection computes in its own permission
\* filter, and its index and scan read stored conditions alone);
\* crates/engine/query/src/runner/mutation_inputs.rs resolve_filter_to_doc_ids
\* (a collection with no policy computes at the read it decides on);
\* crates/engine/query/src/function_fields.rs FunctionFields::of_select and
\* crates/engine/query/src/runner/query/select.rs execute_select_internal
\* (the scope a request reads with);
\* crates/engine/query/src/runner/prepare_fetcher.rs PreparationFetcher
\* (staged documents read through that scope);
\* crates/engine/query/src/runner/explain/execute.rs execute_explain_with_vars
\* (execute explain uses the same scope);
\* apply_function_fields_authorized (a gated collection's type or guest error
\* omits the value; apply_function_fields picks the redaction from the
\* collection's policy); crates/engine/query/src/plan/permission_filter.rs
\* PermissionFilterNode::next (the one compute point, above the admission);
\* crates/engine/query/src/plan/mutation/response_fields.rs
\* fill_response_function_fields (a create's and an upsert's response reads the
\* written document, as an update's does);
\* crates/engine/query/src/function_fields.rs collect_select (a `_join`'s `on`
\* pairs are references);
\* crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate
\* (a gated collection's aggregate computes after its own access check, on
\* the admitted documents alone);
\* crates/engine/query/src/runner/version.rs render_historical_relation (a
\* relation of a CID read computes on the related document once it is
\* admitted, also when the parent version recorded no cutoff).
EXTENDS Naturals

CONSTANTS
  S1, S2, S3, S4,       \* the values a stored document may hold
  O1, O2,               \* the transform's outputs for S1 and S2, of the kind
  Bad,                  \* its output for S3, which does not fit the kind
  Error,                \* the query error a misfit answer becomes
  None,                 \* stands for "no answer yet"
  MaxSteps,             \* how many steps a run takes (bounds TLC)
  FetchBeforeMerge,     \* guard 1
  RecomputeAfterUpdate, \* guard 2
  SkipVirtualOnSave,    \* guard 3
  CheckKind,            \* guard 4
  ComputeReferencedOnly, \* guard 5
  RedactHiddenOutput,   \* guard 6a: a misfit answer names no value
  RedactGuestError,     \* guard 6b: a failed transform names no guest text
  ComputeAfterPermission, \* guard 7
  DeriveCommitFromResponse, \* guard 8
  FilterReadsStaged,    \* guard 9
  ComputeOnAggregate,   \* guard 10
  CompareStagedTarget,  \* guard 11: compare against the latest staged document
  CheckLaterPredicate,  \* guard 12: record the actual later filter decision
  Guest,                \* the sentinel a failed transform answers instead
  Misfit,               \* the answer a failed transform becomes
  Missing               \* what a read folds when it computed no field

\* The values a stored document may hold. S4 is a document whose transform
\* fails, as one missing a field its transform reads does.
StoredValues == {S1, S2, S3, S4}

\* The transform: a deterministic function of the stored value. It fails for
\* S4 rather than answering.
Transform(v) ==
  CASE v = S1 -> O1 [] v = S2 -> O2 [] v = S3 -> Bad [] OTHER -> Guest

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
  gated,      \* whether the collection is gated by a policy
  hidden,     \* whether the document scanned is one the caller may not read
  hidden_ran, \* whether a transform ran on a document the caller may not read
  disclosed,  \* the stored value or guest detail an answer disclosed, or None
  staged,     \* the document an earlier statement of the request staged, or None
  committed,  \* whether the last update committed what it staged
  write_failed, \* whether the last update's own response failed
  filter_from, \* the document a later filter computed the field from, or None
  durable_failed, \* whether Commit actually published a failed statement
  expected_stage, \* the latest successful authorized write's value
  filter_goal, \* the output a later predicate matches
  filter_match, \* the actual outcome of that predicate
  steps       \* how many steps have run

vars == <<registered, merged, stored, virtual, answer, from, refd, ran, failed, gated, hidden, hidden_ran, disclosed, staged, committed, write_failed, filter_from, durable_failed, expected_stage, filter_goal, filter_match, steps>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ registered \in BOOLEAN
  /\ merged \in BOOLEAN
  /\ stored \in StoredValues
  /\ virtual \in Outputs \cup {Guest, None}
  /\ answer \in Outputs \cup {Error, Misfit, Missing, None}
  /\ from \in StoredValues
  /\ refd \in BOOLEAN
  /\ ran \in BOOLEAN
  /\ failed \in BOOLEAN
  /\ gated \in BOOLEAN
  /\ hidden \in BOOLEAN
  /\ hidden_ran \in BOOLEAN
  /\ disclosed \in StoredValues \cup {None}
  /\ staged \in StoredValues \cup {None}
  /\ committed \in BOOLEAN
  /\ write_failed \in BOOLEAN
  /\ filter_from \in StoredValues \cup {None}
  /\ durable_failed \in BOOLEAN
  /\ expected_stage \in StoredValues
  /\ filter_goal \in {O1, O2, None}
  /\ filter_match \in BOOLEAN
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
  /\ gated \in BOOLEAN
  /\ hidden \in BOOLEAN
  /\ hidden_ran = FALSE
  /\ disclosed = None
  /\ staged = None
  /\ committed = FALSE
  /\ write_failed = FALSE
  /\ filter_from = None
  /\ durable_failed = FALSE
  /\ expected_stage = stored
  /\ filter_goal = None
  /\ filter_match = FALSE
  /\ steps = 0

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* What a query answers for stored value v: the transform's output, or the
\* query error when the output does not fit and the kind is checked.
Answer(v) ==
  IF Transform(v) = Guest THEN Misfit
  ELSE IF CheckKind /\ Transform(v) = Bad THEN Error
  ELSE Transform(v)

\* Whether an answer is a failure: a misfit output's query error, or a failed
\* transform's answer.
Failure(a) == a \in {Error, Misfit}

\* Whether a request that references the field (r) runs its transform: with
\* the guard on only then, without it always.
Runs(r) == r \/ ~ComputeReferencedOnly

\* A request that runs the transform on stored value v fails when the output
\* is a query error.
Fails(r, v) == Runs(r) /\ Failure(Answer(v))

\* Whether this request transforms a document the caller may not read: only
\* without the guard, on a gated collection, once it reaches that document.
TransformsHidden(r) == gated /\ hidden /\ Runs(r) /\ ~ComputeAfterPermission

\* Whether this run reaches the document at all. On a gated collection with the
\* guard on, the permission filter drops a document the caller may not read
\* before the transform runs, so the run neither computes it nor answers it;
\* without the guard, and on a collection with no policy, every document is
\* admitted.
Admitted == ~gated \/ ~hidden \/ ~ComputeAfterPermission

\* What an answer discloses of a document: on a gated collection a misfit
\* answer carries the stored value unless `RedactHiddenOutput`, and a failed
\* transform carries what the guest said unless `RedactGuestError`.
Discloses(v) ==
  IF ~gated THEN None
  ELSE IF Answer(v) = Error /\ ~RedactHiddenOutput THEN v
  ELSE IF Answer(v) = Misfit /\ ~RedactGuestError THEN v
  ELSE None

\* The sync step registers the transform it fetched.
FetchTransform ==
  /\ Step
  /\ registered' = TRUE
  /\ UNCHANGED <<merged, stored, virtual, answer, from, refd, ran, failed, gated, hidden, hidden_ran, disclosed, staged, committed, write_failed, filter_from, durable_failed, expected_stage, filter_goal, filter_match>>

\* The sync step merges the version; with the guard on, only after the fetch.
Merge ==
  /\ Step
  /\ registered \/ ~FetchBeforeMerge
  /\ merged' = TRUE
  /\ UNCHANGED <<registered, stored, virtual, answer, from, refd, ran, failed, gated, hidden, hidden_ran, disclosed, staged, committed, write_failed, filter_from, durable_failed, expected_stage, filter_goal, filter_match>>

\* A reader, whose request references the field or not (r), computes the
\* field from the document it reads when it runs the transform; only a
\* request that references the field answers it.
Read(r) ==
  /\ Step
  /\ merged /\ registered
  /\ refd' = r
  /\ ran' = (Runs(r) /\ Admitted)
  /\ failed' = (Admitted /\ Fails(r, stored))
  /\ answer' = IF r /\ Admitted THEN Answer(stored) ELSE None
  /\ from' = IF r /\ Admitted THEN stored ELSE from
  /\ disclosed' = IF r /\ Admitted THEN Discloses(stored) ELSE None
  /\ hidden_ran' = (hidden_ran \/ TransformsHidden(r))
  /\ UNCHANGED <<registered, merged, stored, virtual, gated, hidden, staged, committed, write_failed, filter_from, durable_failed, expected_stage, filter_goal, filter_match>>

\* A writer updates the document to v, its response referencing the field or
\* not (r). The update read the document first, computing the field from the
\* old value; its response recomputes it from v unless the guard is off. A
\* save without the guard also writes the field. An update whose response
\* fails writes nothing. Boolean right-hand sides are parenthesized so they
\* assign a value rather than accidentally restricting which actions exist.
Update(v, r) ==
  /\ Step
  /\ merged /\ registered
  /\ v \in StoredValues
  /\ LET prior == IF CompareStagedTarget /\ staged # None THEN staged ELSE stored
         runs == Runs(r) /\ Admitted
         a == IF ~r \/ ~Admitted THEN None
               ELSE IF RecomputeAfterUpdate THEN Answer(v) ELSE Answer(prior)
         fails == r /\ Admitted /\ Failure(a)
     IN /\ refd' = r
        /\ ran' = runs
        /\ failed' = fails
        \* The commit decision is taken from the response the update answers;
        \* with the guard off it commits whatever that response says.
        /\ write_failed' = fails
        /\ committed' = IF DeriveCommitFromResponse THEN ~fails ELSE TRUE
        /\ answer' = a
        /\ from' = IF r /\ Admitted THEN v ELSE from
        /\ virtual' = IF SkipVirtualOnSave THEN virtual ELSE Transform(stored)
        /\ disclosed' = IF r /\ Admitted THEN Discloses(v) ELSE disclosed
        /\ hidden_ran' = (hidden_ran \/ TransformsHidden(r))
        \* Only an admitted, successful update stages its document: a write
        \* the permission filter denies never reaches storage, which is why
        \* the Rust path checks Read before Update.
        /\ staged' = IF Admitted /\ (~fails \/ ~DeriveCommitFromResponse) /\ v # prior THEN v ELSE staged
        \* Record the accepted write independently, so a stale comparison cannot hide it.
        /\ expected_stage' = IF Admitted /\ ~fails THEN v ELSE expected_stage
        \* A write ends the filter's stage, so the filter's record is cleared.
        /\ filter_from' = None
        \* The write stages its document; committing it is a step of its own.
        /\ UNCHANGED <<registered, merged, stored, gated, hidden, durable_failed, filter_goal, filter_match>>

\* What an update staged becomes the committed document.
Commit ==
  /\ Step
  /\ staged # None
  /\ committed
  /\ stored' = staged
  \* This records publication, not merely an update's intention to commit.
  /\ durable_failed' = (durable_failed \/ write_failed)
  /\ UNCHANGED <<registered, merged, virtual, answer, from, refd, ran, failed, gated, hidden, hidden_ran, disclosed, staged, committed, write_failed, filter_from, expected_stage, filter_goal, filter_match>>

\* A later mutation of the same request filters on the field, computing from
\* the document an earlier one staged (or, without the guard, from what
\* storage still holds).
LaterFilter(goal) ==
  /\ Step
  /\ merged /\ registered
  /\ staged # None
  /\ LET source == IF FilterReadsStaged THEN staged ELSE stored
         a == IF Admitted THEN Answer(source) ELSE answer
     IN /\ refd' = TRUE
        /\ ran' = Admitted
        /\ answer' = a
        /\ failed' = (Admitted /\ Failure(a))
        /\ from' = IF Admitted THEN source ELSE from
        /\ filter_from' = IF Admitted THEN source ELSE filter_from
        \* Match both the staged-only and committed-only values, not just their inputs.
        /\ filter_goal' = IF Admitted THEN goal ELSE None
        /\ filter_match' = (Admitted /\ (IF CheckLaterPredicate THEN a = goal ELSE TRUE))
        /\ hidden_ran' = (hidden_ran \/ (gated /\ hidden /\ Admitted))
        /\ disclosed' = IF Admitted THEN Discloses(source) ELSE disclosed
        /\ UNCHANGED <<registered, merged, stored, virtual, gated, hidden, staged, committed, write_failed, durable_failed, expected_stage>>

\* A top-level aggregate, referencing the field or not (r), reads every stored
\* document with no permission filter above the scan, checks each document's
\* access itself and folds the admitted ones. A scan computes the field unless
\* the collection is gated and computes after the permission check; then only
\* the aggregate computes it, after its own check, and without the guard it
\* folds the field as absent.
Aggregate(r) ==
  /\ Step
  /\ merged /\ registered
  /\ LET admitted == ~gated \/ ~hidden
         atScan == ~gated \/ ~ComputeAfterPermission
         runs == Runs(r) /\ (atScan \/ (admitted /\ ComputeOnAggregate))
         a == IF ~r \/ ~admitted THEN answer
              ELSE IF runs THEN Answer(stored) ELSE Missing
     IN /\ refd' = r
        /\ ran' = runs
        /\ failed' = (runs /\ Failure(Answer(stored)))
        /\ answer' = a
        /\ from' = IF r /\ admitted THEN stored ELSE from
        /\ disclosed' = IF r /\ admitted /\ runs THEN Discloses(stored) ELSE disclosed
        /\ hidden_ran' = (hidden_ran \/ TransformsHidden(r))
        /\ UNCHANGED <<registered, merged, stored, virtual, gated, hidden, staged, committed, write_failed, filter_from, durable_failed, expected_stage, filter_goal, filter_match>>

\* Who may act next: any actor, in any order, one step at a time. The sync
\* fetch, the sync merge and the commit are single steps; a reader and an
\* aggregate run with the field referenced or not (`\E r \in BOOLEAN`), and
\* so does a writer, which may also choose which stored value to write (`\E v
\* \in StoredValues`). Every interleaving of those steps is a behaviour, so a
\* guard that only bites in one order of them is still found.
Next ==
  \/ FetchTransform
  \/ Commit
  \/ \E goal \in {O1, O2} : LaterFilter(goal)
  \/ Merge
  \/ \E r \in BOOLEAN : Read(r)
  \/ \E r \in BOOLEAN : Aggregate(r)
  \/ \E v \in StoredValues, r \in BOOLEAN : Update(v, r)

\* The run starts from `Init` and then takes any number of `Next` steps; a
\* step that leaves every variable unchanged is allowed, which is why a
\* property that only fails after a particular sequence of actors is still
\* reachable. `MaxSteps` bounds the run so TLC terminates.
Spec == Init /\ [][Next]_vars

\* A version is merged only after its transform is registered.
INV_TransformBeforeVersion == merged => registered

\* An answer is what the transform gives for the document it was read from.
INV_AnswerOfStored == answer \in {None, Error, Misfit} \/ answer = Transform(from)

\* No computed value reaches storage.
INV_ReadNoWrite == virtual = None

\* No answer that misfits the declared kind is returned.
INV_KindFits == answer # Bad

\* A request that does not reference the field runs no transform.
INV_UnreferencedRunsNone == ~refd => ~ran

\* A request that does not reference the field is not failed by it.
INV_UnreferencedNotFailed == ~refd => ~failed

\* A gated collection's answer discloses no stored value.
INV_NoGatedDisclosure == disclosed = None

\* A document the caller may not read is never transformed.
INV_NoHiddenTransform == ~hidden_ran

\* An update whose response failed commits nothing, and a committed update
\* answers a success: both decisions come from the response it publishes.
INV_FailedWriteRollsBack == ~durable_failed

\* A later mutation's filter computes from the document an earlier statement
\* of the same request staged.
INV_FilterReadsStaged == filter_from # None => filter_from = staged

\* The latest successful authorized statement remains the transaction's current value.
INV_StageMatchesLastWrite == expected_stage = IF staged = None THEN stored ELSE staged

\* A later predicate must decide on the staged value, not select every computed row.
INV_FilterDecision == filter_from # None => filter_match = (Answer(staged) = filter_goal)

\* A hidden document can never stage a write, regardless of response selection.
INV_HiddenNoWrite == gated /\ hidden => staged = None

====
