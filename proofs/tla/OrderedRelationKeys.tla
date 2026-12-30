------------------------ MODULE OrderedRelationKeys ------------------------
\* A publisher allows one post per author, including posts already on file.
\* The post stores an ID, not the joined author. The index must follow that ID.
\* An old object index may still contain null entries and an obsolete cursor.
\* Clear only its entries and start a strict build before calling it ready.
\* Rust: crates/database/db/src/index/ordered.rs resolve_column, resolve_ordered_fields, resolve_declared_fields;
\* crates/database/db/src/collection/ops/add/existing.rs Sorted::new;
\* crates/database/db/src/collection/ops/create.rs DB::create_collection_with_txn;
\* crates/database/db/src/index/create.rs DB::stage_index_definition, DB::reconcile_ordinary_index;
\* crates/database/db/src/index/in_txn.rs DB::create_index_in;
\* crates/database/db/src/collection/ops/mod.rs DB::load_collections;
\* crates/database/db/src/index/relation_repair.rs DB::repair_relation_indexes, DB::repair_activated_indexes;
\* crates/database/db/src/index/manager/mod.rs IndexManager::index_batch_from;
\* crates/database/db/src/index/duplicate.rs refuse_duplicate_index;
\* crates/database/db/src/index/manager/value_extraction.rs IndexManager::index_update;
\* crates/database/db/src/index/backfill.rs DB::backfill_index.
EXTENDS Naturals, Sequences
CONSTANT Fault \* A red configuration breaks one decision, named by its switch.
VARIABLES path, field, pair, phase, key, pages, cursor, owners, result \* Remember the request, the persisted definition, old pages, cursor, ownership and outcome.
input == <<path, field, pair>> \* The fields identifying each experiment never change.
Bad == {"List", "Reverse", "Virtual", "Missing", "Backing", "Kind", "Owner", "Stored", "Identity"} \* A list, a reverse object, its ID and a missing local field are different refusals.
Unrelated == {"List", "Reverse", "Virtual", "Missing"} \* None identifies a local primary object.
Broken == Bad \ Unrelated \* Identified primary objects with unusable backing metadata.
Routes == {"Create", "Txn", "Restore", "Ensure", "Manager", "Activate", "Schema"} \* The normal entry points share the same key resolution.
Pairs == {<<1,1>>, <<1,2>>, <<0,0>>} \* The two posts can share an ID, refer to different users, or both omit the link.
\* Each case chooses the two posts before running any code.
Init == /\ path \in Routes \cup {"Open", "Future", "Failed", "Vector", "Text", "Denied", "Duplicate", "Match", "Write", "Keep", "Staged", "Name", "Taken", "Move"} \* Try each entry point, refusal and repair.
        /\ field \in (CASE path = "Open" -> Bad \cup {"object", "id"} \* Inspect stored definitions.
                        [] path = "Activate" -> Bad \cup {"object"} \* Also check inactive versions.
                        [] path = "Write" -> {"id"} \* A request after a successful unique build.
                        [] path = "Create" -> Bad \cup {"object", "id"} \* Include each refusal.
                        [] path = "Denied" -> {"Reverse"} \* A permission error must win.
                        [] path = "Taken" -> {"Missing"} \* A duplicate name hides the bad column.
                        [] OTHER -> {"object"}) \* Exercise every alternate entry point.
        /\ pair \in (IF path = "Move" THEN {<<1,2>>} ELSE Pairs) \* On update, these are the old and new IDs of one post.
        /\ phase = "check" /\ key = field \* Start with the requested spelling.
        /\ pages = (IF path = "Open" THEN 2 ELSE 0) \* Two old pages allow a restart midway.
        /\ cursor = (IF path = "Open" THEN 1 ELSE 0) \* A stopped build had passed post one.
        /\ owners = (IF path = "Move" THEN {pair[1]} ELSE {}) /\ result = "pending" \* An update starts with the old author's key.
