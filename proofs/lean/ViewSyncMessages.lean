import ViewBytes
import ViewCid
import ViewStateKeys
import ViewBlockEncoding

/-
# ViewSyncMessages: the view sync messages, their byte forms, and the group fetch's pages

The story, in plain words. Stage 2 moves a view between nodes with eight messages. Six are
written here, field by field:
- `ViewPush`: the view (its collection ID and definition CID), a group header's bytes, the
  view items' bytes in output-index order when their total is within the inline budget, and
  `deferred`, true when the items were left out because they pass it;
- the pull answer: the view-level tree's root, the view CID of the definition the tree is
  for, and the tree's entry count; or, from a node that serves no definition of the view,
  `view` null alone, so the puller asks the next peer after one small round trip;
- `ViewGroupRequest`: the view, the grouping ID, the pushed header's CID, and `from`, the
  output index to start at;
- `ViewGroupReply`: the header CID the responder's position keys serve for the group now,
  the item CIDs and blocks from `from` on, in index order, and `next`, the index to ask from
  next, or none at the end; or, from a node on which the view is not eligible for sync,
  `header` null alone, so the requester asks the next peer serving the version;
- `ViewLeafSetRequest`: the view, the grouping ID, and the leaf hash whose set the asker lacks;
- `ViewLeafSetReply`: the CIDs of the leaf's set, or none when the responder keeps no set for
  that leaf.
Two more are signed the same way, and their fields are the existing ones, so they are named
and not written out here:
- the view pull request, naming the view whose output the puller asks for, which the pull
  answer above answers;
- the reply to a direct push: an acknowledgement, or a refusal naming its reason
  (`ArrivalRefusal`). The pusher counts it as an answer only when its signer is the
  replicator the push was addressed to, since a refusal stops the push's retries.
