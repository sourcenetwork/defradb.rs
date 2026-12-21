---------------------------- MODULE JsonDepth ----------------------------
\* A writer or new block reader checks every edit before publishing. A delete
\* opens no containers. A legacy field too deep to expand keeps its bytes;
\* its reader can still ask for the name or another row, or replace the field.
\* Only a block published and owned by this document can bypass admission.
\* These are abstract measured depths, not JSON documents or encoded payloads.
\* A create starts from a value, never an operand prepared against an old state.
\* Moving a sibling's index keys or removing a document needs only its owned keys.
\* A peer's valid patch may still leave the indexed field too deep to read.
\* It can be tried again after a replacement; its own bytes are not at fault.
\* Rust: document/src/document.rs (set, edit, check_create_ops), document/src/encoding.rs
\* (check_value_depth, check_edit_depths), defra-core/src/json_crdt.rs
\* (encode_ops, encode_write, decode_ops, Index::build, Frontier::materialize, replay),
\* crdt/src/field/json.rs (block_ops, JsonField::materialize, JsonField::write_data,
\* JsonField::effect), query/src/document/convert.rs (document_to_plan_doc_with_status),
\* query/src/runner/plan.rs (doc_to_json),
\* db/src/block/builder/compute.rs (compute_document_blocks_with_inputs),
\* db/src/block/builder/write.rs (build_document_blocks),
\* db/src/block/builder/build.rs (build_blocks_from_document),
\* db/src/collection/value.rs (put_document_value),
\* db/src/index/manager/value_extraction.rs (previous_index_values, index_update,
\* check_opaque_columns, carry_index_values),
\* db/src/index/manager/deferred.rs (live_entry_keys),
\* db/src/index/deferred/record.rs (Frame::recorded, Frame::owns_legacy_key),
\* db/src/merge/merge_handler/composite_persist.rs (persist_merged_document, handle_deletion),
\* db/src/merge/merge_handler/error.rs (MergeError::disposition),
\* db/src/collection/ops/purge.rs (purge_rows),
\* db/src/read/versioned.rs (replay_document), and
\* db/src/merge/merge_handler/field_tagged.rs (merge_field_tagged).
EXTENDS Naturals

\* TLC walks a small boundary around Cap. Broken selects just one changed rule.
CONSTANTS Cap, Broken

\* The operation and before/after revision are enough to notice a leaked write.
VARIABLES phase, call, before, revision, result
vars == <<phase, call, before, revision, result>>

\* Include zero, the exact limit and one beyond, with nonzero path prefixes.
Counts == 0..(Cap + 1)
\* A map's suffix is 1, a set's is its value's depth. A delete has only metadata.
Call(k, first, path, suffix, prior, metadata, recorded) ==
  [kind |-> k, first |-> first, path |-> path, suffix |-> suffix, prior |-> prior,
   metadata |-> metadata, recorded |-> recorded]
\* The first edit and the last edit can independently sit either side of Cap.
Edits(k) == {c \in {Call(k, first, p, n, 0, 0, FALSE) :
  first \in {Cap, Cap + 1}, p, n \in Counts} : c.path + c.suffix <= Cap + 1}
\* Published histories and cached histories may carry the same measured depth.
Replays == {Call("replay", 0, n, 0, 0, 0, recorded) :
             n \in Counts, recorded \in BOOLEAN}
\* Legacy metadata and visible depth can independently sit outside the cap.
Legacy(k) == {Call(k, 0, 0, 0, visible, metadata, FALSE) :
              visible, metadata \in Counts}
Calls ==
  {Call("whole", 0, 0, n, 0, 0, FALSE) : n \in Counts}
  \cup UNION {Edits(k) : k \in {"paths", "encodeList", "encodeWrite", "decodeList", "decodeWrite"}}
  \cup Legacy("read") \cup Legacy("refine") \cup Replays
  \* A well-formed prepared operand is still not an initial value.
  \cup {Call("prepared", 0, 0, 0, 0, 0, FALSE)}
  \* Neither a sibling write nor removal asks to render the stored JSON.
  \cup Legacy("move") \cup Legacy("remove")
  \* Inspect an old position record before hiding or moving its entries.
  \cup {Call("position", 0, 0, 0, 0, 0, FALSE)}
  \* Unlike a sibling move, this patch changes the indexed bytes. It is shallow
  \* but leaves the old deep branch in place, if there was one.
  \cup Legacy("inlinePatch") \cup Legacy("deferredPatch")
  \cup {Call("delete", 0, 0, 0, 0, n, FALSE) : n \in Counts}
  \cup {Call("replace", 0, 0, n, Cap + 1, 0, FALSE) : n \in Counts}

\* Every edit must fit; one out-of-bounds member rejects the whole batch.
EditPeak(c) == IF c.first > c.path + c.suffix THEN c.first ELSE c.path + c.suffix
\* A patch needs the old value; an explicit assignment only needs its new value.
Depth(c) == IF c.kind \in {"read", "refine", "inlinePatch", "deferredPatch"}
            THEN c.prior ELSE EditPeak(c)

\* Both block layouts at each codec boundary call the same operation guard.
Gate(k) == CASE k \in {"encodeList", "encodeWrite"} -> "encode"
             [] k \in {"decodeList", "decodeWrite"} -> "decode"
             [] OTHER -> k