\* Only a relation object needs rewriting. The fault can skip one route independently.
Physical == IF field = "object" /\ Fault # path THEN "id" \* Follow an object only on the resolved path.
            ELSE IF Fault = "Explicit" /\ field = "id" THEN "wrapped" ELSE field \* Do not wrap an existing ID twice.
\* A refusal or an unchanged definition is terminal, with no new build.
Stop(answer) == /\ phase' = "done" /\ result' = answer \* Report what the caller sees.
                /\ UNCHANGED <<input, key, pages, cursor, owners>> \* No definition is staged.
\* Compare the resolved column, not the spelling the caller happened to choose.
Compare == IF (IF (Fault = "Compare" /\ path = "Duplicate") \/ (Fault = "Reuse" /\ path = "Match") \* Use the physical key for either comparison.
               THEN field ELSE Physical) = "id" \* Both comparisons must be on stored keys.
           THEN Stop(IF path = "Match" THEN "same" ELSE "duplicate") \* Reuse or refuse.
           ELSE Stop("different") \* The wrong comparison misses a matching index.
Begin == /\ phase' = (IF path = "Open" THEN "clear" ELSE "build") \* An index with old entries needs a clear; a new one can be built immediately.
         /\ key' = (IF path = "Open" THEN key ELSE Physical) \* Keep the old name until clear ends.
         /\ result' = (IF Fault = "Early" THEN "ready" ELSE "building") \* Never use partial keys.
         /\ UNCHANGED <<input, pages, cursor, owners>> \* Nothing has been indexed yet.
\* The two projected objects are both null, but the author changes from 1 to 2.
Move == /\ phase' = "done" /\ result' = "ready" \* A successful update must move ownership.
        /\ owners' = IF Fault = "Move" THEN owners ELSE (owners \ {pair[1]}) \cup {pair[2]} \* Do not skip the move just because the projections match.
        /\ UNCHANGED <<input, key, pages, cursor>> \* This is a direct write, not a rebuild.
