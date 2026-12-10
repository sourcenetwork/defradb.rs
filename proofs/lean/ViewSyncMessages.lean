import ViewBytes
import ViewCid
import ViewStateKeys
import ViewBlockEncoding

/-
# ViewSyncMessages: the view sync messages, their byte forms, and the group fetch's pages

The story, in plain words. Stage 2 moves a view between nodes with four messages:
- `ViewPush`: the view (its collection ID and definition CID), a group header's bytes, the
  view items' bytes in output-index order when their total is within the inline budget, and
  `deferred`, true when the items were left out because they pass it;
- the pull answer: the view-level tree's root, the view CID of the definition the tree is
  for, and the tree's entry count;
- `ViewGroupRequest`: the view, the grouping ID, the pushed header's CID, and `from`, the
  output index to start at;
- `ViewGroupReply`: the header CID the responder's position keys serve for the group now,
  the item CIDs and blocks from `from` on, in index order, and `next`, the index to ask from
  next, or none at the end.
Each is a DAG-CBOR map. Signatures are left out: stage 2 is unsigned (#4055).

Who acts: a sender that writes a message, a receiver that reads it, a responder that pages a
group's items by bytes, a requester that asks page after page. What must never happen:
- a message that reads back as another message, or two messages written as the same bytes;
- a push that carries items past the budget, or carries some items but not all, or says it
  deferred items it carries;
- a reply page that splits an entry, loses one, repeats one, or a fetch that never reaches
  the end of a group.

The proofs:
- `keys_canonical`: every map's keys are written in DAG-CBOR's canonical order;
- `decode_encode_*` and `encode_inj_*`: each message reads back and its writer is injective,
  given a CBOR codec that reads back what it wrote of a canonical value (`Canonical`: every
  map's keys in DAG-CBOR's order, none twice), which every message is (`*_canonical`). That is
  the library's contract, a hypothesis, the same one `ViewBlockEncoding.lean` makes: the real
  writer sorts a map's keys, so it promises nothing for a map given out of order. It never
  speaks of a value the library cannot write, because `Wire` holds none: integers are `U64`s,
  texts and keys valid UTF-8 (`Text`), bytes below 256 (`ByteStr`), and links valid CIDv1s
  (`CidV1`);
- `mkPush_*`: a push built from a version carries all of its items in order within the
  budget, or none of them and `deferred`;
- `page_split`, `page_whole_entries`, `page_bound`, `page_nonempty`: a page is a run of whole
  entries from the front, within the byte budget unless it is one entry larger than the
  budget, never empty while entries remain;
- `fetch_all`: asking from 0 and then from each reply's `next` returns every entry of the
  group exactly once, in index order.

Rust this stands for:
- `crates/database/p2p/src/message/pushlog.rs` `PushLogRequest` and
  `crates/database/p2p/src/message/docsync.rs` `DocSyncRequest`, `DocSyncReply`: the
  message shapes these follow;
- `crates/database/p2p/src/sync/receive_gate.rs` `ArrivalRefusal`: the reply a refused push gets;
- planned: module `p2p::message::view` (planned) with `ViewPush`, `ViewPullAnswer`,
  `ViewGroupRequest`, `ViewGroupReply`, the inline budget `VIEW_PUSH_INLINE_BUDGET`, and the
  responder's page reader over `d/vi/` position keys (planned).
-/
namespace ViewSyncMessages

open ViewBytes ViewCid ViewStateKeys
open ViewBlockEncoding (Text ByteStr)

/-! ## A CBOR value, at the level these messages need -/

-- A CBOR value.
inductive Wire where
  -- An unsigned integer, of 64 bits: DAG-CBOR has no larger one.
  | uint (n : U64)
  -- A byte string.
  | bytes (b : ByteStr)
  -- A text string, as its UTF-8 bytes.
  | text (t : Text)
  -- A boolean.
  | bool (b : Bool)
  -- A CID, as tag 42.
  | cid (c : CidV1)
  -- Null.
  | null
  -- An array.
  | array (items : List Wire)
  -- A map from text keys to values, in the order written.
  | map (entries : List (Text × Wire))

mutual
-- A canonical value: every map in it, at any depth, has its keys in DAG-CBOR's order, none
-- twice. These are the values whose bytes the codec reads back as written.
def Canonical : Wire → Bool
  -- A number: canonical.
  | .uint _ => true
  -- A byte string: canonical.
  | .bytes _ => true
  -- A text string: canonical.
  | .text _ => true
  -- A boolean: canonical.
  | .bool _ => true
  -- A CID: canonical.
  | .cid _ => true
  -- Null: canonical.
  | .null => true
  -- An array: each item canonical.
  | .array items => canonicalAll items
  -- A map: keys in order, each value canonical.
  | .map es => ViewBlockEncoding.inOrder (es.map Prod.fst) && canonicalEntries es
-- Every value in a list is canonical.
def canonicalAll : List Wire → Bool
  -- None: all canonical.
  | [] => true
  -- The first, then the rest.
  | v :: rest => Canonical v && canonicalAll rest
-- Every value in a map's entries is canonical.
def canonicalEntries : List (Text × Wire) → Bool
  -- None: all canonical.
  | [] => true
  -- The first value, then the rest.
  | (_, v) :: rest => Canonical v && canonicalEntries rest
end

-- The map keys, as their ASCII bytes.
-- "from"
def kFrom : Text := ⟨[102, 114, 111, 109], by decide⟩
-- "next"
def kNext : Text := ⟨[110, 101, 120, 116], by decide⟩
-- "root"
def kRoot : Text := ⟨[114, 111, 111, 116], by decide⟩
-- "view"
def kView : Text := ⟨[118, 105, 101, 119], by decide⟩
-- "count"
def kCount : Text := ⟨[99, 111, 117, 110, 116], by decide⟩
-- "group"
def kGroup : Text := ⟨[103, 114, 111, 117, 112], by decide⟩
-- "items"
def kItems : Text := ⟨[105, 116, 101, 109, 115], by decide⟩
-- "header"
def kHeader : Text := ⟨[104, 101, 97, 100, 101, 114], by decide⟩
-- "deferred"
def kDeferred : Text := ⟨[100, 101, 102, 101, 114, 114, 101, 100], by decide⟩
-- "collection"
def kCollection : Text := ⟨[99, 111, 108, 108, 101, 99, 116, 105, 111, 110], by decide⟩
-- "definition"
def kDefinition : Text := ⟨[100, 101, 102, 105, 110, 105, 116, 105, 111, 110], by decide⟩

-- The keys of each map, in the order the writer writes them.
def refKeys : List Text := [kCollection, kDefinition]
-- The push's keys.
def pushKeys : List Text := [kView, kItems, kHeader, kDeferred]
-- The pull answer's keys.
def answerKeys : List Text := [kRoot, kView, kCount]
-- The group request's keys.
def requestKeys : List Text := [kFrom, kView, kGroup, kHeader]
-- The group reply's keys.
def replyKeys : List Text := [kNext, kItems, kHeader]

-- Every map's keys are in DAG-CBOR's canonical order: shorter first, then bytewise.
theorem keys_canonical :
    ViewBlockEncoding.inOrder refKeys = true ∧ ViewBlockEncoding.inOrder pushKeys = true ∧
      ViewBlockEncoding.inOrder answerKeys = true ∧ ViewBlockEncoding.inOrder requestKeys = true ∧
      ViewBlockEncoding.inOrder replyKeys = true := by
  -- Check each pair of neighbouring keys.
  decide

-- Look a key up in a map's entries: the first entry with that key.
def field (k : Text) : List (Text × Wire) → Option Wire
  -- Not there.
  | [] => none
  -- This entry, or a later one.
  | (k', v) :: rest => if k' = k then some v else field k rest

-- A value that must be an unsigned integer.
def asUint : Wire → Option U64
  -- It is.
  | .uint n => some n
  -- It is not.
  | _ => none

-- A value that must be a byte string.
def asBytes : Wire → Option ByteStr
  -- It is.
  | .bytes b => some b
  -- It is not.
  | _ => none

-- A value that must be a text string.
def asText : Wire → Option Text
  -- It is.
  | .text t => some t
  -- It is not.
  | _ => none

-- A value that must be a boolean.
def asBool : Wire → Option Bool
  -- It is.
  | .bool b => some b
  -- It is not.
  | _ => none

-- A value that must be a CID.
def asCid : Wire → Option CidV1
  -- It is.
  | .cid c => some c
  -- It is not.
  | _ => none

-- A value that must be a CID or null.
def asOptCid : Wire → Option (Option CidV1)
  -- Null.
  | .null => some none
  -- A CID.
  | .cid c => some (some c)
  -- Anything else.
  | _ => none

-- A value that must be an unsigned integer or null.
def asOptUint : Wire → Option (Option U64)
  -- Null.
  | .null => some none
  -- A number.
  | .uint n => some (some n)
  -- Anything else.
  | _ => none

-- A grouping ID as a message holds it: a byte string of exactly 32 bytes.
abbrev WireGid := { b : ByteStr // b.val.length = 32 }

-- A value that must be exactly 32 bytes: a grouping ID.
def asGid : Wire → Option WireGid
  -- A byte string of 32 bytes.
  | .bytes b => if h : b.val.length = 32 then some ⟨b, h⟩ else none
  -- Anything else.
  | _ => none

-- A grouping ID written as bytes reads back.
theorem asGid_bytes (g : WireGid) : asGid (.bytes g.val) = some g := by
  -- It has 32 bytes.
  simp [asGid, g.property]

-- An optional CID as a value.
def optCid : Option CidV1 → Wire
  -- None: null.
  | none => .null
  -- A CID.
  | some c => .cid c

-- An optional CID reads back.
theorem asOptCid_optCid (o : Option CidV1) : asOptCid (optCid o) = some o := by
  -- Null or a CID.
  cases o <;> rfl

-- An optional number as a value.
def optUint : Option U64 → Wire
  -- None: null.
  | none => .null
  -- A number.
  | some n => .uint n

-- An optional number reads back.
theorem asOptUint_optUint (o : Option U64) : asOptUint (optUint o) = some o := by
  -- Null or a number.
  cases o <;> rfl

-- A list of values that must all be byte strings.
def asBytesList : List Wire → Option (List ByteStr)
  -- No values.
  | [] => some []
  -- The first must be a byte string, and so must the rest.
  | x :: xs =>
    match asBytes x, asBytesList xs with
    -- Both are.
    | some b, some bs => some (b :: bs)
    -- One is not.
    | _, _ => none

-- A list of byte strings reads back.
theorem asBytesList_map (bs : List ByteStr) : asBytesList (bs.map .bytes) = some bs := by
  -- One at a time.
  induction bs with
  -- None.
  | nil => rfl
  -- A first, then the rest.
  | cons b bs ih => simp [asBytesList, asBytes, ih]

-- One reply item as a value: a two-element array, the CID then the block's bytes.
def itemWire (it : CidV1 × ByteStr) : Wire := .array [.cid it.1, .bytes it.2]

-- Read one reply item.
def asItem : Wire → Option (CidV1 × ByteStr)
  -- A two-element array of a CID and bytes.
  | .array [.cid c, .bytes b] => some (c, b)
  -- Anything else.
  | _ => none

-- A list of values that must all be reply items.
def asItems : List Wire → Option (List (CidV1 × ByteStr))
  -- No values.
  | [] => some []
  -- The first must be an item, and so must the rest.
  | x :: xs =>
    match asItem x, asItems xs with
    -- Both are.
    | some i, some is => some (i :: is)
    -- One is not.
    | _, _ => none

-- A list of reply items reads back.
theorem asItems_map (is : List (CidV1 × ByteStr)) : asItems (is.map itemWire) = some is := by
  -- One at a time.
  induction is with
  -- None.
  | nil => rfl
  -- A first, then the rest.
  | cons i is ih => simp [asItems, asItem, itemWire, ih]

/-! ## The messages -/

-- The view a message is about: its collection ID (text) and its definition's CID.
structure ViewRef where
  -- The view collection's ID, as text.
  coll : Text
  -- The view definition's CID.
  defn : CidV1

-- A view push.
structure ViewPush where
  -- The view.
  view : ViewRef
  -- The group header block's bytes.
  header : ByteStr
  -- The view item blocks' bytes, in output-index order, or empty when deferred.
  items : List ByteStr
  -- Whether the items were left out because they pass the inline budget.
  deferred : Bool

-- The answer to a view pull.
structure PullAnswer where
  -- The view-level tree's root node CID, or none for an empty tree.
  root : Option CidV1
  -- The view CID of the definition the tree is for.
  view : CidV1
  -- The tree's entry count, from `h/vn/`.
  count : U64

-- A request for a deferred group's items.
structure GroupRequest where
  -- The view.
  view : ViewRef
  -- The grouping ID.
  group : WireGid
  -- The pushed header's CID.
  header : CidV1
  -- The output index to start at.
  fromIdx : U64

-- One page of a group's items.
structure GroupReply where
  -- The header CID the responder's position keys serve for the group now.
  header : CidV1
  -- Item CIDs and their blocks, in index order.
  items : List (CidV1 × ByteStr)
  -- The index to ask from next, or none at the end.
  next : Option U64

-- The view reference as a map.
def ViewRef.toWire (r : ViewRef) : Wire :=
  -- Collection, then definition.
  .map [(kCollection, .text r.coll), (kDefinition, .cid r.defn)]

-- Read a view reference.
def ViewRef.ofWire : Wire → Option ViewRef
  -- A map: read each field by its key.
  | .map es =>
    match (field kCollection es).bind asText, (field kDefinition es).bind asCid with
    -- Both present.
    | some c, some d => some ⟨c, d⟩
    -- One missing or of the wrong type.
    | _, _ => none
  -- Not a map.
  | _ => none

-- A view reference reads back.
theorem ViewRef.ofWire_toWire (r : ViewRef) : ViewRef.ofWire r.toWire = some r := by
  -- Look each field up and read it.
  simp [ViewRef.toWire, ViewRef.ofWire, field, kCollection, kDefinition, asText, asCid]

-- A push as a map, keys in canonical order.
def ViewPush.toWire (p : ViewPush) : Wire :=
  -- View, items, header, deferred.
  .map [(kView, p.view.toWire), (kItems, .array (p.items.map .bytes)), (kHeader, .bytes p.header),
    (kDeferred, .bool p.deferred)]

-- Read a push.
def ViewPush.ofWire : Wire → Option ViewPush
  -- A map: read each field by its key.
  | .map es =>
    match (field kView es).bind ViewRef.ofWire,
        (field kItems es).bind (fun w => match w with | .array xs => asBytesList xs | _ => none),
        (field kHeader es).bind asBytes, (field kDeferred es).bind asBool with
    -- Every field present and of the right type.
    | some v, some is, some h, some d => some ⟨v, h, is, d⟩
    -- A field missing or of the wrong type.
    | _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A push reads back.
theorem ViewPush.ofWire_toWire (p : ViewPush) : ViewPush.ofWire p.toWire = some p := by
  -- Look each field up and read it.
  simp [ViewPush.toWire, ViewPush.ofWire, field, kView, kItems, kHeader, kDeferred, asBytes, asBool,
    ViewRef.ofWire_toWire, asBytesList_map]

-- A pull answer as a map, keys in canonical order.
def PullAnswer.toWire (a : PullAnswer) : Wire :=
  -- Root, view, count.
  .map [(kRoot, optCid a.root), (kView, .cid a.view), (kCount, .uint a.count)]

-- Read a pull answer.
def PullAnswer.ofWire : Wire → Option PullAnswer
  -- A map: read each field by its key.
  | .map es =>
    match (field kRoot es).bind asOptCid, (field kView es).bind asCid, (field kCount es).bind asUint with
    -- Every field present and of the right type.
    | some r, some v, some c => some ⟨r, v, c⟩
    -- A field missing or of the wrong type.
    | _, _, _ => none
  -- Not a map.
  | _ => none

-- A pull answer reads back.
theorem PullAnswer.ofWire_toWire (a : PullAnswer) : PullAnswer.ofWire a.toWire = some a := by
  -- Look each field up and read it.
  simp [PullAnswer.toWire, PullAnswer.ofWire, field, kRoot, kView, kCount, asCid, asUint,
    asOptCid_optCid]

-- A group request as a map, keys in canonical order.
def GroupRequest.toWire (q : GroupRequest) : Wire :=
  -- From, view, group, header.
  .map [(kFrom, .uint q.fromIdx), (kView, q.view.toWire), (kGroup, .bytes q.group.val),
    (kHeader, .cid q.header)]

-- Read a group request.
def GroupRequest.ofWire : Wire → Option GroupRequest
  -- A map: read each field by its key.
  | .map es =>
    match (field kFrom es).bind asUint, (field kView es).bind ViewRef.ofWire,
        (field kGroup es).bind asGid, (field kHeader es).bind asCid with
    -- Every field present and of the right type.
    | some f, some v, some g, some h => some ⟨v, g, h, f⟩
    -- A field missing or of the wrong type.
    | _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A group request reads back.
theorem GroupRequest.ofWire_toWire (q : GroupRequest) : GroupRequest.ofWire q.toWire = some q := by
  -- Look each field up and read it.
  simp [GroupRequest.toWire, GroupRequest.ofWire, field, kFrom, kView, kGroup, kHeader, asUint, asCid,
    ViewRef.ofWire_toWire, asGid_bytes]

-- A group reply as a map, keys in canonical order.
def GroupReply.toWire (r : GroupReply) : Wire :=
  -- Next, items, header.
  .map [(kNext, optUint r.next), (kItems, .array (r.items.map itemWire)), (kHeader, .cid r.header)]

-- Read a group reply.
def GroupReply.ofWire : Wire → Option GroupReply
  -- A map: read each field by its key.
  | .map es =>
    match (field kNext es).bind asOptUint,
        (field kItems es).bind (fun w => match w with | .array xs => asItems xs | _ => none),
        (field kHeader es).bind asCid with
    -- Every field present and of the right type.
    | some n, some is, some h => some ⟨h, is, n⟩
    -- A field missing or of the wrong type.
    | _, _, _ => none
  -- Not a map.
  | _ => none

-- A group reply reads back.
theorem GroupReply.ofWire_toWire (r : GroupReply) : GroupReply.ofWire r.toWire = some r := by
  -- Look each field up and read it.
  simp [GroupReply.toWire, GroupReply.ofWire, field, kNext, kItems, kHeader, asCid,
    asOptUint_optUint, asItems_map]

/-! ## Every message is canonical -/

-- An array of byte strings is canonical.
theorem canonicalAll_bytes (bs : List ByteStr) : canonicalAll (bs.map .bytes) = true := by
  -- One at a time.
  induction bs with
  -- None.
  | nil => simp [canonicalAll]
  -- A first, then the rest.
  | cons b bs ih => simp [canonicalAll, Canonical, ih]

-- An array of reply items is canonical.
theorem canonicalAll_items (is : List (CidV1 × ByteStr)) : canonicalAll (is.map itemWire) = true := by
  -- One at a time.
  induction is with
  -- None.
  | nil => simp [canonicalAll]
  -- A first, a CID and bytes, then the rest.
  | cons i is ih => simp [canonicalAll, Canonical, itemWire, ih]

-- A view reference's map is canonical.
theorem ViewRef.toWire_canonical (r : ViewRef) : Canonical r.toWire = true := by
  -- Its keys are in order.
  have hk := keys_canonical.1
  -- And its values are a text and a CID.
  simp only [refKeys] at hk
  simp [ViewRef.toWire, Canonical, canonicalEntries, hk]

-- A push's map is canonical.
theorem ViewPush.toWire_canonical (p : ViewPush) : Canonical p.toWire = true := by
  -- Its keys are in order.
  have hk := keys_canonical.2.1
  -- And so is every value in it.
  simp only [pushKeys] at hk
  simp [ViewPush.toWire, Canonical, canonicalEntries, hk, ViewRef.toWire_canonical,
    canonicalAll_bytes]

-- A pull answer's map is canonical.
theorem PullAnswer.toWire_canonical (a : PullAnswer) : Canonical a.toWire = true := by
  -- Its keys are in order.
  have hk := keys_canonical.2.2.1
  -- Its root is null or a CID.
  have hr : Canonical (optCid a.root) = true := by cases a.root <;> simp [optCid, Canonical]
  -- And so is every value in it.
  simp only [answerKeys] at hk
  simp [PullAnswer.toWire, Canonical, canonicalEntries, hk, hr]

-- A group request's map is canonical.
theorem GroupRequest.toWire_canonical (q : GroupRequest) : Canonical q.toWire = true := by
  -- Its keys are in order.
  have hk := keys_canonical.2.2.2.1
  -- And so is every value in it.
  simp only [requestKeys] at hk
  simp [GroupRequest.toWire, Canonical, canonicalEntries, hk, ViewRef.toWire_canonical]

-- A group reply's map is canonical.
theorem GroupReply.toWire_canonical (r : GroupReply) : Canonical r.toWire = true := by
  -- Its keys are in order.
  have hk := keys_canonical.2.2.2.2
  -- Its next index is null or a number.
  have hn : Canonical (optUint r.next) = true := by cases r.next <;> simp [optUint, Canonical]
  -- And so is every value in it.
  simp only [replyKeys] at hk
  simp [GroupReply.toWire, Canonical, canonicalEntries, hk, hn, canonicalAll_items]

/-! ## Byte forms: each message reads back, and no two share bytes -/

section Codec

-- DAG-CBOR's byte codec, as parameters.
variable (ser : Wire → Bytes) (deser : Bytes → Option Wire)

-- A push's bytes.
def encodePush (p : ViewPush) : Bytes := ser p.toWire
-- Read a push's bytes.
def decodePush (b : Bytes) : Option ViewPush := (deser b).bind ViewPush.ofWire
-- A pull answer's bytes.
def encodeAnswer (a : PullAnswer) : Bytes := ser a.toWire
-- Read a pull answer's bytes.
def decodeAnswer (b : Bytes) : Option PullAnswer := (deser b).bind PullAnswer.ofWire
-- A group request's bytes.
def encodeRequest (q : GroupRequest) : Bytes := ser q.toWire
-- Read a group request's bytes.
def decodeRequest (b : Bytes) : Option GroupRequest := (deser b).bind GroupRequest.ofWire
-- A group reply's bytes.
def encodeReply (r : GroupReply) : Bytes := ser r.toWire
-- Read a group reply's bytes.
def decodeReply (b : Bytes) : Option GroupReply := (deser b).bind GroupReply.ofWire

-- What the codec gives: reading back what was written, for a canonical value. Nothing is
-- promised for a map written out of order: the real writer sorts its keys.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

include hser in
-- A push's bytes read back to the push.
theorem decode_encode_push (p : ViewPush) : decodePush deser (encodePush ser p) = some p := by
  -- The codec reads back the map, and the map reads back the push.
  simp [decodePush, encodePush, hser _ (ViewPush.toWire_canonical p), ViewPush.ofWire_toWire]

include hser in
-- A pull answer's bytes read back to the answer.
theorem decode_encode_answer (a : PullAnswer) : decodeAnswer deser (encodeAnswer ser a) = some a := by
  -- The codec reads back the map, and the map reads back the answer.
  simp [decodeAnswer, encodeAnswer, hser _ (PullAnswer.toWire_canonical a),
    PullAnswer.ofWire_toWire]

include hser in
-- A group request's bytes read back to the request.
theorem decode_encode_request (q : GroupRequest) :
    decodeRequest deser (encodeRequest ser q) = some q := by
  -- The codec reads back the map, and the map reads back the request.
  simp [decodeRequest, encodeRequest, hser _ (GroupRequest.toWire_canonical q),
    GroupRequest.ofWire_toWire]

include hser in
-- A group reply's bytes read back to the reply.
theorem decode_encode_reply (r : GroupReply) : decodeReply deser (encodeReply ser r) = some r := by
  -- The codec reads back the map, and the map reads back the reply.
  simp [decodeReply, encodeReply, hser _ (GroupReply.toWire_canonical r), GroupReply.ofWire_toWire]

-- A writer with a reader never writes two values as the same bytes.
theorem inj_of_reads {α : Type} {enc : α → Bytes} {dec : Bytes → Option α}
    (h : ∀ x, dec (enc x) = some x) {a b : α} (e : enc a = enc b) : a = b := by
  -- Read both back.
  have ha := h a
  -- The second reads back to `b`.
  rw [e, h b] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

include hser in
-- Two pushes written as the same bytes are the same push.
theorem encode_inj_push {a b : ViewPush} (e : encodePush ser a = encodePush ser b) : a = b :=
  -- The push writer has a reader.
  inj_of_reads (decode_encode_push ser deser hser) e

include hser in
-- Two pull answers written as the same bytes are the same answer.
theorem encode_inj_answer {a b : PullAnswer} (e : encodeAnswer ser a = encodeAnswer ser b) : a = b :=
  -- The answer writer has a reader.
  inj_of_reads (decode_encode_answer ser deser hser) e

include hser in
-- Two group requests written as the same bytes are the same request.
theorem encode_inj_request {a b : GroupRequest} (e : encodeRequest ser a = encodeRequest ser b) :
    a = b :=
  -- The request writer has a reader.
  inj_of_reads (decode_encode_request ser deser hser) e

include hser in
-- Two group replies written as the same bytes are the same reply.
theorem encode_inj_reply {a b : GroupReply} (e : encodeReply ser a = encodeReply ser b) : a = b :=
  -- The reply writer has a reader.
  inj_of_reads (decode_encode_reply ser deser hser) e

end Codec

/-! ## The inline budget -/

-- The inline budget: 1 MiB.
def inlineBudget : Nat := 1048576

-- The total bytes of a list of blocks.
def total : List ByteStr → Nat
  -- No blocks.
  | [] => 0
  -- A block's length, then the rest.
  | b :: bs => b.val.length + total bs

-- Build the push of a version: its items inline when their total is within the budget,
-- otherwise none of them, marked deferred.
def mkPush (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) : ViewPush :=
  -- Within the budget: every item, in order.
  if total items ≤ budget then ⟨view, header, items, false⟩
  -- Past it: the header only.
  else ⟨view, header, [], true⟩

-- A push never carries more item bytes than the budget.
theorem mkPush_within (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) :
    total (mkPush budget view header items).items ≤ budget := by
  -- Look at which branch was taken.
  unfold mkPush
  -- Within: the items' total is within; past: no items.
  split <;> simp_all [total]

-- A push is deferred exactly when its version's items pass the budget.
theorem mkPush_deferred_iff (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) :
    (mkPush budget view header items).deferred = true ↔ budget < total items := by
  -- Look at which branch was taken.
  unfold mkPush
  -- Each branch says what it says.
  split <;> simp <;> omega

-- A push that is not deferred carries every item of its version, in order.
theorem mkPush_inline_all (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr)
    (h : (mkPush budget view header items).deferred = false) :
    (mkPush budget view header items).items = items := by
  -- Look at which branch was taken.
  unfold mkPush at h ⊢
  -- Inline: the items; deferred contradicts the assumption.
  split <;> simp_all

-- A deferred push carries no items: never some of them.
theorem mkPush_deferred_empty (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr)
    (h : (mkPush budget view header items).deferred = true) :
    (mkPush budget view header items).items = [] := by
  -- Look at which branch was taken.
  unfold mkPush at h ⊢
  -- Inline contradicts the assumption; deferred carries nothing.
  split <;> simp_all

/-! ## Paging a group's items by bytes -/

-- One entry of a group, from its position key: output index, item CID, item block's bytes.
abbrev Entry := Nat × CidV1 × ByteStr

-- An entry's size in a reply: the CID's bytes and the block's.
def size (e : Entry) : Nat := e.2.1.val.bytes.length + e.2.2.val.length

-- The total size of some entries.
def sizes : List Entry → Nat
  -- None.
  | [] => 0
  -- The first, then the rest.
  | e :: es => size e + sizes es

-- Fill a page after `used` bytes: take whole entries while they fit, and stop at the first
-- that does not. Returns the entries taken and the entries left.
def fill (budget : Nat) : Nat → List Entry → List Entry × List Entry
  -- Nothing left to take.
  | _, [] => ([], [])
  -- The next entry: take it if it fits, else stop here.
  | used, e :: es =>
    if used + size e ≤ budget then
      (e :: (fill budget (used + size e) es).1, (fill budget (used + size e) es).2)
    else ([], e :: es)

-- What `fill` takes, followed by what it leaves, is what it was given.
theorem fill_split (budget : Nat) : ∀ (used : Nat) (l : List Entry),
    (fill budget used l).1 ++ (fill budget used l).2 = l
  -- Nothing given.
  | _, [] => rfl
  -- An entry, then the rest.
  | used, e :: es => by
    -- Taken or not.
    unfold fill
    -- Each branch puts the entry back in front, or leaves it in front.
    split <;> simp [fill_split budget _ es]

-- `fill` never passes the budget, counting what was used before it.
theorem fill_bound (budget : Nat) : ∀ (used : Nat) (l : List Entry),
    used + sizes (fill budget used l).1 ≤ max budget used
  -- Nothing taken.
  | used, [] => by simp only [fill, sizes, Nat.add_zero]; exact Nat.le_max_right _ _
  -- An entry, then the rest.
  | used, e :: es => by
    -- Taken or not.
    unfold fill
    -- Look at the branch.
    split
    -- Taken: it fit, and the rest stays within the budget after it.
    · rename_i h
      -- What the rest takes after this entry.
      have ih := fill_bound budget (used + size e) es
      -- Count this entry, then the rest.
      simp only [sizes]
      -- Arithmetic.
      omega
    -- Not taken: nothing added.
    · simp only [sizes, Nat.add_zero]; exact Nat.le_max_right _ _

-- A page: the first entry always, so a fetch always makes progress, then as many whole
-- entries as fit the budget after it. Returns the page and the entries left.
def pageOf (budget : Nat) : List Entry → List Entry × List Entry
  -- No entries: an empty page.
  | [] => ([], [])
  -- The first entry, then fill.
  | e :: es => (e :: (fill budget (size e) es).1, (fill budget (size e) es).2)

-- The page, followed by what is left, is the entries given: a page is a run of whole entries
-- from the front, and no entry is split, lost or repeated at the boundary.
theorem page_split (budget : Nat) (l : List Entry) : (pageOf budget l).1 ++ (pageOf budget l).2 = l := by
  -- Empty, or a first entry.
  cases l with
  -- Nothing on either side.
  | nil => rfl
  -- The first entry, then what fill splits.
  | cons e es => simp [pageOf, fill_split]

-- Every entry on a page is a whole entry of what was given.
theorem page_whole_entries (budget : Nat) (l : List Entry) (e : Entry)
    (h : e ∈ (pageOf budget l).1) : e ∈ l := by
  -- The page is the front of the entries given.
  rw [← page_split budget l]
  -- So anything on it is among them.
  exact List.mem_append_left _ h

-- A page is never empty while entries remain.
theorem page_nonempty (budget : Nat) (l : List Entry) (h : l ≠ []) : (pageOf budget l).1 ≠ [] := by
  -- Empty, or a first entry.
  cases l with
  -- Ruled out.
  | nil => exact absurd rfl h
  -- The first entry is on the page.
  | cons e es => simp [pageOf]

-- A page stays within the budget, unless its first entry alone is larger than the budget.
theorem page_bound (budget : Nat) (e : Entry) (es : List Entry) :
    sizes (pageOf budget (e :: es)).1 ≤ max budget (size e) := by
  -- The first entry, then what fill takes after it.
  have h := fill_bound budget (size e) es
  -- Count the first entry, then the rest.
  simp only [pageOf, sizes]
  -- Arithmetic.
  omega

-- The responder's answer to a request from index `fromIdx`: a page of the entries from there
-- on, and the index of the first entry left, if any.
def serve (budget : Nat) (l : List Entry) (fromIdx : Nat) : List Entry × Option Nat :=
  -- The page, and where the next request starts.
  ((pageOf budget (l.filter (fun e => decide (fromIdx ≤ e.1)))).1,
    (pageOf budget (l.filter (fun e => decide (fromIdx ≤ e.1)))).2.head?.map Prod.fst)

-- The requester's walk: ask from `fromIdx`, keep the page, ask again from `next`, until the
-- reply has no `next`, with `fuel` bounding the number of requests.
def fetch (budget : Nat) (l : List Entry) : Nat → Nat → List Entry
  -- Out of requests.
  | 0, _ => []
  -- One request, then the next if there is one.
  | fuel + 1, fromIdx =>
    (serve budget l fromIdx).1 ++
      match (serve budget l fromIdx).2 with
      -- The end: nothing more.
      | none => []
      -- Ask again from `next`.
      | some n => fetch budget l fuel n

-- In a list sorted by index, if the entries from `fromIdx` on are some entries `A` followed by
-- `x` and the rest, then the entries from `x`'s index on are exactly `x` and the rest.
theorem filter_rest (l : List Entry) (hs : l.Pairwise (fun a b => a.1 < b.1)) (fromIdx : Nat)
    (A rs : List Entry) (x : Entry)
    (h : l.filter (fun e => decide (fromIdx ≤ e.1)) = A ++ x :: rs) :
    l.filter (fun e => decide (x.1 ≤ e.1)) = x :: rs := by
  -- `x` is among the entries from `fromIdx` on.
  have hx : x ∈ l.filter (fun e => decide (fromIdx ≤ e.1)) := by rw [h]; simp
  -- So its index is at least `fromIdx`.
  have hxf : fromIdx ≤ x.1 := by simpa using (List.mem_filter.1 hx).2
  -- The entries from `fromIdx` on are sorted, being a part of a sorted list.
  have hs' : (A ++ x :: rs).Pairwise (fun a b => a.1 < b.1) := by
    -- A filter keeps a sublist.
    rw [← h]; exact hs.sublist (List.filter_sublist _)
  -- Split the sortedness: within `A`, within `x :: rs`, and `A` before `x :: rs`.
  rw [List.pairwise_append, List.pairwise_cons] at hs'
  -- Every entry from `x`'s index on is from `fromIdx` on, so filter in two steps.
  have e1 : l.filter (fun e => decide (x.1 ≤ e.1)) =
      (l.filter (fun e => decide (fromIdx ≤ e.1))).filter (fun e => decide (x.1 ≤ e.1)) := by
    -- Two filters are one filter with both tests.
    rw [List.filter_filter]
    -- The second test follows from the first.
    apply List.filter_congr
    -- Entry by entry.
    intro e _
    -- In plain logic: at least `x`'s index implies at least `fromIdx`.
    by_cases he : x.1 ≤ e.1 <;> simp [he] <;> omega
  -- Rewrite, then split the filter over `A` and `x :: rs`.
  rw [e1, h, List.filter_append]
  -- Nothing in `A` reaches `x`'s index.
  have hA : A.filter (fun e => decide (x.1 ≤ e.1)) = [] := by
    -- Each entry of `A` comes before `x`.
    rw [List.filter_eq_nil_iff]
    -- Entry by entry.
    intro a ha
    -- Its index is below `x`'s.
    have := hs'.2.2 a ha x (by simp)
    -- So the test fails.
    simp; omega
  -- Everything in `x :: rs` reaches `x`'s index.
  have hR : (x :: rs).filter (fun e => decide (x.1 ≤ e.1)) = x :: rs := by
    -- Each entry passes the test.
    rw [List.filter_eq_self]
    -- Entry by entry.
    intro a ha
    -- `x` itself, or a later entry.
    rcases List.mem_cons.1 ha with rfl | ha
    -- `x` passes.
    · simp
    -- A later entry has a larger index.
    · have := hs'.2.1.1 a ha
      -- So it passes.
      simp; omega
  -- Put the two parts together.
  rw [hA, hR, List.nil_append]

-- Asking from `fromIdx`, then from each reply's `next`, with enough requests, returns every
-- entry from `fromIdx` on, each once, in index order.
theorem fetch_all (budget : Nat) (l : List Entry) (hs : l.Pairwise (fun a b => a.1 < b.1)) :
    ∀ (fuel fromIdx : Nat), (l.filter (fun e => decide (fromIdx ≤ e.1))).length ≤ fuel →
      fetch budget l fuel fromIdx = l.filter (fun e => decide (fromIdx ≤ e.1))
  -- No requests left: there can be no entries left either.
  | 0, fromIdx, hlen => by
    -- No entries from `fromIdx` on.
    have h0 : l.filter (fun e => decide (fromIdx ≤ e.1)) = [] := List.eq_nil_of_length_eq_zero (by omega)
    -- Nothing fetched, nothing to fetch.
    rw [h0]; rfl
  -- One request, then the rest.
  | fuel + 1, fromIdx, hlen => by
    -- Name the entries from `fromIdx` on, and the page split of them.
    generalize hr : l.filter (fun e => decide (fromIdx ≤ e.1)) = r at hlen
    -- The page and what is left make up `r`.
    have hsplit := page_split budget r
    -- Unfold one request.
    simp only [fetch, serve, hr]
    -- Is anything left after the page?
    cases hrest : (pageOf budget r).2 with
    -- Nothing left: the page is all of `r`, and the walk ends.
    | nil =>
      -- The page followed by nothing is `r`.
      rw [hrest, List.append_nil] at hsplit
      -- No `next`: the walk returns the page.
      simp [hsplit]
    -- Something left: `x` and the rest.
    | cons x rs =>
      -- The next request starts at `x`'s index.
      rw [hrest] at hsplit
      -- The entries from `x`'s index on are exactly what was left.
      have hnext := filter_rest l hs fromIdx _ rs x (by rw [hr, hsplit])
      -- `r` is not empty, so the page took at least one entry.
      have hne : (pageOf budget r).1 ≠ [] := page_nonempty budget r (by rw [← hsplit]; simp)
      -- What is left is shorter than `r`, so it fits the remaining requests.
      have hlen' : (l.filter (fun e => decide (x.1 ≤ e.1))).length ≤ fuel := by
        -- Count `r` as the page and what is left.
        rw [hnext]
        -- The lengths add up.
        have hl := congrArg List.length hsplit
        -- The page has at least one entry.
        have hp : 1 ≤ (pageOf budget r).1.length := by
          -- A nonempty list has a first entry.
          cases hpage : (pageOf budget r).1 with
          -- Ruled out.
          | nil => exact absurd hpage hne
          -- One or more.
          | cons _ _ => simp
        -- Arithmetic.
        simp only [List.length_append] at hl
        -- The rest is at most `fuel` long.
        omega
      -- The rest of the walk fetches what was left.
      simp only [List.head?_cons, Option.map_some']
      -- By the same claim, one request fewer.
      rw [fetch_all budget l hs fuel x.1 hlen', hnext, hsplit]

end ViewSyncMessages