\* Codec encode and read are observations here; only applying a write can land it.
Writes(k) == k \in {"whole", "prepared", "paths", "decodeList", "decodeWrite", "refine",
                    "replace", "move", "remove", "delete", "inlinePatch", "deferredPatch"}
\* Bad incoming bytes will never change. A good patch blocked only by the
\* current index state can succeed unchanged once the old value is replaced.
Refusal(k) == CASE Gate(k) = "decode" -> "terminal"
                [] k \in {"inlinePatch", "deferredPatch"} -> "retryable"
                [] OTHER -> "refused"
\* An already published historical edit need not pass admission again.
Fits(c) == c.kind # "prepared" /\ (Depth(c) <= Cap \/ (c.kind = "replay" /\ c.recorded))
Admit(c) == IF Broken = "delete" /\ c.kind = "delete" THEN c.metadata <= Cap
            ELSE IF Broken = "replace" /\ c.kind \in {"replace", "move", "remove"}
                 THEN c.prior <= Cap
            ELSE Gate(c.kind) = Broken \/ Fits(c)

\* Three projections of the same scan: this field, its sibling, a different row.
\* Only the first asks for JSON that might have to report a depth error.
ReadResult(depth) == <<IF depth <= Cap THEN "value" ELSE "depth error", TRUE, TRUE>>
\* Each old key names an index and a document. The record for (1, 1) also
\* lists keys from a different index and from a different document.
Recorded == {<<1, 1>>, <<2, 1>>, <<1, 2>>}
\* Only entries matching both parts of the frame can be hidden or moved.
Owned == {key \in Recorded : key[1] = 1 /\ (Broken = "prefixOnly" \/ key[2] = 1)}
Outcome(c) ==
  IF c.kind = "read"
  THEN IF Broken = "read" /\ c.prior > Cap
       THEN <<"depth error", FALSE, FALSE>>
       ELSE ReadResult(IF Broken = "readMetadata" /\ c.metadata > c.prior
                       THEN c.metadata ELSE c.prior)
  ELSE IF c.kind = "position"
       \* Rejecting the record on its first foreign key also loses its own keys.
       THEN IF Broken = "rejectRecord" /\ Recorded # Owned THEN {} ELSE Owned
  ELSE IF Admit(c) THEN "accepted"
  \* The broken receiver discards a valid patch rather than trying it again.
  ELSE IF Broken = "retry" /\ Refusal(c.kind) = "retryable" THEN "terminal"
  ELSE Refusal(c.kind)
\* In the publish mutation, a valid first edit of a refused batch leaks through.
Spill(c) == Broken = "publish" /\ Gate(c.kind) \in {"paths", "decode"}
            /\ c.first <= Cap /\ ~Admit(c)

\* Start with a stored revision and no attempt in progress.
Init == /\ phase = "ready"
        /\ call = Call("whole", 0, 0, 0, 0, 0, FALSE)
        /\ before = 0
        /\ revision = 0
        /\ result = "pending"

\* Start another attempt against what is currently published. Choosing and
\* checking a candidate does not yet change the stored value.
Begin == /\ phase \in {"ready", "done"}
         /\ \E c \in Calls: call' = c
         /\ before' = revision
         /\ phase' = "checking"
         /\ result' = "pending"
         /\ UNCHANGED revision

\* Publish only after admission; toggle a bounded revision to make every
\* publication observable without modeling the JSON CRDT merge again.
Finish == /\ phase = "checking"
          /\ phase' = "done"
          /\ result' = Outcome(call)
          /\ revision' = IF (Writes(call.kind) /\ Admit(call)) \/ Spill(call)
                         THEN 1 - revision ELSE revision
          /\ UNCHANGED <<call, before>>
Next == Begin \/ Finish
Spec == Init /\ [][Next]_vars

\* Each named admission check accepts the boundary and refuses only beyond it.
CorrectAt(gate) == (phase = "done" /\ Gate(call.kind) = gate) =>
  result = (IF Fits(call) THEN "accepted" ELSE Refusal(call.kind))
INV_WholeDepth == CorrectAt("whole")
\* No create can substitute a prepared update for its initial value.
INV_Prepared == CorrectAt("prepared")
INV_PathDepth == CorrectAt("paths")
INV_EncodeDepth == CorrectAt("encode")
INV_DecodeDepth == CorrectAt("decode")
INV_LegacyRead == (phase = "done" /\ call.kind = "read") => result = ReadResult(call.prior)
INV_LegacyRefine == CorrectAt("refine")
\* Replacing a field, moving its keys and removing them never need its old value.
INV_LegacyReplace == CorrectAt("replace") /\ CorrectAt("move") /\ CorrectAt("remove")
\* Both kinds of index must wait if changed bytes cannot be indexed.
INV_IndexPatch == CorrectAt("inlinePatch") /\ CorrectAt("deferredPatch")
\* A foreign key must neither move nor keep this document's own key from moving.
INV_Position == (phase = "done" /\ call.kind = "position") => result = {<<1, 1>>}
\* No path length alone prevents a delete being applied.
INV_Delete == CorrectAt("delete")
INV_ReplayDepth == CorrectAt("replay")

\* Before finishing, on refusal, and on observations, retain the prior value.
INV_Atomic == IF phase = "done" /\ Writes(call.kind) /\ result = "accepted"
              THEN revision # before ELSE revision = before
=============================================================================