\* Check authority, kind, local storage and duplicate definitions before doing any work.
Check == /\ phase = "check" \* Exactly once per request.
         /\ CASE path = "Denied" /\ Fault # "Auth" -> Stop("denied") \* Permission first.
              [] path = "Taken" /\ Fault # "Taken" -> Stop("taken") \* An explicit name already exists.
              [] path = "Move" -> Move \* Compare the stored inputs of the old and new post.
              [] path = "Future" /\ Fault # "Format" -> Stop("unreadable") \* Before any write.
              [] path \in {"Vector", "Text"} /\ Fault # path -> Stop("other") \* Their own rules.
              [] path = "Failed" /\ Fault # "Retry" -> Stop("failed") \* Keep an existing refusal.
              [] path = "Open" /\ field = "id" /\ Fault # "Scope" -> Stop("unchanged") \* Already physical.
              [] path \in {"Open", "Activate"} /\ field \in Unrelated /\ Fault # "Legacy" -> Stop("unchanged") \* Do not reinterpret old non-local declarations.
              [] path = "Keep" -> Stop(IF Physical = "id" THEN "same" ELSE "different") \* Repeating the SDL compares stored terms.
              [] path = "Staged" -> Stop(IF Fault = "Staged" THEN "stale" ELSE "duplicate") \* The transaction must read its own build action.
              [] path = "Name" -> Stop(IF Physical = "id" THEN "named" ELSE "misnamed") \* Generate a name from the resolved key.
              [] field \in Bad /\ (path # "Create" \/ Fault # field) \* No fabricated nulls.
                 /\ (path # "Denied" \/ Fault = "Auth") \* Do not inspect denied requests first.
                 /\ (path \notin {"Open", "Activate"} \/ field \in Broken \/ Fault = "Legacy") -> \* Existing non-local declarations are outside repair.
                   Stop(IF path \in {"Open", "Activate"} THEN \* Keep the old index droppable, but never ready.
                          (IF (path = "Open" /\ Fault = "Quarantine") \/ (path = "Activate" /\ Fault = "Inactive") \* Each path has its own failure to quarantine.
                           THEN "ready" ELSE "failed") \* Flag the old definition as unusable.
                        ELSE IF field = "Missing" THEN "unknown" ELSE "unsupported") \* Distinct reasons.
              [] path \in {"Match", "Duplicate"} -> Compare \* No new action for a duplicate.
              [] OTHER -> Begin \* The request or old definition needs a build.
\* Removing a page commits the removal. A restart sees the same remaining work.
Clear == /\ phase = "clear" /\ pages > 0 \* Select only the affected index.
         /\ pages' = (IF Fault = "Clear" /\ pages = 1 THEN 1 ELSE pages - 1) \* Delete every page.
         /\ phase' = (IF pages = 1 THEN "build" ELSE "clear") \* Only after every page.
         /\ cursor' = (IF pages = 1 /\ Fault # "Reset" THEN 0 ELSE cursor) \* Discard old progress.
         /\ key' = (IF pages = 1 \/ Fault = "Marker" THEN Physical ELSE key) \* Same commit as the new action.
         /\ UNCHANGED <<input, result, owners>> \* The build is still not ready.
Value == IF key = "id" THEN pair[cursor+1] ELSE 0 \* A missing author is per-document. A populated key is shared across posts.
Breaks(build, write) == Fault = (IF path = "Write" THEN write ELSE build) \* A later write and a backfill have separate failure paths.
\* The empty key cannot conflict, and distinct owners must not conflict either.
Clash == /\ (Value \in owners \/ (owners # {} /\ Breaks("Distinct", "WriteDistinct"))) \* A value must already have an owner.
         /\ (Value # 0 \/ Breaks("Null", "WriteNull")) \* Separate posts may omit their authors.
         /\ ~Breaks("Unique", "WriteUnique") \* The strict check applies during and after the build.
\* Commit one term or settle the first genuine duplicate as a failed build.
Build == /\ phase = "build" /\ cursor < 2 \* Read the next post.
         /\ owners' = (IF Clash THEN owners ELSE owners \cup {Value}) \* A conflict gives no claim.
         /\ cursor' = cursor + 1 \* Move past this document.
         /\ phase' = (IF cursor = 1 THEN "done" ELSE "build") \* Two documents total.
         /\ result' = (IF Clash THEN (IF path = "Write" THEN "rejected" ELSE "failed") \* A conflict rejects a write or fails the build.
                       ELSE IF cursor = 1 THEN "ready" ELSE result) \* Only the final successful step makes an index ready.
         /\ UNCHANGED <<input, pages, key>> \* Never change columns between batches.
Next == Check \/ Clear \/ Build \* Terminal outcomes have no further steps. Each transition does real work.
INV_Progress == phase = "done" \/ ENABLED Next \* Every unfinished request has a next step.
\* A bad key must fail before a definition, ID or action is staged.
Refused(k) == path = "Create" /\ field = k /\ phase # "check" => \* Inspect what the caller saw after validation.
                result = (IF k = "Missing" THEN "unknown" ELSE "unsupported") \* An unknown name differs from an unavailable relation.
INV_List == Refused("List") \* A list of joined documents has no stored term.
INV_Reverse == Refused("Reverse") \* A reverse object lives on the opposite collection.
INV_Virtual == Refused("Virtual") \* The virtual reverse ID cannot masquerade as a scalar.
INV_Missing == Refused("Missing") \* An unknown name, including an underscore name, cannot be indexed.
INV_Backing == Refused("Backing") \* Even a primary object must have its matching stored ID.
INV_Kind == Refused("Kind") \* A field with the right spelling but a non-ID kind cannot back an object.
INV_Owner == Refused("Owner") \* The backing ID itself must belong to a primary field.
INV_Stored == Refused("Stored") \* An empty storage identifier cannot hold a value.
INV_Identity == Refused("Identity") \* A similarly named key of another relation cannot stand in for this one.
INV_Explicit == path = "Create" /\ field = "id" /\ phase = "build" => key = "id" \* An explicit physical spelling is not wrapped a second time.
INV_Auth == path = "Denied" /\ phase # "check" => result = "denied" \* Permission refusals precede relation validation.
INV_Taken == path = "Taken" /\ phase = "done" => result = "taken" \* The unknown field must not mask the name error.
INV_Move == path = "Move" /\ phase = "done" => owners = {2} \* Alice is free; Bob is now reserved.
INV_Vector == path = "Vector" /\ phase # "check" => result = "other" \* A vector request must stay on its own path.
INV_Text == path = "Text" /\ phase # "check" => result = "other" \* A full-text request must stay on its own path.
INV_Retry == path = "Failed" /\ phase # "check" => result = "failed" \* A failed index is not retried by another open.
INV_Scope == path = "Open" /\ field = "id" /\ phase # "check" => result = "unchanged" \* Reopening a corrected index must leave it alone.
INV_Format == path = "Future" /\ phase # "check" => result = "unreadable" \* Refuse a newer format before writing an action.
INV_Inactive == path = "Activate" /\ field \in Broken /\ phase # "check" => result = "failed" \* A version switch cannot revive a primary without storage.
INV_Quarantine == path = "Open" /\ field \in Broken /\ phase # "check" => result = "failed" \* Mark a broken primary failed rather than ready.
INV_Legacy == path \in {"Open", "Activate"} /\ field \in Unrelated /\ phase # "check" => result = "unchanged" \* Leave unrelated old definitions alone.
INV_Keep == path = "Keep" /\ phase # "check" => result = "same" \* The stored relation is the same when redeclared.
INV_Staged == path = "Staged" /\ phase # "check" => result = "duplicate" \* A pending action is not a stale cache error.
INV_Name == path = "Name" /\ phase # "check" => result = "named" \* Both spellings have the ID-based name.
INV_Reuse == path = "Match" /\ phase # "check" => result = "same" \* Reconciliation reuses a stable name when both spellings resolve alike.
INV_Compare == path = "Duplicate" /\ phase # "check" => result = "duplicate" \* A second request for the same definition is refused.
Resolved(p) == path = p /\ field = "object" /\ phase = "build" => key = "id" \* Each path must use the stored ID when it starts building.
INV_Create == Resolved("Create") \* Ordinary create resolves its field.
INV_Schema == Resolved("Schema") \* Direct schema storage keeps the physical key too.
INV_Txn == Resolved("Txn") \* A transaction sees the same column.
INV_Restore == Resolved("Restore") \* A restored definition cannot bypass resolution.
INV_Ensure == Resolved("Ensure") \* A newly ensured index uses the ID too.
INV_Manager == Resolved("Manager") \* A directly supplied object is read through the ID, not as null.
INV_Activate == Resolved("Activate") \* Activating an older version resolves the same column.
INV_Open == Resolved("Open") \* A restart rebuilds the corrected term.
INV_Marker == phase = "clear" => key = "object" \* While work remains, a restart must still recognize this old definition.
INV_Clear == phase = "build" => pages = 0 \* The old null entries must all go first.
INV_Reset == phase = "build" /\ owners = {} => cursor = 0 \* The first build step cannot skip any post covered only by stale nulls.
INV_Early == phase \in {"clear", "build"} => result = "building" \* No partially cleared or populated index is ready.
INV_Unique == phase = "done" /\ path # "Write" /\ owners # {} /\ pair = <<1,1>> => result = "failed" \* Only the actual non-null duplicate pair must fail.
INV_Null == phase = "done" /\ path # "Write" /\ owners # {} /\ pair = <<0,0>> => result = "ready" \* Missing authors can coexist during a build.
INV_Distinct == phase = "done" /\ path # "Write" /\ owners # {} /\ pair = <<1,2>> => result = "ready" \* Different authors can coexist during a build.
INV_WriteUnique == phase = "done" /\ path = "Write" /\ pair = <<1,1>> => result = "rejected" \* After a successful build a conflict rejects the write rather than failing the index.
INV_WriteNull == phase = "done" /\ path = "Write" /\ pair = <<0,0>> => result = "ready" \* Later posts may omit their author too.
INV_WriteDistinct == phase = "done" /\ path = "Write" /\ pair = <<1,2>> => result = "ready" \* A later post with a different author succeeds.
=============================================================================
