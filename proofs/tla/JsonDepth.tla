---------------------------- MODULE JsonDepth ----------------------------
\* A local writer or a block reader measures what it is about to use. A
\* rejected operation cannot publish any edits, including a valid first edit
\* that preceded the bad one. Old stored state can still exist without being
\* materializable; refusing to read or refine it does not replace it.
\* The inputs are measured depths, not JSON documents or encoded payloads.
\* Rust: document/src/document.rs (set, edit), document/src/encoding.rs
\* (check_value_depth, check_edit_depths), defra-core/src/json_crdt.rs
\* (encode_ops, encode_write, decode_ops, Frontier::materialize),
\* crdt/src/field/json.rs (block_ops, JsonField::write_data, JsonField::effect),
\* db/src/merge/merge_handler/field_tagged.rs (merge_field_tagged).
EXTENDS Naturals

\* TLC walks a small boundary around Cap. Broken selects just one changed rule.
CONSTANTS Cap, Broken

\* The operation and before/after revision are enough to notice a leaked write.
VARIABLES phase, call, before, revision, result
vars == <<phase, call, before, revision, result>>

\* Include zero, the exact limit and one beyond, with nonzero path prefixes.
Counts == 0..(Cap + 1)
\* Model map as suffix 1, delete as suffix 0, and set with the value's depth.
Call(k, first, path, suffix, prior) ==
  [kind |-> k, first |-> first, path |-> path, suffix |-> suffix, prior |-> prior]
\* The first edit and the last edit can independently sit either side of Cap.
Edits(k) == {c \in {Call(k, first, p, n, 0) :
  first \in {Cap, Cap + 1}, p, n \in Counts} : c.path + c.suffix <= Cap + 1}
\* Old depths are supplied separately; no successful new write creates them.
Calls ==
  {Call("whole", 0, 0, n, 0) : n \in Counts}
  \cup UNION {Edits(k) : k \in {"paths", "encodeList", "encodeWrite", "decodeList", "decodeWrite"}}
  \cup {Call(k, 0, 0, 0, n) : k \in {"read", "refine"}, n \in Counts}

\* Every edit must fit; one out-of-bounds member rejects the whole batch.
EditPeak(c) == IF c.first > c.path + c.suffix THEN c.first ELSE c.path + c.suffix
\* Refinement needs the old materialized value even when its new edit fits.
Depth(c) == IF c.kind \in {"read", "refine"} THEN c.prior ELSE EditPeak(c)

\* Both block layouts at each codec boundary call the same operation guard.
Gate(k) == CASE k \in {"encodeList", "encodeWrite"} -> "encode"
             [] k \in {"decodeList", "decodeWrite"} -> "decode"
             [] OTHER -> k
\* Codec encode and read are observations here; only applying a write can land it.
Writes(k) == k \in {"whole", "paths", "decodeList", "decodeWrite", "refine"}
\* A refused incoming operation is terminal; a legacy read refuses materialization.
Refusal(k) == IF Gate(k) = "decode" THEN "terminal" ELSE "refused"
\* With the gate in place, an operation exactly at the cap still passes.
Admit(c) == Gate(c.kind) = Broken \/ Depth(c) <= Cap
\* In the publish mutation, a valid first edit of a refused batch leaks through.
Spill(c) == Broken = "publish" /\ Gate(c.kind) \in {"paths", "decode"}
            /\ c.first <= Cap /\ ~Admit(c)

\* Start with a stored revision and no attempt in progress.
Init == /\ phase = "ready"
        /\ call = Call("whole", 0, 0, 0, 0)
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
          /\ result' = IF Admit(call) THEN "accepted" ELSE Refusal(call.kind)
          /\ revision' = IF (Writes(call.kind) /\ Admit(call)) \/ Spill(call)
                         THEN 1 - revision ELSE revision
          /\ UNCHANGED <<call, before>>
Next == Begin \/ Finish
Spec == Init /\ [][Next]_vars

\* Each named admission check accepts the boundary and refuses only beyond it.
CorrectAt(gate) == (phase = "done" /\ Gate(call.kind) = gate) =>
  result = (IF Depth(call) <= Cap THEN "accepted" ELSE Refusal(call.kind))
INV_WholeDepth == CorrectAt("whole")
INV_PathDepth == CorrectAt("paths")
INV_EncodeDepth == CorrectAt("encode")
INV_DecodeDepth == CorrectAt("decode")
INV_LegacyRead == CorrectAt("read")
INV_LegacyRefine == CorrectAt("refine")

\* Before finishing, on refusal, and on observations, retain the prior value.
INV_Atomic == IF phase = "done" /\ Writes(call.kind) /\ result = "accepted"
              THEN revision # before ELSE revision = before
=============================================================================