Each is a DAG-CBOR map, and each carries its sender's peer ID, its public key and a signature
over the message's bytes written without the `Signature` key (`preimage`), under the keys `SenderID`, `Pubkey`
and `Signature` that `PushLogRequest` and `DocSyncRequest` use (`Signer`): the receiver knows
which peer sent it. Unlike theirs, the signature is required: a view message without one is
taken as never received, dropped without a reply (`defra.view.sync.messages_signed`). That is not the
version's attestation, which stage 2 leaves out: the versions a message carries are unsigned
(#4055).

Who acts: a sender that writes a message, a receiver that reads it, a responder that pages a
group's items by bytes, a requester that asks page after page. What must never happen:
- a message that reads back as another message, or two messages written as the same bytes;
- a push that carries items past the budget, or carries some items but not all, or says it
  deferred items it carries;
- a reply page that splits an entry, loses one, repeats one, or a fetch that never reaches
  the end of a group.

The proofs:
- `keys_canonical`: every map's keys, the signer's included, are written in DAG-CBOR's
  canonical order;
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
- `mkPush_few`, `page_few`: neither lists more entries than the limit a receiver reads a message
  to, as every item takes at least 100 bytes; so stopping there never drops an honest one;
- `size_bounded`, `fill_over`, `page_within_or_lone`, `page_within_cap`, `reply_fits`: a page
  is within the budget or its first entry alone; with every item block within the 16 MiB
  message limit the responder enforces, a page is within that limit and its CID, and every
  reply fits `MAX_VIEW_GROUP_REPLY`, given the codec's bounds (`hone`, `hpage`);
  the prolly pull's node fetch (`ProllyNodeRequest`, `ProllyNodeReply`), which view sync's
  tree catch-up runs on, pages its nodes the same way and is modeled in
  `ProllyPullMessages.lean`;
- `preimage_omits_signature`, `preimage_ne_empty_signature`, `*.preimage_sig`: the bytes a
  signature covers leave the `Signature` key out, are not the message with an empty signature
  written in, and do not depend on the signature;
- `heard_binds_sender`, `heard_needs_signature`, `forged_sender_not_heard`: a message is heard
  only when its signature is present and verifies over the preimage, its key derives its
  `SenderID`, and that is the transport peer it came from; RED witness
  `red_unbound_key_hears_forgery`: a check of the signature alone hears a peer that signs
  with a key of its own under another node's `SenderID`;
- `fetch_all`: asking from 0 and then from each reply's `next` returns every entry of the
  group exactly once, in index order.

Rust this stands for:
- `crates/database/p2p/src/message/pushlog.rs` `PushLogRequest` (its `SenderID`, `Pubkey` and
  `Signature`, which `Signer` follows) and
  `crates/database/p2p/src/message/docsync.rs` `DocSyncRequest`, `DocSyncReply`: the
  message shapes these follow;
- `crates/database/p2p/src/message/signed.rs` `SignedMessage`, `encode_signed`,
  `signing_bytes`, and `crates/database/pinc/src/message_signer.rs`
  `MessageSigner::sign`, `verify_signed`: `Signer`, the bytes it signs (`preimage`: the
  message written without its `Signature` key), the receiver's refusal of a missing, empty
  or failing signature, and the binding of the key to the `SenderID` and the transport
  peer, which `heard` follows, as `crates/database/pinc/src/serve.rs` `verify_signed_sender`
  checks for `PushLogRequest`;
- `crates/database/p2p/src/sync/receive_gate.rs` `ArrivalRefusal`: the reply a signed push the receiver will not take gets;
- `crates/database/p2p/src/message/view.rs` `ViewRef` (`ViewRef`) and `ViewPullAnswer`
  (`PullAnswer`, its `Served` read back by `ViewPullAnswer::served`), with `ViewPullRequest`,
  the request the pull's stream opens with, signed and verified as every view message is;
- `crates/database/p2p/src/message/view_push.rs` `ViewPush` (`ViewPush`), built by
  `ViewPush::of_version` (`mkPush`) within the inline budget `VIEW_PUSH_INLINE_BUDGET`
  (`inlineBudget`), and read to `MAX_VIEW_ITEMS` items (`maxItems`), as `ViewGroupReply` is, by
  `crates/database/p2p/src/message/bounded.rs` `at_most`;
- `crates/database/p2p/src/message/view_group.rs` `ViewGroupRequest` (`GroupRequest`) and
  `ViewGroupReply` (`GroupReply`, its page read back by `ViewGroupReply::into_page`), and
  the responder's page reader over `d/vi/` position keys,
  `crates/database/views/src/sync/group_page.rs` `group_page` (`pageOf`, within
  `VIEW_GROUP_PAGE_BUDGET` of `crates/surfaces/p2p-adapter/src/view_push/group.rs`), whose
  `ViewGroupHandler::page` refuses an item past `MAX_VIEW_GROUP_ITEM` (`maxBlockBytes`,
  `entryBounded`) and whose `fetch_page` reads a reply within `MAX_VIEW_GROUP_REPLY`
  (`maxGroupReply`, `reply_fits`);
- planned: `ViewLeafSetRequest`, `ViewLeafSetReply` (#4717).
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
-- "set"
def kSet : Text := ⟨[115, 101, 116], by decide⟩
-- "leaf"
def kLeaf : Text := ⟨[108, 101, 97, 102], by decide⟩
-- "Pubkey", as `PushLogRequest` names it: capitalised, so it sorts before lowercase keys.
def kPubkey : Text := ⟨[80, 117, 98, 107, 101, 121], by decide⟩
-- "SenderID", as `PushLogRequest` names it.
def kSender : Text := ⟨[83, 101, 110, 100, 101, 114, 73, 68], by decide⟩
-- "Signature", as `PushLogRequest` names it.
def kSignature : Text := ⟨[83, 105, 103, 110, 97, 116, 117, 114, 101], by decide⟩

-- The keys of each map, in the order the writer writes them.
def refKeys : List Text := [kCollection, kDefinition]
-- The push's keys: its own, with the signer's three among them.
def pushKeys : List Text := [kView, kItems, kPubkey, kHeader, kSender, kDeferred, kSignature]
-- The pull answer's keys, from a node that serves a definition.
def answerKeys : List Text := [kRoot, kView, kCount, kPubkey, kSender, kSignature]
-- The group request's keys.
def requestKeys : List Text := [kFrom, kView, kGroup, kPubkey, kHeader, kSender, kSignature]
-- The group reply's keys, from a node that serves the group.
def replyKeys : List Text := [kNext, kItems, kPubkey, kHeader, kSender, kSignature]
-- The group reply's keys, from a node that does not serve it: `header` null and the signer.
def notServedKeys : List Text := [kPubkey, kHeader, kSender, kSignature]
-- The pull answer's keys, from a node that serves none: `view` null and the signer.
def noneKeys : List Text := [kView, kPubkey, kSender, kSignature]
-- The leaf-set request's keys.
def leafReqKeys : List Text := [kLeaf, kView, kGroup, kPubkey, kSender, kSignature]
-- The leaf-set reply's keys.
def leafReplyKeys : List Text := [kSet, kPubkey, kSender, kSignature]

-- Every map's keys are in DAG-CBOR's canonical order: shorter first, then bytewise.
theorem keys_canonical :
    ViewBlockEncoding.inOrder refKeys = true ∧ ViewBlockEncoding.inOrder pushKeys = true ∧
      ViewBlockEncoding.inOrder answerKeys = true ∧ ViewBlockEncoding.inOrder requestKeys = true ∧
      ViewBlockEncoding.inOrder replyKeys = true ∧ ViewBlockEncoding.inOrder noneKeys = true ∧
      ViewBlockEncoding.inOrder notServedKeys = true ∧
      ViewBlockEncoding.inOrder leafReqKeys = true ∧
      ViewBlockEncoding.inOrder leafReplyKeys = true := by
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

-- Who sent a message, as every P2P message says: its peer ID, its public key, and its
-- signature over the message's bytes written without the `Signature` key (`preimage`).
structure Signer where
  -- The sender's peer ID, as text.
  sender : Text
  -- The sender's public key.
  pubkey : ByteStr
  -- The signature.
  sig : ByteStr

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
  -- Who sent it.
  signer : Signer

-- What a node that serves a definition of the view answers a pull with.
structure Served where
  -- The view-level tree's root node CID, or none for an empty tree.
  root : Option CidV1
  -- The view CID of the definition the tree is for.
  view : CidV1
  -- The tree's entry count, from `h/vn/`.
  count : U64

-- The answer to a view pull.
structure PullAnswer where
  -- What the responder serves, or none when it serves no definition of the view.
  serves : Option Served
  -- Who sent it.
  signer : Signer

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
  -- Who sent it.
  signer : Signer

-- One page of a group's items, from a node that serves the group.
structure GroupPage where
  -- The header CID the responder's position keys serve for the group now.
  header : CidV1
  -- Item CIDs and their blocks, in index order.
  items : List (CidV1 × ByteStr)
  -- The index to ask from next, or none at the end.
  next : Option U64

-- The answer to a group request.
structure GroupReply where
  -- The page, or none when the responder does not serve the group (the view is not eligible
  -- for sync there): the requester then asks the next peer that serves the version.
  page : Option GroupPage
  -- Who sent it.
  signer : Signer

-- A request for the set of field-block CIDs a member leaf hashes.
structure LeafSetRequest where
  -- The view, with the generation's definition.
  view : ViewRef
  -- The grouping ID.
  group : WireGid
  -- The leaf hash: 32 bytes, as a grouping ID is.
  leaf : WireGid
  -- Who sent it.
  signer : Signer

-- The answer to a leaf-set request.
structure LeafSetReply where
  -- The set's CIDs, or none when the responder keeps no set for the leaf.
  set : Option (List CidV1)
  -- Who sent it.
  signer : Signer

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

-- Read the signer's three fields from a message's entries.
def Signer.ofEntries (es : List (Text × Wire)) : Option Signer :=
  -- Sender, public key, signature.
  match (field kSender es).bind asText, (field kPubkey es).bind asBytes,
      (field kSignature es).bind asBytes with
  -- All three present and of the right type.
  | some s, some k, some g => some ⟨s, k, g⟩
  -- One missing or of the wrong type.
  | _, _, _ => none

-- A list of values that must all be CIDs.
def asCids : List Wire → Option (List CidV1)
  -- No values.
  | [] => some []
  -- The first must be a CID, and so must the rest.
  | x :: xs =>
    match asCid x, asCids xs with
    -- Both are.
    | some c, some cs => some (c :: cs)
    -- One is not.
    | _, _ => none

-- A list of CIDs reads back.
theorem asCids_map (cs : List CidV1) : asCids (cs.map .cid) = some cs := by
  -- One at a time.
  induction cs with
  -- None.
  | nil => rfl
  -- A first, then the rest.
  | cons c cs ih => simp [asCids, asCid, ih]

-- A push as a map, keys in canonical order.
def ViewPush.toWire (p : ViewPush) : Wire :=
  -- View, items, public key, header, sender, deferred, signature.
  .map [(kView, p.view.toWire), (kItems, .array (p.items.map .bytes)),
    (kPubkey, .bytes p.signer.pubkey), (kHeader, .bytes p.header), (kSender, .text p.signer.sender),
    (kDeferred, .bool p.deferred), (kSignature, .bytes p.signer.sig)]

-- Read a push.
def ViewPush.ofWire : Wire → Option ViewPush
  -- A map: read each field by its key.
  | .map es =>
    match (field kView es).bind ViewRef.ofWire,
        (field kItems es).bind (fun w => match w with | .array xs => asBytesList xs | _ => none),
        (field kHeader es).bind asBytes, (field kDeferred es).bind asBool, Signer.ofEntries es with
    -- Every field present and of the right type.
    | some v, some is, some h, some d, some s => some ⟨v, h, is, d, s⟩
    -- A field missing or of the wrong type.
    | _, _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A push reads back.
theorem ViewPush.ofWire_toWire (p : ViewPush) : ViewPush.ofWire p.toWire = some p := by
  -- Look each field up and read it.
  simp [ViewPush.toWire, ViewPush.ofWire, Signer.ofEntries, field, kView, kItems, kHeader,
    kDeferred, kPubkey, kSender, kSignature, asBytes, asBool, asText, ViewRef.ofWire_toWire,
    asBytesList_map]

-- A pull answer as a map, keys in canonical order.
def PullAnswer.toWire (a : PullAnswer) : Wire :=
  match a.serves with
  -- Serving: root, view, count, then the signer.
  | some s =>
    .map [(kRoot, optCid s.root), (kView, .cid s.view), (kCount, .uint s.count),
      (kPubkey, .bytes a.signer.pubkey), (kSender, .text a.signer.sender),
      (kSignature, .bytes a.signer.sig)]
  -- Serving none: `view` null, then the signer.
  | none =>
    .map [(kView, .null), (kPubkey, .bytes a.signer.pubkey), (kSender, .text a.signer.sender),
      (kSignature, .bytes a.signer.sig)]

-- Read a pull answer: `view` null says the responder serves none.
def PullAnswer.ofWire : Wire → Option PullAnswer
  -- A map: read each field by its key.
  | .map es =>
    match field kView es, Signer.ofEntries es with
    -- Serves none.
    | some .null, some g => some ⟨none, g⟩
    -- Serves the definition named: read the root and the count too.
    | some (.cid v), some g =>
      match (field kRoot es).bind asOptCid, (field kCount es).bind asUint with
      -- Both present.
      | some r, some c => some ⟨some ⟨r, v, c⟩, g⟩
      -- One missing or of the wrong type.
      | _, _ => none
    -- `view` missing or of the wrong type, or the signer missing.
    | _, _ => none
  -- Not a map.
  | _ => none

-- A pull answer reads back, whether it serves a definition or none.
theorem PullAnswer.ofWire_toWire (a : PullAnswer) : PullAnswer.ofWire a.toWire = some a := by
  -- Look at what it serves.
  obtain ⟨sv, g⟩ := a
  -- None, or a definition: look each field up and read it.
  cases sv <;> simp [PullAnswer.toWire, PullAnswer.ofWire, Signer.ofEntries, field, kRoot, kView,
    kCount, kPubkey, kSender, kSignature, asCid, asUint, asBytes, asText, asOptCid_optCid]

-- A group request as a map, keys in canonical order.
def GroupRequest.toWire (q : GroupRequest) : Wire :=
  -- From, view, group, public key, header, sender, signature.
  .map [(kFrom, .uint q.fromIdx), (kView, q.view.toWire), (kGroup, .bytes q.group.val),
    (kPubkey, .bytes q.signer.pubkey), (kHeader, .cid q.header), (kSender, .text q.signer.sender),
    (kSignature, .bytes q.signer.sig)]

-- Read a group request.
def GroupRequest.ofWire : Wire → Option GroupRequest
  -- A map: read each field by its key.
  | .map es =>
    match (field kFrom es).bind asUint, (field kView es).bind ViewRef.ofWire,
        (field kGroup es).bind asGid, (field kHeader es).bind asCid, Signer.ofEntries es with
    -- Every field present and of the right type.
    | some f, some v, some g, some h, some s => some ⟨v, g, h, f, s⟩
    -- A field missing or of the wrong type.
    | _, _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A group request reads back.
theorem GroupRequest.ofWire_toWire (q : GroupRequest) : GroupRequest.ofWire q.toWire = some q := by
  -- Look each field up and read it.
  simp [GroupRequest.toWire, GroupRequest.ofWire, Signer.ofEntries, field, kFrom, kView, kGroup,
    kHeader, kPubkey, kSender, kSignature, asUint, asCid, asBytes, asText, ViewRef.ofWire_toWire,
    asGid_bytes]

-- A group reply as a map, keys in canonical order.
def GroupReply.toWire (r : GroupReply) : Wire :=
  match r.page with
  -- Serving: next, items, public key, header, sender, signature.
  | some p =>
    .map [(kNext, optUint p.next), (kItems, .array (p.items.map itemWire)),
      (kPubkey, .bytes r.signer.pubkey), (kHeader, .cid p.header), (kSender, .text r.signer.sender),
      (kSignature, .bytes r.signer.sig)]
  -- Not serving: `header` null, among the signer's keys.
  | none =>
    .map [(kPubkey, .bytes r.signer.pubkey), (kHeader, .null), (kSender, .text r.signer.sender),
      (kSignature, .bytes r.signer.sig)]

-- Read a group reply: `header` null says the responder does not serve the group.
def GroupReply.ofWire : Wire → Option GroupReply
  -- A map: read each field by its key.
  | .map es =>
    match field kHeader es, Signer.ofEntries es with
    -- Not served.
    | some .null, some s => some ⟨none, s⟩
    -- Served: read the page's next index and items too.
    | some (.cid h), some s =>
      match (field kNext es).bind asOptUint,
          (field kItems es).bind (fun w => match w with | .array xs => asItems xs | _ => none) with
      -- Both present and of the right type.
      | some n, some is => some ⟨some ⟨h, is, n⟩, s⟩
      -- One missing or of the wrong type.
      | _, _ => none
    -- `header` missing or of the wrong type, or the signer missing.
    | _, _ => none
  -- Not a map.
  | _ => none

-- A group reply reads back, whether it carries a page or says the group is not served.
theorem GroupReply.ofWire_toWire (r : GroupReply) : GroupReply.ofWire r.toWire = some r := by
  -- Look at what it carries.
  obtain ⟨pg, g⟩ := r
  -- Not served, or a page: look each field up and read it.
  cases pg <;> simp [GroupReply.toWire, GroupReply.ofWire, Signer.ofEntries, field, kNext, kItems,
    kHeader, kPubkey, kSender, kSignature, asCid, asBytes, asText, asOptUint_optUint, asItems_map]

-- A leaf-set request as a map, keys in canonical order.
def LeafSetRequest.toWire (q : LeafSetRequest) : Wire :=
  -- Leaf, view, group, then the signer.
  .map [(kLeaf, .bytes q.leaf.val), (kView, q.view.toWire), (kGroup, .bytes q.group.val),
    (kPubkey, .bytes q.signer.pubkey), (kSender, .text q.signer.sender),
    (kSignature, .bytes q.signer.sig)]

-- Read a leaf-set request.
def LeafSetRequest.ofWire : Wire → Option LeafSetRequest
  -- A map: read each field by its key.
  | .map es =>
    match (field kLeaf es).bind asGid, (field kView es).bind ViewRef.ofWire,
        (field kGroup es).bind asGid, Signer.ofEntries es with
    -- Every field present and of the right type.
    | some l, some v, some g, some s => some ⟨v, g, l, s⟩
    -- A field missing or of the wrong type.
    | _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A leaf-set request reads back.
theorem LeafSetRequest.ofWire_toWire (q : LeafSetRequest) :
    LeafSetRequest.ofWire q.toWire = some q := by
  -- Look each field up and read it.
  simp [LeafSetRequest.toWire, LeafSetRequest.ofWire, Signer.ofEntries, field, kLeaf, kView, kGroup,
    kPubkey, kSender, kSignature, asBytes, asText, ViewRef.ofWire_toWire, asGid_bytes]

-- A set, or none, as a value.
def optCids : Option (List CidV1) → Wire
  -- None: null.
  | none => .null
  -- An array of CIDs.
  | some cs => .array (cs.map .cid)

-- A value that must be an array of CIDs, or null.
def asOptCids : Wire → Option (Option (List CidV1))
  -- Null.
  | .null => some none
  -- An array: every value a CID.
  | .array xs => (asCids xs).map some
  -- Anything else.
  | _ => none

-- A set, or none, reads back.
theorem asOptCids_optCids (o : Option (List CidV1)) : asOptCids (optCids o) = some o := by
  -- Null or an array.
  cases o <;> simp [optCids, asOptCids, asCids_map]

-- A leaf-set reply as a map, keys in canonical order.
def LeafSetReply.toWire (r : LeafSetReply) : Wire :=
  -- Set, then the signer.
  .map [(kSet, optCids r.set), (kPubkey, .bytes r.signer.pubkey), (kSender, .text r.signer.sender),
    (kSignature, .bytes r.signer.sig)]

-- Read a leaf-set reply.
def LeafSetReply.ofWire : Wire → Option LeafSetReply
  -- A map: read each field by its key.
  | .map es =>
    match (field kSet es).bind asOptCids, Signer.ofEntries es with
    -- Both present and of the right type.
    | some c, some s => some ⟨c, s⟩
    -- One missing or of the wrong type.
    | _, _ => none
  -- Not a map.
  | _ => none

-- A leaf-set reply reads back.
theorem LeafSetReply.ofWire_toWire (r : LeafSetReply) : LeafSetReply.ofWire r.toWire = some r := by
  -- Look each field up and read it.
  simp [LeafSetReply.toWire, LeafSetReply.ofWire, Signer.ofEntries, field, kSet, kPubkey, kSender,
    kSignature, asBytes, asText, asOptCids_optCids]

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

-- An array of CIDs is canonical.
theorem canonicalAll_cids (cs : List CidV1) : canonicalAll (cs.map .cid) = true := by
  -- One at a time.
  induction cs with
  -- None.
  | nil => simp [canonicalAll]
  -- A first, then the rest.
  | cons c cs ih => simp [canonicalAll, Canonical, ih]

-- A view reference's map is canonical.
theorem ViewRef.toWire_canonical (r : ViewRef) : Canonical r.toWire = true := by
  -- Its keys are in order.
  have hk : ViewBlockEncoding.inOrder refKeys = true := by decide
  -- And its values are a text and a CID.
  simp only [refKeys] at hk
  simp [ViewRef.toWire, Canonical, canonicalEntries, hk]

-- A push's map is canonical.
theorem ViewPush.toWire_canonical (p : ViewPush) : Canonical p.toWire = true := by
  -- Its keys are in order.
  have hk : ViewBlockEncoding.inOrder pushKeys = true := by decide
  -- And so is every value in it.
  simp only [pushKeys] at hk
  simp [ViewPush.toWire, Canonical, canonicalEntries, hk, ViewRef.toWire_canonical,
    canonicalAll_bytes]

-- A pull answer's map is canonical, whether it serves a definition or none.
theorem PullAnswer.toWire_canonical (a : PullAnswer) : Canonical a.toWire = true := by
  -- Both key lists are in order.
  have hk : ViewBlockEncoding.inOrder answerKeys = true := by decide
  have hn : ViewBlockEncoding.inOrder noneKeys = true := by decide
  simp only [answerKeys, noneKeys] at hk hn
  -- Look at what it serves.
  obtain ⟨sv, g⟩ := a
  cases sv with
  -- None: `view` null and the signer.
  | none => simp [PullAnswer.toWire, Canonical, canonicalEntries, hn]
  -- A definition: its root is null or a CID.
  | some s =>
    have hr : Canonical (optCid s.root) = true := by cases s.root <;> simp [optCid, Canonical]
    simp [PullAnswer.toWire, Canonical, canonicalEntries, hk, hr]

-- A group request's map is canonical.
theorem GroupRequest.toWire_canonical (q : GroupRequest) : Canonical q.toWire = true := by
  -- Its keys are in order.
  have hk : ViewBlockEncoding.inOrder requestKeys = true := by decide
  -- And so is every value in it.
  simp only [requestKeys] at hk
  simp [GroupRequest.toWire, Canonical, canonicalEntries, hk, ViewRef.toWire_canonical]

-- A group reply's map is canonical, whether it carries a page or says the group is not served.
theorem GroupReply.toWire_canonical (r : GroupReply) : Canonical r.toWire = true := by
  -- Both key lists are in order.
  have hk : ViewBlockEncoding.inOrder replyKeys = true := by decide
  have hs : ViewBlockEncoding.inOrder notServedKeys = true := by decide
  simp only [replyKeys, notServedKeys] at hk hs
  -- Look at what it carries.
  obtain ⟨pg, g⟩ := r
  cases pg with
  -- Not served: `header` null among the signer's keys.
  | none => simp [GroupReply.toWire, Canonical, canonicalEntries, hs]
  -- A page: its next index is null or a number.
  | some p =>
    have hn : Canonical (optUint p.next) = true := by cases p.next <;> simp [optUint, Canonical]
    simp [GroupReply.toWire, Canonical, canonicalEntries, hk, hn, canonicalAll_items]

-- A leaf-set request's map is canonical.
theorem LeafSetRequest.toWire_canonical (q : LeafSetRequest) : Canonical q.toWire = true := by
  -- Its keys are in order.
  have hk : ViewBlockEncoding.inOrder leafReqKeys = true := by decide
  -- And so is every value in it.
  simp only [leafReqKeys] at hk
  simp [LeafSetRequest.toWire, Canonical, canonicalEntries, hk, ViewRef.toWire_canonical]

-- A leaf-set reply's map is canonical.
theorem LeafSetReply.toWire_canonical (r : LeafSetReply) : Canonical r.toWire = true := by
  -- Its keys are in order.
  have hk : ViewBlockEncoding.inOrder leafReplyKeys = true := by decide
  -- Its set is null or an array of CIDs.
  have hs : Canonical (optCids r.set) = true := by
    cases r.set <;> simp [optCids, Canonical, canonicalAll_cids]
  -- And so is every value in it.
  simp only [leafReplyKeys] at hk
  simp [LeafSetReply.toWire, Canonical, canonicalEntries, hk, hs]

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
-- A leaf-set request's bytes.
def encodeLeafReq (q : LeafSetRequest) : Bytes := ser q.toWire
-- Read a leaf-set request's bytes.
def decodeLeafReq (b : Bytes) : Option LeafSetRequest := (deser b).bind LeafSetRequest.ofWire
-- A leaf-set reply's bytes.
def encodeLeafReply (r : LeafSetReply) : Bytes := ser r.toWire
-- Read a leaf-set reply's bytes.
def decodeLeafReply (b : Bytes) : Option LeafSetReply := (deser b).bind LeafSetReply.ofWire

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

include hser in
-- A leaf-set request's bytes read back to the request.
theorem decode_encode_leaf_request (q : LeafSetRequest) :
    decodeLeafReq deser (encodeLeafReq ser q) = some q := by
  -- The codec reads back the map, and the map reads back the request.
  simp [decodeLeafReq, encodeLeafReq, hser _ (LeafSetRequest.toWire_canonical q),
    LeafSetRequest.ofWire_toWire]

include hser in
-- A leaf-set reply's bytes read back to the reply.
theorem decode_encode_leaf_reply (r : LeafSetReply) :
    decodeLeafReply deser (encodeLeafReply ser r) = some r := by
  -- The codec reads back the map, and the map reads back the reply.
  simp [decodeLeafReply, encodeLeafReply, hser _ (LeafSetReply.toWire_canonical r),
    LeafSetReply.ofWire_toWire]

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

include hser in
-- Two leaf-set requests written as the same bytes are the same request.
theorem encode_inj_leaf_request {a b : LeafSetRequest}
    (e : encodeLeafReq ser a = encodeLeafReq ser b) : a = b :=
  -- The request writer has a reader.
  inj_of_reads (decode_encode_leaf_request ser deser hser) e

include hser in
-- Two leaf-set replies written as the same bytes are the same reply.
theorem encode_inj_leaf_reply {a b : LeafSetReply}
    (e : encodeLeafReply ser a = encodeLeafReply ser b) : a = b :=
  -- The reply writer has a reader.
  inj_of_reads (decode_encode_leaf_reply ser deser hser) e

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
def mkPush (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer) : ViewPush :=
  -- Within the budget: every item, in order.
  if total items ≤ budget then ⟨view, header, items, false, signer⟩
  -- Past it: the header only.
  else ⟨view, header, [], true, signer⟩

-- A push never carries more item bytes than the budget.
theorem mkPush_within (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer) :
    total (mkPush budget view header items signer).items ≤ budget := by
  -- Look at which branch was taken.
  unfold mkPush
  -- Within: the items' total is within; past: no items.
  split <;> simp_all [total]

-- A push is deferred exactly when its version's items pass the budget.
theorem mkPush_deferred_iff (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer) :
    (mkPush budget view header items signer).deferred = true ↔ budget < total items := by
  -- Look at which branch was taken.
  unfold mkPush
  -- Each branch says what it says.
  split <;> simp <;> omega

-- A push that is not deferred carries every item of its version, in order.
theorem mkPush_inline_all (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer)
    (h : (mkPush budget view header items signer).deferred = false) :
    (mkPush budget view header items signer).items = items := by
  -- Look at which branch was taken.
  unfold mkPush at h ⊢
  -- Inline: the items; deferred contradicts the assumption.
  split <;> simp_all

-- A deferred push carries no items: never some of them.
theorem mkPush_deferred_empty (budget : Nat) (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer)
    (h : (mkPush budget view header items signer).deferred = true) :
    (mkPush budget view header items signer).items = [] := by
  -- Look at which branch was taken.
  unfold mkPush at h ⊢
  -- Inline contradicts the assumption; deferred carries nothing.
  split <;> simp_all

/-! ## The most entries a receiver reads of a message -/

-- The fewest bytes a view item takes: it names two CIDs of 36 bytes, its index and its output,
-- under their keys, which make 109 bytes. 100 leaves room.
def minItemBytes : Nat := 100

-- `MAX_VIEW_ITEMS`: the most items a receiver reads of a push or a page, 10,485.
def maxItems : Nat := inlineBudget / minItemBytes

-- Items of at least the fewest bytes: their number is within what their bytes allow.
theorem few_items : ∀ items : List ByteStr, (∀ i ∈ items, minItemBytes ≤ i.val.length) →
    items.length * minItemBytes ≤ total items
  -- None.
  | [], _ => by simp [total]
  -- The first, then the rest.
  | i :: is, h => by
    -- The first takes its bytes.
    have first := h i (by simp)
    -- So do the rest.
    have rest := few_items is (fun j hj => h j (by simp [hj]))
    -- Count both.
    simp only [total, List.length_cons, Nat.add_mul, Nat.one_mul]
    -- Arithmetic.
    omega

-- An honest push is never past the limit, so a receiver that stops there drops none.
theorem mkPush_few (view : ViewRef) (header : ByteStr) (items : List ByteStr) (signer : Signer)
    (h : ∀ i ∈ items, minItemBytes ≤ i.val.length) :
    (mkPush inlineBudget view header items signer).items.length ≤ maxItems := by
  -- Its items are within the budget.
  have within := mkPush_within inlineBudget view header items signer
  -- They are the version's, or none.
  have each : ∀ i ∈ (mkPush inlineBudget view header items signer).items,
      minItemBytes ≤ i.val.length := by
    -- One of them.
    intro i hi
    -- Inline or deferred.
    unfold mkPush at hi
    -- Inline, one of the version's; deferred, there is none.
    split at hi
    · exact h i hi
    · simp at hi
  -- So they are few.
  have few := few_items _ each
  -- Arithmetic.
  unfold maxItems; unfold minItemBytes at *; omega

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

-- Entries of at least the fewest bytes: their number is within what their bytes allow.
theorem few_entries : ∀ l : List Entry, (∀ e ∈ l, minItemBytes ≤ e.2.2.val.length) →
    l.length * minItemBytes ≤ sizes l
  -- None.
  | [], _ => by simp [sizes]
  -- The first, then the rest.
  | e :: es, h => by
    -- The first takes its block's bytes.
    have first := h e (by simp)
    -- So do the rest.
    have rest := few_entries es (fun j hj => h j (by simp [hj]))
    -- Count both, the first with its CID.
    simp only [sizes, size, List.length_cons, Nat.add_mul, Nat.one_mul]
    -- Arithmetic.
    omega

/-! ## The lone-item cap and the group fetch's reply limit -/

-- `MAX_VIEW_GROUP_ITEM`: the largest view item block a page carries, the message limit
-- document sync works under (`MAX_MESSAGE_SIZE`), 16 MiB.
def maxBlockBytes : Nat := 16777216

-- The most bytes an item's CID takes: a `cid::Cid` holds a digest of at most 64 bytes, behind
-- its version, codec, hash code and length.
def maxCidBytes : Nat := 86

-- The largest entry a responder sends: a block within the cap, and its CID.
def maxEntryBytes : Nat := maxBlockBytes + maxCidBytes

-- `VIEW_GROUP_PAGE_BUDGET`: the item bytes a page carries beyond its first item, 1 MiB.
def groupPageBudget : Nat := 1048576

-- `MAX_VIEW_GROUP_REPLY`: a lone item at the cap, with room to spare of four budgets, which also
-- holds a full page and the CIDs and lengths of its many small items.
def maxGroupReply : Nat := maxBlockBytes + 4 * groupPageBudget

-- An entry the responder sends: its block within the cap (the responder's `page` in
-- `group.rs` refuses a larger one, ending the fetch unanswered) and its CID a `cid::Cid`.
def entryBounded (e : Entry) : Prop :=
  -- The block within the cap, and the CID within its most.
  e.2.2.val.length ≤ maxBlockBytes ∧ e.2.1.val.bytes.length ≤ maxCidBytes

-- An entry within the cap takes at most `maxEntryBytes` of a reply.
theorem size_bounded (e : Entry) (h : entryBounded e) : size e ≤ maxEntryBytes := by
  -- The block's bound and the CID's.
  obtain ⟨h1, h2⟩ := h
  -- The size is the CID's bytes and the block's.
  unfold size maxEntryBytes
  -- Arithmetic.
  omega

-- Once the bytes used pass the budget, `fill` takes nothing more.
theorem fill_over (budget used : Nat) (h : budget < used) :
    ∀ l : List Entry, (fill budget used l).1 = []
  -- Nothing given.
  | [] => rfl
  -- An entry: it cannot fit, since the budget is already passed.
  | e :: es => by
    -- Taken or not.
    unfold fill
    -- Look at the branch.
    split
    -- Taken would need it to fit, which it cannot.
    · rename_i hf; exact absurd hf (by omega)
    -- Not taken: nothing.
    · rfl

-- A page is within its budget, or is its first entry alone: the lone-item case.
theorem page_within_or_lone (budget : Nat) (e : Entry) (es : List Entry) :
    sizes (pageOf budget (e :: es)).1 ≤ budget ∨ (pageOf budget (e :: es)).1 = [e] := by
  -- The first entry fits the budget or not.
  by_cases h : size e ≤ budget
  -- It fits: the page stays within the budget.
  · left
    -- The page's bound.
    have := page_bound budget e es
    -- `max budget (size e)` is the budget here.
    omega
  -- It does not: nothing fits after it, so it is alone.
  · right
    -- The first entry, then what fill takes after it.
    simp only [pageOf]
    -- Which is nothing.
    rw [fill_over budget (size e) (by omega) es]

-- An honest page is never past the limit, so a requester that stops there drops none.
theorem page_few (l : List Entry) (h : ∀ e ∈ l, minItemBytes ≤ e.2.2.val.length) :
    (pageOf groupPageBudget l).1.length ≤ maxItems := by
  -- No entries, or a first one.
  cases l with
  -- No entries: an empty page.
  | nil => simp [pageOf]
  -- A first entry: within the budget or alone.
  | cons e es =>
    -- The two cases.
    rcases page_within_or_lone groupPageBudget e es with within | lone
    -- Within the budget: few, as each takes its bytes.
    · have few := few_entries (pageOf groupPageBudget (e :: es)).1
        (fun x hx => h x (page_whole_entries _ _ x hx))
      -- Arithmetic.
      unfold maxItems; unfold minItemBytes groupPageBudget inlineBudget at *; omega
    -- Alone: one.
    · rw [lone, List.length_singleton]; decide

-- A page of entries within the cap, under a budget the cap holds, is within the entry cap:
-- within the budget, or one lone item of up to 16 MiB and its CID.
theorem page_within_cap (budget : Nat) (l : List Entry) (hb : budget ≤ maxEntryBytes)
    (hl : ∀ e ∈ l, entryBounded e) : sizes (pageOf budget l).1 ≤ maxEntryBytes := by
  -- No entries, or a first one.
  cases l with
  -- No entries: an empty page.
  | nil => simp [pageOf, sizes]
  -- A first entry: within the budget or alone.
  | cons e es =>
    -- The two cases.
    rcases page_within_or_lone budget e es with h | h
    -- Within the budget, which the cap holds.
    · omega
    -- Alone: within the cap.
    · rw [h]
      -- The lone entry's size.
      have := size_bounded e (hl e (by simp))
      -- Count it.
      simp only [sizes]; omega

-- Every reply of the group fetch fits `MAX_VIEW_GROUP_REPLY`, given the codec's bounds: a reply
-- holding one entry takes at most 64 KiB past it (`hone`: the header CID, the next index and the
-- signer's fields), and a page within the budget at most four budgets in all (`hpage`), the CIDs
-- and lengths of many small entries included. The old limit, four budgets alone, refused every
-- lone item past it.
theorem reply_fits (frameLen : List Entry → Nat) (hone : ∀ e, frameLen [e] ≤ size e + 65536)
    (hpage : ∀ p, sizes p ≤ groupPageBudget → frameLen p ≤ 4 * groupPageBudget)
    (l : List Entry) (hl : ∀ e ∈ l, entryBounded e) :
    frameLen (pageOf groupPageBudget l).1 ≤ maxGroupReply := by
  -- No entries, or a first one.
  cases l with
  -- No entries: an empty page, within the budget.
  | nil =>
    -- The empty page's frame.
    have := hpage [] (by simp [sizes])
    -- The page is empty.
    simp only [pageOf]
    -- Within the limit.
    simp only [maxGroupReply, maxBlockBytes] at *; omega
  -- A first entry: within the budget or alone.
  | cons e es =>
    -- The two cases.
    rcases page_within_or_lone groupPageBudget e es with h | h
    -- Within the budget: four budgets at most.
    · have := hpage _ h
      -- Within the limit.
      simp only [maxGroupReply, maxBlockBytes] at *; omega
    -- Alone: the item and 64 KiB.
    · rw [h]
      -- The frame of one entry.
      have h1 := hone e
      -- The entry within the cap.
      have h2 := size_bounded e (hl e (by simp))
      -- Within the limit.
      simp only [maxGroupReply, maxEntryBytes, maxCidBytes, maxBlockBytes, groupPageBudget] at *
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

/-! ## The signing preimage: the message without its `Signature` key -/

-- The bytes a signature covers: the message's map with the `Signature` entry left out, not
-- written with empty bytes. Rust's `sign_with_transport` sets the signature to `None` and the
-- field is skipped when `None`; Go's `omitempty` leaves it out the same way.
def preimage : Wire → Wire
  -- A map: every entry but the signature's.
  | .map es => .map (es.filter (fun e => e.1 ≠ kSignature))
  -- Anything else: no message is anything else, so it stays as it is.
  | w => w

-- No `Signature` entry survives in the entries the preimage keeps.
theorem field_signature_filter (es : List (Text × Wire)) :
    field kSignature (es.filter (fun e => e.1 ≠ kSignature)) = none := by
  -- One entry at a time.
  induction es with
  -- None: nothing to find.
  | nil => rfl
  -- A first entry: dropped if it is the signature, kept and passed over otherwise.
  | cons e rest ih =>
    -- Put the rest's claim in the same form the goal takes.
    simp only [ne_eq, decide_not] at ih
    -- Split on whether the entry is the signature.
    by_cases h : e.1 = kSignature
    -- It is: the filter drops it, and the rest holds none.
    · simpa [List.filter, h] using ih
    -- It is not: the lookup passes over it to the rest, which holds none.
    · simpa [List.filter, h, field] using ih

-- The preimage of a map holds no `Signature` key at all.
theorem preimage_omits_signature (es : List (Text × Wire)) :
    ∃ es', preimage (.map es) = .map es' ∧ field kSignature es' = none :=
  -- The kept entries, which hold no signature.
  ⟨_, rfl, field_signature_filter es⟩

-- The preimage is not the message written with an empty signature: that map holds one
-- entry more, a `Signature` key with empty bytes, which the preimage leaves out.
theorem preimage_ne_empty_signature (es : List (Text × Wire)) :
    preimage (.map es) ≠ .map (es.filter (fun e => e.1 ≠ kSignature) ++ [(kSignature, .bytes ⟨[], rfl⟩)]) := by
  -- Suppose they were the same map.
  intro h
  -- Then they hold the same entries.
  simp only [preimage, Wire.map.injEq] at h
  -- But one list is the other with an entry more, so their lengths differ.
  have hl := congrArg List.length h
  -- One more than itself: impossible.
  simp at hl

-- A push's preimage does not depend on its signature: the signer signs bytes that are fixed
-- before the signature exists.
theorem ViewPush.preimage_sig (p : ViewPush) (g : ByteStr) :
    preimage ({ p with signer := { p.signer with sig := g } } : ViewPush).toWire = preimage p.toWire := by
  -- The signature is the one entry the preimage drops.
  simp [preimage, ViewPush.toWire, List.filter, kSignature, kView, kItems, kPubkey, kHeader,
    kSender, kDeferred]

-- A pull answer's preimage does not depend on its signature.
theorem PullAnswer.preimage_sig (a : PullAnswer) (g : ByteStr) :
    preimage ({ a with signer := { a.signer with sig := g } } : PullAnswer).toWire =
      preimage a.toWire := by
  -- Whatever it serves, the signature is the one entry dropped.
  cases h : a.serves <;>
    simp [preimage, PullAnswer.toWire, h, List.filter, kSignature, kView, kRoot, kCount,
      kPubkey, kSender]

-- A group request's preimage does not depend on its signature.
theorem GroupRequest.preimage_sig (q : GroupRequest) (g : ByteStr) :
    preimage ({ q with signer := { q.signer with sig := g } } : GroupRequest).toWire =
      preimage q.toWire := by
  -- The signature is the one entry dropped.
  simp [preimage, GroupRequest.toWire, List.filter, kSignature, kFrom, kView, kGroup, kPubkey,
    kHeader, kSender]

-- A group reply's preimage does not depend on its signature.
theorem GroupReply.preimage_sig (r : GroupReply) (g : ByteStr) :
    preimage ({ r with signer := { r.signer with sig := g } } : GroupReply).toWire =
      preimage r.toWire := by
  -- Whether it serves the group or not, the signature is the one entry dropped.
  cases h : r.page <;>
    simp [preimage, GroupReply.toWire, h, List.filter, kSignature, kNext, kItems, kPubkey,
      kHeader, kSender]

-- A leaf-set request's preimage does not depend on its signature.
theorem LeafSetRequest.preimage_sig (q : LeafSetRequest) (g : ByteStr) :
    preimage ({ q with signer := { q.signer with sig := g } } : LeafSetRequest).toWire =
      preimage q.toWire := by
  -- The signature is the one entry dropped.
  simp [preimage, LeafSetRequest.toWire, List.filter, kSignature, kLeaf, kView, kGroup, kPubkey,
    kSender]

-- A leaf-set reply's preimage does not depend on its signature.
theorem LeafSetReply.preimage_sig (r : LeafSetReply) (g : ByteStr) :
    preimage ({ r with signer := { r.signer with sig := g } } : LeafSetReply).toWire =
      preimage r.toWire := by
  -- The signature is the one entry dropped.
  simp [preimage, LeafSetReply.toWire, List.filter, kSignature, kSet, kPubkey, kSender]

/-! ## Whether a receiver hears a message: the signature, bound to the sender -/

-- What checking a signature needs, as parameters: the signature check, and the peer ID a
-- public key derives. Neither is proved here: they are the crypto library's.
structure Crypto where
  -- Whether a signature by a key verifies over some bytes' value.
  verify : ByteStr → Wire → ByteStr → Bool
  -- The peer ID a public key derives.
  peerOf : ByteStr → Text

-- Whether a receiver hears message `w` signed by `s` that arrived from transport peer `from`:
-- the signature is there, verifies against the key over the preimage, the key derives the
-- `SenderID`, and the `SenderID` is the peer it came from. Anything else is taken as never
-- received.
def heard (c : Crypto) (fromPeer : Text) (w : Wire) (s : Signer) : Bool :=
  -- A signature, not an empty one.
  !s.sig.val.isEmpty &&
  -- That verifies over the bytes without the `Signature` key.
  c.verify s.pubkey (preimage w) s.sig &&
  -- A key that derives the sender's peer ID.
  decide (c.peerOf s.pubkey = s.sender) &&
  -- A sender that is the peer the message came from.
  decide (s.sender = fromPeer)

-- A heard message's key derives the peer it came from, and its `SenderID` names that peer.
theorem heard_binds_sender (c : Crypto) (fromPeer : Text) (w : Wire) (s : Signer)
    (h : heard c fromPeer w s = true) : c.peerOf s.pubkey = fromPeer ∧ s.sender = fromPeer := by
  -- Each check passed.
  simp only [heard, Bool.and_eq_true, decide_eq_true_eq] at h
  -- The key derives the sender, which is the peer.
  exact ⟨h.1.2.trans h.2, h.2⟩

-- A heard message carries a signature that verifies over its preimage.
theorem heard_needs_signature (c : Crypto) (fromPeer : Text) (w : Wire) (s : Signer)
    (h : heard c fromPeer w s = true) :
    s.sig.val ≠ [] ∧ c.verify s.pubkey (preimage w) s.sig = true := by
  -- Each check passed.
  simp only [heard, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff] at h
  -- The first two are these.
  exact ⟨h.1.1.1, h.1.1.2⟩

-- A message whose key does not derive its `SenderID` is not heard, however well it is signed.
theorem forged_sender_not_heard (c : Crypto) (fromPeer : Text) (w : Wire) (s : Signer)
    (hf : c.peerOf s.pubkey ≠ s.sender) : heard c fromPeer w s = false := by
  -- The key check fails.
  simp [heard, hf]

-- The check without the binding: the signature alone, as a receiver that skipped it would run.
def heardSigOnly (c : Crypto) (w : Wire) (s : Signer) : Bool :=
  -- A signature that verifies, and nothing about who holds the key.
  !s.sig.val.isEmpty && c.verify s.pubkey (preimage w) s.sig

-- RED (signature only): a peer that signs with a throwaway key of its own and names another
-- node in `SenderID` is heard by a check of the signature alone, though its key derives
-- neither that node nor, here, the `SenderID` it claims.
theorem red_unbound_key_hears_forgery :
    ∃ (c : Crypto) (w : Wire) (s : Signer),
      heardSigOnly c w s = true ∧ c.peerOf s.pubkey ≠ s.sender ∧ heard c s.sender w s = false := by
  -- Every signature verifies; every key derives the peer ID "a"; the message claims "b".
  refine ⟨⟨fun _ _ _ => true, fun _ => ⟨[97], by decide⟩⟩, .null,
    ⟨⟨[98], by decide⟩, ⟨[1], by decide⟩, ⟨[1], by decide⟩⟩, ?_, ?_, ?_⟩
  -- The signature alone passes.
  · rfl
  -- The key derives "a", not "b".
  · decide
  -- The bound check does not hear it.
  · decide

end ViewSyncMessages
