import ViewSyncMessages

/-
# ProllyPullMessages: the prolly pull's node fetch, its two messages and their pages

The story, in plain words. A prolly pull runs on one stream between two nodes. The opener (the
requester) walks down a peer's tree and needs some of the peer's nodes; the peer (the
responder) holds them. Once the root is known, the walk names the nodes it wants, by hash, in
a queue. The requester takes up to 1024 of them from the front of the queue and sends a
`ProllyNodeRequest`: their CIDs, in queue order. The responder answers with a
`ProllyNodeReply`: a page of `[cid, bytes]` pairs, a run of the asked nodes from the front of
the request, in its order, that stops at the first node it does not hold and before the node
that would take the page past 1 MiB of node bytes; the first node it holds always goes, so a
page is never empty while the responder holds the next node. prolly caps no item, so the pull
states a contract for the trees it carries: every item at most 4 KiB, so every node at most
its level byte and count, a chunk's 64 KiB cap and one last item (`maxNodeBytes`), which fits
a page alone. The same stream also carries blocks beside the tree, named by CIDs that name no
node (`NodeSource::block`); a block may be up to the 16 MiB message limit document sync works
under, and one that alone passes the page budget goes in a reply of its own. The responder
refuses to send a node past the node cap or a block past the message limit, so every page of
nodes it sends is within 1 MiB and every page at all is within 16 MiB, and the reply around it
fits the opener's limit for what it asked: `MAX_PULL_REPLY` for nodes, `MAX_PULL_BLOCK_REPLY`
for blocks. The requester takes the
page: every pair must name the next node of its queue, and its bytes must hash to that node's
hash. It pops what it took and asks again for the rest, until the queue is empty. A reply it
does not take fails the pull with one of two errors: `PullNodeMissing` for an empty page, and
`PullUnanswered` for every other bad reply, bytes that do not hash to their node included, so
the caller asks the next peer the same way whatever broke the reply.

Both messages are DAG-CBOR maps whose keys are written in canonical order, and both carry the
signer's three fields, `Pubkey`, `SenderID` and `Signature`, as every view sync message does
(`ViewSyncMessages.Signer`). Unlike `ViewSyncMessages`, which writes the `Signature` key
always, this model writes it only when the signature is not empty, as the Rust field's
`skip_serializing_if = "Vec::is_empty"` does, and reads a missing key as an empty signature,
as its `default` does. So the bytes a signature covers are exactly the message written with
an empty signature.

Who acts: a requester that asks and takes pages, a responder that builds them from what it
holds, and the CBOR codec between them. What must never happen:
- a message that reads back as another, or two messages written as the same bytes;
- a page that is not a run from the front of the request, holds a node the responder does not
  hold, passes the budget with more than one node, or is empty while the responder holds the
  first node asked for;
- a page of tree nodes within the contract that passes 1 MiB, a page that passes 16 MiB, or a
  reply around either that the opener's limit for it refuses;
- a request for more than 1024 nodes answered;
- the requester taking a node it did not ask for, out of order, twice, or whose bytes do not
  hash to the node it names;
- a fetch from a responder that holds every wanted node failing to end with all of them.

The proofs:
- `keys_canonical`, `NodeRequest.toWire_canonical`, `NodeReply.toWire_canonical`: every map's
  keys, the signer's included and with or without `Signature`, are in canonical order;
- `NodeRequest.ofWire_toWire`, `NodeReply.ofWire_toWire`, `decode_encode_request`,
  `decode_encode_reply`, `encode_inj_request`, `encode_inj_reply`: each message reads back,
  signer's fields included, and its writer is injective, given the codec contract that
  `ViewSyncMessages` states (`hser`);
- `NodeRequest.preimage_unsigned`, `NodeReply.preimage_unsigned`, `*.preimage_sig`: the bytes
  a signature covers are the message written with an empty signature, and do not depend on the
  signature; `request_heard_binds_sender`, `reply_heard_binds_sender`: a message is heard only
  from the peer whose key signed it;
- `serve_refuses_too_many`, `serve_answers`, `answer_within_or_single`: a request for more
  than 1024 nodes gets no page, and every page sent is within 1 MiB of node bytes or one node;
- `maxNode_within_page`, `page_within_block`, `page_within_or_lone`, `page_within_bounded`,
  `answer_within`, `answer_within_block`, `answer_fits_reply`, `answer_fits_block_reply`: the
  largest node the contract allows fits a page alone, so a page of nodes is always within 1 MiB
  and its reply fits `MAX_PULL_REPLY`; any page, a lone block included, is within 16 MiB and its
  reply fits `MAX_PULL_BLOCK_REPLY`, given the codec's envelope bound (`hframe`);
- `page_prefix`, `page_held`, `page_within_or_single`, `page_starts`, `page_empty_iff`,
  `page_takes_all`: a page is a run from the front of the request of nodes the responder holds,
  within the budget unless it is one node alone, starts with the first node when that one is
  held, is empty exactly when it is not, and is the whole request when every node is held and
  they fit;
- `receive_taken_prefix`, `receive_taken_hashes`, `receive_taken_names`,
  `receive_taken_count`, `receive_taken_progress`, `receive_taken_nodup`,
  `receive_refuses_bad_bytes`, `receive_refuses_unasked`: a page the requester takes is a run
  of whole nodes from the front of its queue, each named by its CID and hashing to it, no more
  than it asked for, never empty, never a node twice; a pair whose bytes do not hash to the
  node its CID names, or that names a node not in the queue, makes the page refused;
- `receive_ne_missing`, `refused_unanswered`, `receive_bad_bytes_unanswered`,
  `receive_unasked_unanswered`: only an empty page is a missing node, and every other refused
  reply, bad bytes and unasked nodes included, fails the pull as `PullUnanswered`;
- `honest_page_taken`, `fetch_all`: an honest responder's page is taken, and asking again for
  what a page left out ends with every wanted node, once each, in order.

What the model trusts. The CBOR codec's contract (`hser`), as `ViewSyncMessages` does. That
`node_hash` reads back what `node_cid` writes (`hcid`), which the Rust test
`a_node_cid_reads_back_as_its_hash` checks. That a node's hash is a function of its bytes
(`hashOf`, SHA-256). That a reply of at most 1024 nodes takes at most 64 KiB past its node
bytes (`hframe`: the CIDs, the lengths and the signer's fields), which the Rust test
`every_full_page_fits_the_reply_limit` checks. That the trees a pull serves keep the item
contract (`Source.Bounded`): the view-level tree's items are at most 138 bytes, and blocks past
16 MiB are refused by `check_entry`. What it leaves out: the four-byte frame itself and
`MAX_PULL_REQUEST`, the deadlines, the walk's own checks on an accepted node (level, order, key
bounds), which `ProllyRemoteWalk.lean` proves, and `Pull::fetch_blocks`'s checks of a block page,
whose caller checks each block against its CID.

Rust this stands for:
- `crates/database/p2p/src/message/prolly.rs` `ProllyNodeRequest`, `ProllyNodeReply`: the two
  messages, their keys and the `Signature` key skipped when empty (`NodeRequest`, `NodeReply`,
  `signerEntries`);
- `crates/database/p2p/src/message/signed.rs` `encode_signed`, `decode_signed`,
  `signing_bytes`, and `crates/database/pinc/src/message_signer.rs` `MessageSigner::sign`,
  `verify_signed`: the codec, the preimage and the signer check (`preimage`, `heard`);
- `crates/database/pinc/src/prolly_pull/mod.rs` `MAX_NODES_PER_REQUEST`, `NODE_PAGE_BYTES`,
  `MAX_PULL_ITEM_BYTES`, `MAX_PULL_NODE_BYTES`, `MAX_PULL_BLOCK_BYTES`, `REPLY_ENVELOPE_BYTES`,
  `MAX_PULL_REPLY`, `MAX_PULL_BLOCK_REPLY`, `check_entry`, `node_cid`, `node_hash`,
  `NodeSource::node`, `NodeSource::block`, `NodeSource::page`: the limits, the caps' check, the
  CID of a node, and the responder's store (`maxNodes`, `nodePageBytes`, `maxItemBytes`,
  `maxNodeBytes`, `maxBlockBytes`, `envelopeBytes`, `maxPullReply`, `maxPullBlockReply`,
  `Source.Bounded`, `nodeCid`, `nodeHash`, `Source`, `Source.lookup`);
- `crates/database/pinc/src/prolly_pull/serve.rs` `page`, `PullHandler::serve`: the
  responder's page (`answer`, `serve`, `page`, `takeRun`), and its refusal of an entry past its
  cap, which keeps what it serves within the contract (`Source.Bounded`); the view pull's
  override, `crates/surfaces/p2p-adapter/src/view_pull/source.rs` `ViewPullNodes::page`, pages
  the same way and is checked by the same `page`;
- `crates/database/pinc/src/prolly_pull/pull.rs` `Pull::fetch`, `Pull::fetch_blocks`,
  `Pull::answer`, `Pull::refused_node`: the requester's loop, its reply limits and its checks of
  a reply (`receive`, `fetch`, `readable`), and the error each refusal fails the pull with
  (`Outcome.error`); `crates/database/pinc/src/error.rs` `Error::PullUnanswered`,
  `Error::PullNodeMissing` (`PullError`); and `crates/foundation/prolly/src/remote_walk.rs`
  `RemoteWalk::accept` with `crates/foundation/prolly/src/remote_walk/check.rs` `check`: the
  hash of the bytes, checked against the node asked for (`hashOf`).

Where it fits: `ViewSyncMessages.lean` models the view's own messages and the group fetch's
pages; this file models the generic prolly pull those views run their tree catch-up on.
-/
-- Everything here is under this name.
namespace ProllyPullMessages

-- The bytes, CIDs, wire values, signer and preimage of the view sync messages.
open ViewBytes ViewCid ViewSyncMessages
-- Texts and byte strings, as the CBOR codec writes them.
open ViewBlockEncoding (Text ByteStr)

/-! ## The keys and the signer's fields -/

-- "nodes": the one key of each message besides the signer's.
def kNodes : Text := ⟨[110, 111, 100, 101, 115], by decide⟩

-- The keys a message is written with when it is signed.
def signedKeys : List Text := [kNodes, kPubkey, kSender, kSignature]

-- The keys a message is written with when its signature is empty: `Signature` is skipped.
def unsignedKeys : List Text := [kNodes, kPubkey, kSender]

-- Both key lists are in DAG-CBOR's canonical order: shorter first, then bytewise.
theorem keys_canonical :
    ViewBlockEncoding.inOrder signedKeys = true ∧ ViewBlockEncoding.inOrder unsignedKeys = true := by
  -- Check each pair of neighbouring keys.
  decide

-- The empty signature: what an unsigned message carries.
def emptyBytes : ByteStr := ⟨[], rfl⟩

-- The signer's entries: the key and the sender, then the signature only when it is not empty,
-- as `skip_serializing_if = "Vec::is_empty"` writes it.
def signerEntries (s : Signer) : List (Text × Wire) :=
  -- The key, then the sender.
  [(kPubkey, .bytes s.pubkey), (kSender, .text s.sender)] ++
    -- The signature, or nothing for an empty one.
    (if s.sig.val = [] then [] else [(kSignature, .bytes s.sig)])

-- The signature a map holds: a missing key is an empty signature, as `default` reads it.
def sigOf (es : List (Text × Wire)) : Option ByteStr :=
  -- Look the key up.
  match field kSignature es with
  -- Missing: empty.
  | none => some emptyBytes
  -- Present: it must be bytes.
  | some w => asBytes w

-- Read the signer's three fields from a map's entries.
def readSigner (es : List (Text × Wire)) : Option Signer :=
  -- Sender, key and signature.
  match (field kSender es).bind asText, (field kPubkey es).bind asBytes, sigOf es with
  -- All three of the right type.
  | some s, some k, some g => some ⟨s, k, g⟩
  -- One missing or of the wrong type.
  | _, _, _ => none

/-! ## The messages -/

-- A node: its CID and its encoding's bytes.
abbrev Node := CidV1 × ByteStr

-- `ProllyNodeRequest`: the CIDs of the nodes asked for, in order, and the signer.
structure NodeRequest where
  -- The nodes asked for.
  nodes : List CidV1
  -- Who sent it.
  signer : Signer

-- `ProllyNodeReply`: a page of the nodes asked for, each its CID and bytes, and the signer.
structure NodeReply where
  -- The page.
  nodes : List Node
  -- Who sent it.
  signer : Signer

-- A request as a map: `nodes`, an array of CIDs, then the signer.
def NodeRequest.toWire (q : NodeRequest) : Wire :=
  -- The nodes first: the shortest key.
  .map ((kNodes, .array (q.nodes.map .cid)) :: signerEntries q.signer)

-- A reply as a map: `nodes`, an array of `[cid, bytes]` pairs, then the signer.
def NodeReply.toWire (r : NodeReply) : Wire :=
  -- Each pair is a two-element array, as Rust writes the tuple `(Cid, ByteBuf)`.
  .map ((kNodes, .array (r.nodes.map itemWire)) :: signerEntries r.signer)

-- Read a request.
def NodeRequest.ofWire : Wire → Option NodeRequest
  -- A map: the nodes and the signer.
  | .map es =>
    match (field kNodes es).bind (fun w => match w with | .array xs => asCids xs | _ => none),
        readSigner es with
    -- Both present and of the right type.
    | some ns, some s => some ⟨ns, s⟩
    -- One missing or of the wrong type.
    | _, _ => none
  -- Not a map.
  | _ => none

-- Read a reply.
def NodeReply.ofWire : Wire → Option NodeReply
  -- A map: the pairs and the signer.
  | .map es =>
    match (field kNodes es).bind (fun w => match w with | .array xs => asItems xs | _ => none),
        readSigner es with
    -- Both present and of the right type.
    | some ns, some s => some ⟨ns, s⟩
    -- One missing or of the wrong type.
    | _, _ => none
  -- Not a map.
  | _ => none

-- A signature with no bytes is the empty signature.
theorem eq_empty_of_val {g : ByteStr} (h : g.val = []) : g = emptyBytes :=
  -- Two byte strings with the same bytes are the same.
  Subtype.ext h

-- A request reads back, its signer's fields included, signed or not.
theorem NodeRequest.ofWire_toWire (q : NodeRequest) : NodeRequest.ofWire q.toWire = some q := by
  -- Name the fields.
  obtain ⟨ns, ⟨snd, pk, g⟩⟩ := q
  -- Is the signature empty?
  by_cases hg : g.val = []
  -- Empty: the key is skipped, and its absence reads back as the empty signature.
  · cases eq_empty_of_val hg
    -- Look each field up and read it.
    simp [NodeRequest.toWire, NodeRequest.ofWire, signerEntries, readSigner, sigOf, emptyBytes,
      field, kNodes, kPubkey, kSender, kSignature, asText, asBytes, asCids_map]
  -- Not empty: the key is written and reads back.
  · simp [NodeRequest.toWire, NodeRequest.ofWire, signerEntries, readSigner, sigOf, hg, field,
      kNodes, kPubkey, kSender, kSignature, asText, asBytes, asCids_map]

-- A reply reads back, its signer's fields included, signed or not.
theorem NodeReply.ofWire_toWire (r : NodeReply) : NodeReply.ofWire r.toWire = some r := by
  -- Name the fields.
  obtain ⟨ns, ⟨snd, pk, g⟩⟩ := r
  -- Is the signature empty?
  by_cases hg : g.val = []
  -- Empty: the key is skipped, and its absence reads back as the empty signature.
  · cases eq_empty_of_val hg
    -- Look each field up and read it.
    simp [NodeReply.toWire, NodeReply.ofWire, signerEntries, readSigner, sigOf, emptyBytes,
      field, kNodes, kPubkey, kSender, kSignature, asText, asBytes, asItems_map]
  -- Not empty: the key is written and reads back.
  · simp [NodeReply.toWire, NodeReply.ofWire, signerEntries, readSigner, sigOf, hg, field,
      kNodes, kPubkey, kSender, kSignature, asText, asBytes, asItems_map]

-- A request's map is canonical, signed or not.
theorem NodeRequest.toWire_canonical (q : NodeRequest) : Canonical q.toWire = true := by
  -- Both key lists are in order.
  have hk := keys_canonical
  -- Spell the key lists out.
  simp only [signedKeys, unsignedKeys] at hk
  -- Signed or not, the keys are one list or the other and every value is canonical.
  by_cases hg : q.signer.sig.val = [] <;>
    simp [NodeRequest.toWire, signerEntries, hg, Canonical, canonicalEntries, canonicalAll_cids, hk]

-- A reply's map is canonical, signed or not.
theorem NodeReply.toWire_canonical (r : NodeReply) : Canonical r.toWire = true := by
  -- Both key lists are in order.
  have hk := keys_canonical
  -- Spell the key lists out.
  simp only [signedKeys, unsignedKeys] at hk
  -- Signed or not, the keys are one list or the other and every value is canonical.
  by_cases hg : r.signer.sig.val = [] <;>
    simp [NodeReply.toWire, signerEntries, hg, Canonical, canonicalEntries, canonicalAll_items, hk]

/-! ## Byte forms: each message reads back, and no two share bytes -/

section Codec

-- The CBOR writer and reader, as `ViewSyncMessages` takes them.
variable (ser : Wire → Bytes) (deser : Bytes → Option Wire)

-- A request's bytes: `encode_signed`.
def encodeRequest (q : NodeRequest) : Bytes := ser q.toWire

-- Read a request's bytes: `decode_signed`.
def decodeRequest (b : Bytes) : Option NodeRequest := (deser b).bind NodeRequest.ofWire

-- A reply's bytes.
def encodeReply (r : NodeReply) : Bytes := ser r.toWire

-- Read a reply's bytes.
def decodeReply (b : Bytes) : Option NodeReply := (deser b).bind NodeReply.ofWire

-- The codec's contract: it reads back what it wrote of a canonical value.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

include hser in
-- A request's bytes read back to the request, its signer's fields included.
theorem decode_encode_request (q : NodeRequest) :
    decodeRequest deser (encodeRequest ser q) = some q := by
  -- The codec reads back the map, and the map reads back the request.
  simp [decodeRequest, encodeRequest, hser _ (NodeRequest.toWire_canonical q),
    NodeRequest.ofWire_toWire]

include hser in
-- A reply's bytes read back to the reply, its signer's fields included.
theorem decode_encode_reply (r : NodeReply) : decodeReply deser (encodeReply ser r) = some r := by
  -- The codec reads back the map, and the map reads back the reply.
  simp [decodeReply, encodeReply, hser _ (NodeReply.toWire_canonical r), NodeReply.ofWire_toWire]

include hser in
-- Two requests written as the same bytes are the same request.
theorem encode_inj_request {a b : NodeRequest} (e : encodeRequest ser a = encodeRequest ser b) :
    a = b :=
  -- The request writer has a reader.
  inj_of_reads (decode_encode_request ser deser hser) e

include hser in
-- Two replies written as the same bytes are the same reply.
theorem encode_inj_reply {a b : NodeReply} (e : encodeReply ser a = encodeReply ser b) : a = b :=
  -- The reply writer has a reader.
  inj_of_reads (decode_encode_reply ser deser hser) e

end Codec

/-! ## The signing preimage and who is heard -/

-- The same signer with an empty signature: what `signing_bytes` writes.
def unsign (s : Signer) : Signer := { s with sig := emptyBytes }

-- The bytes a request's signature covers are the request written with an empty signature, as
-- the Rust test `the_signed_bytes_are_the_message_without_its_signature_key` checks.
theorem NodeRequest.preimage_unsigned (q : NodeRequest) :
    preimage q.toWire = ({ q with signer := unsign q.signer } : NodeRequest).toWire := by
  -- Signed or not, the preimage drops the one `Signature` entry there may be.
  by_cases hg : q.signer.sig.val = [] <;>
    simp [preimage, NodeRequest.toWire, signerEntries, unsign, emptyBytes, hg,
      List.filter, kSignature, kNodes, kPubkey, kSender]

-- The bytes a reply's signature covers are the reply written with an empty signature.
theorem NodeReply.preimage_unsigned (r : NodeReply) :
    preimage r.toWire = ({ r with signer := unsign r.signer } : NodeReply).toWire := by
  -- Signed or not, the preimage drops the one `Signature` entry there may be.
  by_cases hg : r.signer.sig.val = [] <;>
    simp [preimage, NodeReply.toWire, signerEntries, unsign, emptyBytes, hg,
      List.filter, kSignature, kNodes, kPubkey, kSender]

-- A request's preimage does not depend on its signature: the signer signs fixed bytes.
theorem NodeRequest.preimage_sig (q : NodeRequest) (g : ByteStr) :
    preimage ({ q with signer := { q.signer with sig := g } } : NodeRequest).toWire =
      preimage q.toWire := by
  -- Both are the request written with an empty signature.
  rw [NodeRequest.preimage_unsigned, NodeRequest.preimage_unsigned]
  -- And the unsigned signers are the same.
  rfl

-- A reply's preimage does not depend on its signature.
theorem NodeReply.preimage_sig (r : NodeReply) (g : ByteStr) :
    preimage ({ r with signer := { r.signer with sig := g } } : NodeReply).toWire =
      preimage r.toWire := by
  -- Both are the reply written with an empty signature.
  rw [NodeReply.preimage_unsigned, NodeReply.preimage_unsigned]
  -- And the unsigned signers are the same.
  rfl

-- A request the responder hears came from the peer whose key signed it, and names that peer.
theorem request_heard_binds_sender (c : Crypto) (fromPeer : Text) (q : NodeRequest)
    (h : heard c fromPeer q.toWire q.signer = true) :
    c.peerOf q.signer.pubkey = fromPeer ∧ q.signer.sender = fromPeer :=
  -- The general law, for this message.
  heard_binds_sender c fromPeer _ _ h

-- A reply the requester hears came from the peer whose key signed it, and names that peer.
theorem reply_heard_binds_sender (c : Crypto) (fromPeer : Text) (r : NodeReply)
    (h : heard c fromPeer r.toWire r.signer = true) :
    c.peerOf r.signer.pubkey = fromPeer ∧ r.signer.sender = fromPeer :=
  -- The general law, for this message.
  heard_binds_sender c fromPeer _ _ h

/-! ## The responder's page -/

-- `MAX_NODES_PER_REQUEST`: the most nodes one request may ask for.
def maxNodes : Nat := 1024

-- `NODE_PAGE_BYTES`: the node bytes one page carries at most, unless its first node is larger
-- (which a tree within the item contract never has: `page_within_bounded`).
def nodePageBytes : Nat := 1048576

-- The node bytes of a page: what `NODE_PAGE_BYTES` counts, the CIDs left out.
def bytesOf : List Node → Nat
  -- None.
  | [] => 0
  -- The first node's bytes, then the rest.
  | n :: ns => n.2.val.length + bytesOf ns

section Pages

-- A node's hash: SHA-256's digest, abstract.
variable {H : Type}

-- What a responder holds: tree nodes by hash (`NodeSource::node`), and blocks beside the tree
-- by CID (`NodeSource::block`).
structure Source (H : Type) where
  -- The node under a hash, if the offered tree holds it.
  node : H → Option ByteStr
  -- The block a CID that names no node names, if the pull serves it.
  block : CidV1 → Option ByteStr

-- The entry a CID names, read from the source: the node under its hash when `node_hash` reads
-- it as a node CID, else the block under the CID; none when the source does not hold it.
def Source.lookup (nodeHash : CidV1 → Option H) (src : Source H) (c : CidV1) : Option ByteStr :=
  -- A node CID or not.
  match nodeHash c with
  -- A node CID: the node under its hash.
  | some h => src.node h
  -- Any other CID: the block under it.
  | none => src.block c

-- `page`'s loop: walk the CIDs asked for, stop at the first not held, and stop before a node
-- that would pass the budget, unless no node is on the page yet (`first`). `used` counts the
-- bytes on the page so far.
def takeRun (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) :
    Bool → Nat → List CidV1 → List Node
  -- Nothing left to ask for.
  | _, _, [] => []
  -- The next CID.
  | first, used, c :: cs =>
    match src.lookup nodeHash c with
    -- Not a node CID, or not held: the page stops.
    | none => []
    -- Held: take it if it is the first or it fits.
    | some b =>
      -- Not the first, and past the budget: the page stops before it.
      if first = false ∧ budget < used + b.val.length then []
      -- Otherwise it goes on the page, and the rest is no longer the first.
      else (c, b) :: takeRun nodeHash budget src false (used + b.val.length) cs

-- The page answering a request, from the front of its list.
def page (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) (q : NodeRequest) :
    List Node :=
  -- Nothing on the page yet, no bytes used.
  takeRun nodeHash budget src true 0 q.nodes

-- The responder's answer: none (the stream ends unanswered) for a request over the limit,
-- otherwise its page.
def serve (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) (q : NodeRequest) :
    Option (List Node) :=
  -- Over the limit: refused before any node is read.
  if maxNodes < q.nodes.length then none
  -- Within it: the page.
  else some (page nodeHash budget src q)

-- A request for more than `MAX_NODES_PER_REQUEST` nodes gets no page.
theorem serve_refuses_too_many (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) (h : maxNodes < q.nodes.length) : serve nodeHash budget src q = none := by
  -- The first branch.
  simp [serve, h]

-- A request within the limit gets its page.
theorem serve_answers (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) (h : q.nodes.length ≤ maxNodes) :
    serve nodeHash budget src q = some (page nodeHash budget src q) := by
  -- The second branch.
  simp [serve, Nat.not_lt.2 h]

-- `PullHandler::serve`'s answer to a node request: `serve` with `NODE_PAGE_BYTES` as the budget.
def answer (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest) : Option (List Node) :=
  -- The page budget the responder runs with.
  serve nodeHash nodePageBytes src q

-- The CIDs of what `takeRun` takes are the front of what it was given.
theorem takeRun_prefix (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) :
    ∀ (first : Bool) (used : Nat) (cs : List CidV1),
      ∃ rest, (takeRun nodeHash budget src first used cs).map Prod.fst ++ rest = cs
  -- Nothing given: nothing taken.
  | _, _, [] => ⟨[], rfl⟩
  -- A CID, then the rest.
  | first, used, c :: cs => by
    -- Look at the branch taken.
    unfold takeRun
    -- Held or not.
    split
    -- Not held: nothing taken, everything left.
    · exact ⟨c :: cs, rfl⟩
    -- Held: under the name `b`.
    · rename_i b _
      -- Past the budget, or taken.
      split
      -- Stopped: everything left.
      · exact ⟨c :: cs, rfl⟩
      -- Taken: the CID, then the front of the rest.
      · obtain ⟨t, ht⟩ := takeRun_prefix nodeHash budget src false (used + b.val.length) cs
        -- The rest of the run is the front of the rest.
        exact ⟨t, by simp [ht]⟩

-- Every node `takeRun` takes is one the source holds, under the CID it is paired with.
theorem takeRun_held (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) :
    ∀ (first : Bool) (used : Nat) (cs : List CidV1),
      ∀ n ∈ takeRun nodeHash budget src first used cs, src.lookup nodeHash n.1 = some n.2
  -- Nothing given: nothing taken.
  | _, _, [] => by simp [takeRun]
  -- A CID, then the rest.
  | first, used, c :: cs => by
    -- Look at the branch taken.
    unfold takeRun
    -- Held or not.
    split
    -- Not held: nothing taken.
    · simp
    -- Held: under the name `b`.
    · rename_i b hb
      -- Past the budget, or taken.
      split
      -- Nothing taken.
      · simp
      -- This node, held, or one of the rest's.
      · intro n hn
        -- Which one.
        rcases List.mem_cons.1 hn with rfl | hn
        -- This one: held by the lookup.
        · exact hb
        -- One of the rest: by the same claim.
        · exact takeRun_held nodeHash budget src false (used + b.val.length) cs n hn

-- After the first node, `takeRun` takes nothing, or stays within the budget, counting the
-- bytes used before it.
theorem takeRun_bound (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) :
    ∀ (used : Nat) (cs : List CidV1),
      takeRun nodeHash budget src false used cs = [] ∨
        used + bytesOf (takeRun nodeHash budget src false used cs) ≤ budget
  -- Nothing given: nothing taken.
  | _, [] => Or.inl rfl
  -- A CID, then the rest.
  | used, c :: cs => by
    -- Look at the branch taken.
    unfold takeRun
    -- Held or not.
    split
    -- Not held: nothing taken.
    · exact Or.inl rfl
    -- Held: under the name `b`.
    · rename_i b _
      -- Past the budget, or taken.
      split
      -- Nothing taken.
      · exact Or.inl rfl
      -- Taken: it fits, since it is not the first and did not pass the budget.
      · rename_i hfit
        -- It fit.
        have hle : used + b.val.length ≤ budget := by simp at hfit; omega
        -- Right side: count this node, then the rest.
        refine Or.inr ?_
        -- The rest took nothing, or stayed within the budget after this node.
        rcases takeRun_bound nodeHash budget src (used + b.val.length) cs with h | h
        -- Nothing more: this node alone.
        · simp [bytesOf, h]; omega
        -- More: within the budget.
        · simp only [bytesOf]; omega

-- A page is a run from the front of the request: its CIDs, then what it left out, are the
-- request's.
theorem page_prefix (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) : ∃ rest, (page nodeHash budget src q).map Prod.fst ++ rest = q.nodes :=
  -- `takeRun` from the start.
  takeRun_prefix nodeHash budget src true 0 q.nodes

-- Every node on a page is held by the responder under the CID it is paired with.
theorem page_held (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) : ∀ n ∈ page nodeHash budget src q, src.lookup nodeHash n.1 = some n.2 :=
  -- `takeRun` from the start.
  takeRun_held nodeHash budget src true 0 q.nodes

-- A page is within the budget, or is one node alone.
theorem page_within_or_single (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) :
    bytesOf (page nodeHash budget src q) ≤ budget ∨ (page nodeHash budget src q).length ≤ 1 := by
  -- Name the request's nodes.
  obtain ⟨cs, g⟩ := q
  -- No nodes asked for, or a first one.
  cases cs with
  -- Nothing asked: an empty page.
  | nil => simp [page, takeRun, bytesOf]
  -- A first CID, then the rest.
  | cons c cs =>
    -- Unfold the first step.
    simp only [page, takeRun]
    -- Held or not.
    split
    -- Not held: an empty page.
    · simp [bytesOf]
    -- Held: the first always goes, then the rest.
    · rename_i b _
      -- The first is never stopped by the budget.
      simp only [Bool.true_eq_false, false_and, if_false, List.length_cons, bytesOf, Nat.zero_add]
      -- The rest took nothing (one node alone) or stayed within the budget.
      rcases takeRun_bound nodeHash budget src b.val.length cs with h | h
      -- One node alone.
      · right; simp [h]
      -- Within the budget.
      · left; omega

-- A page starts with the first node asked for when the responder holds it: it is never empty
-- while the responder holds the next node.
theorem page_starts (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (c : CidV1) (cs : List CidV1) (g : Signer) (b : ByteStr) (h : src.lookup nodeHash c = some b) :
    ∃ rest, page nodeHash budget src ⟨c :: cs, g⟩ = (c, b) :: rest := by
  -- The rest of the page is what follows the first node.
  refine ⟨takeRun nodeHash budget src false (0 + b.val.length) cs, ?_⟩
  -- The first step takes it.
  simp [page, takeRun, h]

-- A page is empty exactly when nothing was asked for or the responder does not hold the first
-- node asked for, as `ProllyNodeReply`'s doc says.
theorem page_empty_iff (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) :
    page nodeHash budget src q = [] ↔
      ∀ c cs, q.nodes = c :: cs → src.lookup nodeHash c = none := by
  -- Name the request's nodes.
  obtain ⟨cs, g⟩ := q
  -- No nodes asked for, or a first one.
  cases cs with
  -- Nothing asked: empty, and nothing to hold.
  | nil => simp [page, takeRun]
  -- A first CID: held or not.
  | cons c cs =>
    -- Look the first up.
    cases hc : src.lookup nodeHash c with
    -- Not held: empty, and not held.
    | none => simp [page, takeRun, hc]
    -- Held: the page starts with it, and it is held.
    | some b => simp [page, takeRun, hc]

-- When the responder holds every node asked for and they fit the budget, the page is all of
-- them: it never stops early.
theorem takeRun_all (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H) :
    ∀ (ns : List Node) (first : Bool) (used : Nat),
      (∀ n ∈ ns, src.lookup nodeHash n.1 = some n.2) → used + bytesOf ns ≤ budget →
        takeRun nodeHash budget src first used (ns.map Prod.fst) = ns
  -- No nodes: nothing to take.
  | [], _, _, _, _ => rfl
  -- A node, then the rest.
  | n :: ns, first, used, hheld, hfit => by
    -- It is held.
    have hn := hheld n (by simp)
    -- It fits.
    have hle : ¬ budget < used + n.2.val.length := by simp only [bytesOf] at hfit; omega
    -- Take it, then the rest by the same claim.
    simp only [List.map_cons, takeRun, hn, hle, and_false, if_false]
    -- The rest is held and fits after it.
    rw [takeRun_all nodeHash budget src ns false _ (fun m hm => hheld m (by simp [hm]))
      (by simp only [bytesOf] at hfit; omega)]

-- A request whose nodes the responder all holds, and whose bytes fit the budget, is answered
-- with all of them.
theorem page_takes_all (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (ns : List Node) (g : Signer) (hheld : ∀ n ∈ ns, src.lookup nodeHash n.1 = some n.2)
    (hfit : bytesOf ns ≤ budget) : page nodeHash budget src ⟨ns.map Prod.fst, g⟩ = ns :=
  -- `takeRun` from the start, nothing used.
  takeRun_all nodeHash budget src ns true 0 hheld (by omega)

-- Every page the responder sends holds at most 1 MiB of node bytes, or is one node alone.
theorem answer_within_or_single (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest)
    (p : List Node) (h : answer nodeHash src q = some p) : bytesOf p ≤ nodePageBytes ∨ p.length ≤ 1 := by
  -- A request over the limit gets no page, so this one was within it.
  have hq : q.nodes.length ≤ maxNodes := by
    -- Within the limit, or over it.
    rcases Nat.lt_or_ge maxNodes q.nodes.length with hc | hc
    -- Over it: the answer is none, which is not a page.
    · simp [answer, serve_refuses_too_many nodeHash _ src q hc] at h
    -- Within it.
    · exact hc
  -- So the page is the request's page.
  rw [answer, serve_answers nodeHash _ src q hq, Option.some.injEq] at h
  -- Which is within the budget or alone.
  rw [← h]; exact page_within_or_single nodeHash nodePageBytes src q

/-! ## The caps: tree nodes fit a page, a lone block fits the message limit -/

-- `MAX_PULL_ITEM_BYTES`: the most encoded bytes one item of a pulled tree takes.
def maxItemBytes : Nat := 4096

-- `prolly::MAX_CHUNK_BYTES`: the item bytes at which an open chunk closes.
def maxChunkBytes : Nat := 65536

-- `MAX_PULL_NODE_BYTES`: a node's level byte and item count (9 bytes), the items before its last,
-- under a chunk's cap, and one last item.
def maxNodeBytes : Nat := 9 + maxChunkBytes + maxItemBytes

-- `MAX_PULL_BLOCK_BYTES`: the largest block beside the tree, `MAX_MESSAGE_SIZE` (16 MiB).
def maxBlockBytes : Nat := 16777216

-- `REPLY_ENVELOPE_BYTES`: what a reply carries besides its entries' bytes, at most.
def envelopeBytes : Nat := 65536

-- `MAX_PULL_REPLY`: the largest reply to a request for tree nodes, a full page and its envelope.
def maxPullReply : Nat := nodePageBytes + envelopeBytes

-- `MAX_PULL_BLOCK_REPLY`: the largest reply to a request for blocks, a lone block at the message
-- limit and its envelope.
def maxPullBlockReply : Nat := maxBlockBytes + envelopeBytes

-- The largest node the contract allows fits a page alone, as the Rust `const` assert says.
theorem maxNode_within_page : maxNodeBytes ≤ nodePageBytes := by
  -- Both are numbers: 69641 ≤ 1048576.
  decide

-- A page's budget is within the block cap, as the Rust `const` assert says.
theorem page_within_block : nodePageBytes ≤ maxBlockBytes := by
  -- Both are numbers: 1048576 ≤ 16777216.
  decide

-- A source within the caps: every node it holds is at most `maxNodeBytes` long, and every block
-- at most `maxBlockBytes`. The responder's `page` checks each entry (`check_entry`) and fails the
-- page on one past its cap, so a source that breaks them gets no page at all.
def Source.Bounded (src : Source H) : Prop :=
  -- Every node held is within the node cap...
  (∀ h b, src.node h = some b → b.val.length ≤ maxNodeBytes) ∧
  -- ...and every block held within the block cap.
  (∀ c b, src.block c = some b → b.val.length ≤ maxBlockBytes)

-- What a bounded source holds under a node CID is within the node cap.
theorem Source.lookup_node_bounded {nodeHash : CidV1 → Option H} {src : Source H}
    (hb : src.Bounded) {c : CidV1} {h : H} {b : ByteStr} (hc : nodeHash c = some h)
    (hl : src.lookup nodeHash c = some b) : b.val.length ≤ maxNodeBytes := by
  -- The lookup reads the node under the CID's hash.
  simp only [Source.lookup, hc] at hl
  -- Which the source keeps within the node cap.
  exact hb.1 h b hl

-- What a bounded source holds under any CID is within the block cap, which holds the node cap.
theorem Source.lookup_bounded {nodeHash : CidV1 → Option H} {src : Source H} (hb : src.Bounded)
    {c : CidV1} {b : ByteStr} (hl : src.lookup nodeHash c = some b) :
    b.val.length ≤ maxBlockBytes := by
  -- A node CID or not.
  cases hc : nodeHash c with
  -- A block: the source keeps it within the block cap.
  | none => simp only [Source.lookup, hc] at hl; exact hb.2 c b hl
  -- A node: within the node cap, which is within a page, which is within the block cap.
  | some h =>
    -- The node cap.
    have := Source.lookup_node_bounded hb hc hl
    -- The two constants.
    have h1 := maxNode_within_page
    -- And the second.
    have h2 := page_within_block
    -- Chain them.
    omega

-- A page is within its budget, or is one entry alone; from a bounded source that lone entry is
-- within the block cap.
theorem page_within_or_lone (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) (hb : src.Bounded) :
    bytesOf (page nodeHash budget src q) ≤ budget ∨
      bytesOf (page nodeHash budget src q) ≤ maxBlockBytes := by
  -- Every entry on the page is held under its CID.
  have held := page_held nodeHash budget src q
  -- The page is within the budget, or one entry at most.
  rcases page_within_or_single nodeHash budget src q with h | h
  -- Within: done.
  · exact Or.inl h
  -- One entry at most: look at the page itself.
  · right
    -- Name the page.
    generalize page nodeHash budget src q = p at h held ⊢
    -- No entry, one entry, or more.
    rcases p with _ | ⟨n, _ | ⟨m, rest⟩⟩
    -- No entry: no bytes.
    · simp [bytesOf]
    -- One entry: held, so within the block cap.
    · have hn := Source.lookup_bounded hb (held n (by simp))
      -- Its bytes are the page's.
      simp only [bytesOf]; omega
    -- Two or more: not one entry at most.
    · simp at h

-- From a bounded source, a page of tree nodes whose budget the node cap fits is within its
-- budget: the one case that could pass it, a lone first node, is itself within the cap.
theorem page_within_bounded (nodeHash : CidV1 → Option H) (budget : Nat) (src : Source H)
    (q : NodeRequest) (hb : src.Bounded) (hnodes : ∀ c ∈ q.nodes, (nodeHash c).isSome)
    (hcap : maxNodeBytes ≤ budget) : bytesOf (page nodeHash budget src q) ≤ budget := by
  -- Every entry on the page is held under its CID.
  have held := page_held nodeHash budget src q
  -- The page's CIDs are the front of the request's.
  obtain ⟨rest, hr⟩ := page_prefix nodeHash budget src q
  -- So every CID on the page names a node.
  have hpn : ∀ n ∈ page nodeHash budget src q, (nodeHash n.1).isSome := by
    -- Take an entry on the page.
    intro n hn
    -- Its CID is among the request's.
    apply hnodes
    -- Through the prefix.
    rw [← hr]; exact List.mem_append_left _ (List.mem_map_of_mem _ hn)
  -- The page is within the budget, or one entry at most.
  rcases page_within_or_single nodeHash budget src q with h | h
  -- Within: done.
  · exact h
  -- One entry at most: look at the page itself.
  · generalize page nodeHash budget src q = p at h held hpn ⊢
    -- No entry, one entry, or more.
    rcases p with _ | ⟨n, _ | ⟨m, rest⟩⟩
    -- No entry: no bytes.
    · simp [bytesOf]
    -- One entry: a node, held, so within the node cap, so within the budget.
    · obtain ⟨x, hx⟩ := Option.isSome_iff_exists.1 (hpn n (by simp))
      -- The node cap.
      have hn := Source.lookup_node_bounded hb hx (held n (by simp))
      -- Its bytes are the page's.
      simp only [bytesOf]; omega
    -- Two or more: not one entry at most.
    · simp at h

-- An answer is the request's page, and the request was within the entry limit.
theorem answer_page (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest)
    (p : List Node) (h : answer nodeHash src q = some p) :
    q.nodes.length ≤ maxNodes ∧ p = page nodeHash nodePageBytes src q := by
  -- A request over the limit gets no page, so this one was within it.
  have hq : q.nodes.length ≤ maxNodes := by
    -- Within the limit, or over it.
    rcases Nat.lt_or_ge maxNodes q.nodes.length with hc | hc
    -- Over it: the answer is none, which is not a page.
    · simp [answer, serve_refuses_too_many nodeHash _ src q hc] at h
    -- Within it.
    · exact hc
  -- So the answer is the page.
  rw [answer, serve_answers nodeHash _ src q hq, Option.some.injEq] at h
  -- Both halves.
  exact ⟨hq, h.symm⟩

-- An answer has no more entries than the request, so at most `maxNodes`.
theorem answer_length (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest)
    (p : List Node) (h : answer nodeHash src q = some p) : p.length ≤ maxNodes := by
  -- The request was within the limit, and the answer is its page.
  obtain ⟨hq, hp⟩ := answer_page nodeHash src q p h
  -- The page's CIDs, then what it left out, are the request's.
  obtain ⟨rest, hr⟩ := page_prefix nodeHash nodePageBytes src q
  -- Compare the lengths.
  have := congrArg List.length hr
  -- The page is the answer.
  rw [← hp, List.length_append, List.length_map] at this
  -- No longer than the request, which is within the limit.
  omega

-- Every page of tree nodes a bounded source's responder sends is within 1 MiB of node bytes:
-- never a lone node past it.
theorem answer_within (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest)
    (p : List Node) (hb : src.Bounded) (hnodes : ∀ c ∈ q.nodes, (nodeHash c).isSome)
    (h : answer nodeHash src q = some p) : bytesOf p ≤ nodePageBytes := by
  -- The answer is the request's page.
  rw [(answer_page nodeHash src q p h).2]
  -- Which the node cap keeps within the page budget.
  exact page_within_bounded nodeHash nodePageBytes src q hb hnodes maxNode_within_page

-- Every page a bounded source's responder sends, blocks included, is within the block cap: a
-- page within 1 MiB, or one lone block of at most 16 MiB.
theorem answer_within_block (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest)
    (p : List Node) (hb : src.Bounded) (h : answer nodeHash src q = some p) :
    bytesOf p ≤ maxBlockBytes := by
  -- The answer is the request's page.
  rw [(answer_page nodeHash src q p h).2]
  -- Within the page budget or the block cap.
  rcases page_within_or_lone nodeHash nodePageBytes src q hb with h1 | h1
  -- Within the page budget, which is within the block cap.
  · have := page_within_block; omega
  -- Within the block cap.
  · exact h1

-- The opener reads a reply only when its bytes are within the limit for what it asked
-- (`Pull::answer`'s `read_frame`); `frameLen` is the codec's length of the reply carrying a page.
def readable (frameLen : List Node → Nat) (limit : Nat) (p : List Node) : Prop :=
  -- Within the reply limit.
  frameLen p ≤ limit

-- Every reply to a request for tree nodes a bounded source's responder sends is one the opener
-- reads under `MAX_PULL_REPLY`, given that the codec writes a reply of at most 1024 entries in
-- at most 64 KiB past their bytes (`hframe`).
theorem answer_fits_reply (frameLen : List Node → Nat)
    (hframe : ∀ p : List Node, p.length ≤ maxNodes → frameLen p ≤ bytesOf p + envelopeBytes)
    (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest) (p : List Node)
    (hb : src.Bounded) (hnodes : ∀ c ∈ q.nodes, (nodeHash c).isSome)
    (h : answer nodeHash src q = some p) : readable frameLen maxPullReply p := by
  -- The node bytes are within the page budget.
  have hw := answer_within nodeHash src q p hb hnodes h
  -- The reply is within its entries' bytes and the envelope.
  have hf := hframe p (answer_length nodeHash src q p h)
  -- Which is the reply limit.
  unfold readable maxPullReply; omega

-- Every reply to a request for blocks a bounded source's responder sends is one the opener reads
-- under `MAX_PULL_BLOCK_REPLY`: a lone block of up to 16 MiB included.
theorem answer_fits_block_reply (frameLen : List Node → Nat)
    (hframe : ∀ p : List Node, p.length ≤ maxNodes → frameLen p ≤ bytesOf p + envelopeBytes)
    (nodeHash : CidV1 → Option H) (src : Source H) (q : NodeRequest) (p : List Node)
    (hb : src.Bounded) (h : answer nodeHash src q = some p) :
    readable frameLen maxPullBlockReply p := by
  -- The entries' bytes are within the block cap.
  have hw := answer_within_block nodeHash src q p hb h
  -- The reply is within its entries' bytes and the envelope.
  have hf := hframe p (answer_length nodeHash src q p h)
  -- Which is the block reply limit.
  unfold readable maxPullBlockReply; omega

/-! ## The requester's check of a reply -/

-- Equality on hashes is decidable: the requester compares them.
variable [DecidableEq H]

-- What the requester makes of a reply.
inductive Outcome (H : Type) where
  -- An empty page: the peer lacks the next node (`PullNodeMissing`).
  | missing
  -- A reply that breaks the rules: the pull fails (`PullUnanswered`, bad bytes included).
  | refused
  -- The nodes taken, as hash and bytes, and the queue left.
  | taken (acc : List (H × ByteStr)) (rest : List H)

-- Match a page against the front of the queue: each pair must name the next wanted node and
-- its bytes must hash to it. `none` when one does not, or the queue runs out first.
def matchPage (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) :
    List H → List Node → Option (List (H × ByteStr) × List H)
  -- The page is used up: the queue left.
  | ws, [] => some ([], ws)
  -- A node past the end of the queue.
  | [], _ :: _ => none
  -- The next wanted node, and the next pair.
  | w :: ws, (c, b) :: rs =>
    -- `node_hash(&cid) == wanted.front()` in `Pull::fetch`, then `check`'s `Hash::of(bytes)`.
    if nodeHash c = some w ∧ hashOf b = w then
      -- Taken: this node, then the rest matched against the rest of the queue.
      (matchPage hashOf nodeHash ws rs).map (fun p => ((w, b) :: p.1, p.2))
    -- Out of order, unasked, or bytes that do not hash to the node.
    else none

-- `Pull::fetch`'s handling of one reply: an empty page is missing, more nodes than asked is
-- refused, and the rest must match the front of the queue.
def receive (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) (wanted : List H)
    (count : Nat) (reply : List Node) : Outcome H :=
  -- Empty or not.
  match reply with
  -- Empty: the peer lacks the next node.
  | [] => .missing
  -- Not empty: check the count, then match it.
  | _ :: _ =>
    -- More than were asked for.
    if count < reply.length then .refused
    -- Match against the queue.
    else match matchPage hashOf nodeHash wanted reply with
      -- A node out of place.
      | none => .refused
      -- Every node in place.
      | some p => .taken p.1 p.2

-- What a matched page gives: the nodes taken and the queue left make up the queue; each pair's
-- CID names the node taken for it; each taken node's bytes hash to it.
theorem matchPage_spec (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) :
    ∀ (ws : List H) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H),
      matchPage hashOf nodeHash ws reply = some (acc, rest) →
        acc.map Prod.fst ++ rest = ws ∧
        reply.map (fun n => nodeHash n.1) = acc.map (fun a => some a.1) ∧
        (∀ a ∈ acc, hashOf a.2 = a.1) ∧
        acc.length = reply.length ∧
        (∀ n ∈ reply, nodeHash n.1 = some (hashOf n.2))
  -- An empty page: nothing taken, the whole queue left.
  | ws, [], acc, rest, h => by
    -- The result is `([], ws)`.
    simp only [matchPage, Option.some.injEq, Prod.mk.injEq] at h
    -- So nothing was taken.
    obtain ⟨rfl, rfl⟩ := h
    -- Each claim about nothing.
    simp
  -- A node past the end of the queue: no match.
  | [], _ :: _, _, _, h => by simp [matchPage] at h
  -- The next wanted node and the next pair.
  | w :: ws, (c, b) :: rs, acc, rest, h => by
    -- Unfold one step.
    simp only [matchPage] at h
    -- The pair is in place, or there is no match.
    split at h
    -- In place: the CID names `w` and the bytes hash to it.
    · rename_i hok
      -- The rest matched.
      cases hm : matchPage hashOf nodeHash ws rs with
      -- No: then neither did this.
      | none => simp [hm] at h
      -- Yes, as `p`.
      | some p =>
        -- This step put `(w, b)` in front of `p`'s nodes.
        simp only [hm, Option.map_some', Option.some.injEq] at h
        -- Name what the rest matched.
        obtain ⟨acc', rest'⟩ := p
        -- So `acc` is `(w, b)` and then the rest's, and the queue left is the rest's.
        simp only [Prod.mk.injEq] at h
        -- Put them in.
        obtain ⟨rfl, rfl⟩ := h
        -- The same claim for the rest.
        obtain ⟨h1, h2, h3, h4, h5⟩ := matchPage_spec hashOf nodeHash ws rs acc' rest' hm
        -- Each claim, this node first.
        refine ⟨by simp [h1], by simp [h2, hok.1], ?_, by simp [h4], ?_⟩
        -- This node's bytes hash to it, and so do the rest's.
        · intro a ha
          -- This one or a later one.
          rcases List.mem_cons.1 ha with rfl | ha
          -- This one.
          · exact hok.2
          -- A later one.
          · exact h3 a ha
        -- This pair's CID names its bytes' hash, and so do the rest's.
        · intro m hm'
          -- This one or a later one.
          rcases List.mem_cons.1 hm' with rfl | hm'
          -- This one: it names `w`, which its bytes hash to.
          · rw [hok.1, hok.2]
          -- A later one.
          · exact h5 m hm'
    -- Out of place: no match.
    · simp at h

-- A taken reply was a page that matched: not empty, within the count, and matched.
theorem receive_taken (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) (wanted : List H)
    (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    reply ≠ [] ∧ reply.length ≤ count ∧ matchPage hashOf nodeHash wanted reply = some (acc, rest) := by
  -- Empty, or a first pair.
  cases reply with
  -- Empty: missing, not taken.
  | nil => simp [receive] at h
  -- Not empty.
  | cons n ns =>
    -- Unfold the check.
    simp only [receive] at h
    -- Over the count, or not.
    split at h
    -- Over: refused, not taken.
    · simp at h
    -- Within: look at the match.
    · rename_i hc
      -- Matched or not.
      split at h
      -- Not matched: refused, not taken.
      · simp at h
      -- Matched as `p`.
      · rename_i p hp
        -- The taken nodes and the queue left are `p`'s.
        simp only [Outcome.taken.injEq] at h
        -- Put them in.
        obtain ⟨rfl, rfl⟩ := h
        -- Each part.
        exact ⟨by simp, by omega, hp⟩

-- A taken page is a run of whole nodes from the front of the queue: what it took, then what is
-- left, is the queue, in order.
theorem receive_taken_prefix (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    acc.map Prod.fst ++ rest = wanted :=
  -- From the match.
  (matchPage_spec hashOf nodeHash _ _ _ _ (receive_taken hashOf nodeHash _ _ _ _ _ h).2.2).1

-- Every node taken hashes to the node it is taken as: CID and bytes agree.
theorem receive_taken_hashes (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    ∀ a ∈ acc, hashOf a.2 = a.1 :=
  -- From the match.
  (matchPage_spec hashOf nodeHash _ _ _ _ (receive_taken hashOf nodeHash _ _ _ _ _ h).2.2).2.2.1

-- Each pair of a taken page names, by its CID, the node taken for it, in order.
theorem receive_taken_names (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    reply.map (fun n => nodeHash n.1) = acc.map (fun a => some a.1) :=
  -- From the match.
  (matchPage_spec hashOf nodeHash _ _ _ _ (receive_taken hashOf nodeHash _ _ _ _ _ h).2.2).2.1

-- A taken page holds no more nodes than were asked for.
theorem receive_taken_count (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) : acc.length ≤ count := by
  -- The page was within the count.
  have hr := receive_taken hashOf nodeHash _ _ _ _ _ h
  -- And took one node per pair.
  have hl := (matchPage_spec hashOf nodeHash _ _ _ _ hr.2.2).2.2.2.1
  -- Arithmetic.
  omega

-- A taken page makes progress: the queue left is shorter than the queue.
theorem receive_taken_progress (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    rest.length < wanted.length := by
  -- The page was not empty and matched.
  have hr := receive_taken hashOf nodeHash _ _ _ _ _ h
  -- What the match gives.
  have hs := matchPage_spec hashOf nodeHash _ _ _ _ hr.2.2
  -- The page has a pair.
  have hne : 0 < reply.length := List.length_pos_iff.2 hr.1
  -- Count the queue as what was taken and what is left.
  have hl := congrArg List.length hs.1
  -- The lengths.
  simp only [List.length_append, List.length_map] at hl
  -- One node per pair, at least one pair.
  omega

-- A taken page never holds the same CID twice, when the queue holds no node twice.
theorem receive_taken_nodup (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (acc : List (H × ByteStr)) (rest : List H)
    (hw : wanted.Nodup) (h : receive hashOf nodeHash wanted count reply = .taken acc rest) :
    (reply.map Prod.fst).Nodup := by
  -- The taken nodes, then what is left, are the queue.
  have hp := receive_taken_prefix hashOf nodeHash _ _ _ _ _ h
  -- So the taken nodes hold none twice.
  have hacc : (acc.map Prod.fst).Nodup := by
    -- The front of a list with none twice.
    rw [← hp] at hw
    -- Holds none twice.
    exact (List.pairwise_append.1 hw).1
  -- Wrapped in `some`, still none twice.
  have hsome : (acc.map (fun a => some a.1)).Nodup := by
    -- `some` keeps two hashes apart.
    have e : acc.map (fun a => some a.1) = (acc.map Prod.fst).map some := by simp
    -- Distinct hashes stay distinct.
    rw [e]; exact List.Pairwise.map some (fun _ _ hab he => hab (Option.some.inj he)) hacc
  -- The pairs' CIDs name those hashes, in order.
  rw [← receive_taken_names hashOf nodeHash _ _ _ _ _ h] at hsome
  -- Two equal CIDs would name the same hash.
  have e2 : reply.map (fun n => nodeHash n.1) = (reply.map Prod.fst).map nodeHash := by simp
  -- So the CIDs hold none twice.
  rw [e2] at hsome
  -- A map that keeps them apart had them apart.
  exact List.Pairwise.of_map nodeHash (fun _ _ hab he => hab (congrArg nodeHash he)) hsome

-- A pair whose bytes do not hash to the node its CID names makes the page refused, never
-- taken.
theorem receive_refuses_bad_bytes (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (n : Node) (hn : n ∈ reply)
    (hbad : nodeHash n.1 ≠ some (hashOf n.2)) :
    ∀ acc rest, receive hashOf nodeHash wanted count reply ≠ .taken acc rest := by
  -- Suppose it were taken.
  intro acc rest h
  -- Then every pair's CID names the hash of its bytes, this one's too.
  exact hbad ((matchPage_spec hashOf nodeHash _ _ _ _
    (receive_taken hashOf nodeHash _ _ _ _ _ h).2.2).2.2.2.2 n hn)

-- A pair whose CID names no node of the queue makes the page refused, never taken: the
-- requester never takes a node it did not ask for.
theorem receive_refuses_unasked (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (n : Node) (hn : n ∈ reply)
    (hun : ∀ w ∈ wanted, nodeHash n.1 ≠ some w) :
    ∀ acc rest, receive hashOf nodeHash wanted count reply ≠ .taken acc rest := by
  -- Suppose it were taken.
  intro acc rest h
  -- The pair's CID is among the page's names.
  have hmem : nodeHash n.1 ∈ reply.map (fun n => nodeHash n.1) := List.mem_map_of_mem _ hn
  -- Which name the taken nodes.
  rw [receive_taken_names hashOf nodeHash _ _ _ _ _ h] at hmem
  -- So it names one taken node `a`.
  obtain ⟨a, ha, he⟩ := List.mem_map.1 hmem
  -- That node is in the queue, at its front.
  have hw : a.1 ∈ wanted := by
    -- The taken nodes are the queue's front.
    rw [← receive_taken_prefix hashOf nodeHash _ _ _ _ _ h]
    -- And `a` is one of them.
    exact List.mem_append_left _ (List.mem_map_of_mem _ ha)
  -- But the pair names no node of the queue.
  exact hun a.1 hw he.symm

/-! ## One error for every bad reply -/

-- The two errors a reply the requester does not take fails the pull with.
inductive PullError where
  -- `PullNodeMissing`: the page was empty, the peer lacks the next node.
  | nodeMissing
  -- `PullUnanswered`: any other bad reply, bad bytes included; the caller asks the next peer.
  | unanswered
  deriving DecidableEq

-- The error an outcome fails the pull with: none when its page is taken. Bad bytes, which
-- `RemoteWalk::accept` reports as `BadRemoteNode`, are mapped by `Pull::refused_node` to
-- `PullUnanswered` like every other refusal, keeping the check as its cause.
def Outcome.error : Outcome H → Option PullError
  -- An empty page.
  | .missing => some .nodeMissing
  -- Any refused page, whatever broke it.
  | .refused => some .unanswered
  -- A page taken: no error.
  | .taken _ _ => none

-- A refused reply fails the pull as unanswered, whatever broke it.
-- It needs no equality on hashes.
omit [DecidableEq H] in
theorem refused_unanswered : (Outcome.refused : Outcome H).error = some .unanswered :=
  -- By the definition.
  rfl

-- A page with a node on it is never read as missing: only an empty one is.
theorem receive_ne_missing (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (n : Node) (hn : n ∈ reply) :
    receive hashOf nodeHash wanted count reply ≠ .missing := by
  -- The reply is empty or not.
  cases reply with
  -- Empty: but `n` is on it.
  | nil => simp at hn
  -- Not empty: refused for its count, refused for a node out of place, or taken.
  | cons r rs =>
    -- Unfold the requester's handling.
    simp only [receive]
    -- More than asked, or not.
    split
    -- Refused, which is not missing.
    · simp
    -- Matched or not: refused or taken, neither missing.
    · split <;> simp

-- A reply neither taken nor missing fails the pull as unanswered.
-- It needs no equality on hashes.
omit [DecidableEq H] in
theorem error_of_not_taken (o : Outcome H) (hm : o ≠ .missing)
    (ht : ∀ acc rest, o ≠ .taken acc rest) : o.error = some .unanswered := by
  -- Look at the outcome.
  cases o with
  -- Missing: ruled out.
  | missing => exact absurd rfl hm
  -- Refused: unanswered.
  | refused => rfl
  -- Taken: ruled out.
  | taken acc rest => exact absurd rfl (ht acc rest)

-- A reply with a pair whose bytes do not hash to the node its CID names fails the pull as
-- unanswered, like any other bad reply, so the caller asks the next peer.
theorem receive_bad_bytes_unanswered (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (n : Node) (hn : n ∈ reply)
    (hbad : nodeHash n.1 ≠ some (hashOf n.2)) :
    (receive hashOf nodeHash wanted count reply).error = some .unanswered :=
  -- Not missing, since `n` is on it, and never taken, since its bytes are bad.
  error_of_not_taken _ (receive_ne_missing hashOf nodeHash wanted count reply n hn)
    (receive_refuses_bad_bytes hashOf nodeHash wanted count reply n hn hbad)

-- A reply with a pair naming no node of the queue fails the pull as unanswered too.
theorem receive_unasked_unanswered (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (wanted : List H) (count : Nat) (reply : List Node) (n : Node) (hn : n ∈ reply)
    (hun : ∀ w ∈ wanted, nodeHash n.1 ≠ some w) :
    (receive hashOf nodeHash wanted count reply).error = some .unanswered :=
  -- Not missing, since `n` is on it, and never taken, since it was not asked for.
  error_of_not_taken _ (receive_ne_missing hashOf nodeHash wanted count reply n hn)
    (receive_refuses_unasked hashOf nodeHash wanted count reply n hn hun)

/-! ## An honest responder, and the fetch to the end -/

-- A page whose CIDs are the front of some queue's CIDs, and whose pairs each name the hash of
-- their bytes, matches the queue.
theorem matchPage_ok (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) (nodeCid : H → CidV1)
    (hcid : ∀ h, nodeHash (nodeCid h) = some h) :
    ∀ (reply : List Node) (ws ws' : List H),
      (∃ t, reply.map Prod.fst ++ t = ws'.map nodeCid) → (∃ u, ws' ++ u = ws) →
        (∀ n ∈ reply, nodeHash n.1 = some (hashOf n.2)) →
          ∃ acc rest, matchPage hashOf nodeHash ws reply = some (acc, rest)
  -- An empty page always matches.
  | [], ws, _, _, _, _ => ⟨[], ws, by cases ws <;> rfl⟩
  -- A pair, then the rest.
  | (c, b) :: rs, ws, ws', ⟨t, ht⟩, ⟨u, hu⟩, hagree => by
    -- The queue front is empty, or a first node `w`.
    cases ws' with
    -- Empty: no CIDs to be the front of, but the page has one.
    | nil => simp at ht
    -- A first node.
    | cons w ws'' =>
      -- The pair's CID is `w`'s, and the rest of the page is the front of the rest.
      simp only [List.map_cons, List.cons_append, List.cons.injEq] at ht
      -- The queue starts with `w`.
      subst hu
      -- The pair's CID names `w`.
      have hname : nodeHash c = some w := by rw [ht.1]; exact hcid w
      -- And its bytes hash to `w`.
      have hbytes : hashOf b = w := by
        -- Its CID names its bytes' hash.
        have := hagree (c, b) (by simp)
        -- Both are `w`.
        rw [hname] at this; exact (Option.some.inj this).symm
      -- The rest matches the rest of the queue.
      obtain ⟨acc, rest, hm⟩ := matchPage_ok hashOf nodeHash nodeCid hcid rs (ws'' ++ u) ws''
        ⟨t, ht.2⟩ ⟨u, rfl⟩ (fun n hn => hagree n (by simp [hn]))
      -- So this one does too.
      exact ⟨(w, b) :: acc, rest, by simp [matchPage, hname, hbytes, hm]⟩

-- The request the requester sends for queue `ws`: the CIDs of its first `MAX_NODES_PER_REQUEST`.
def requestFor (nodeCid : H → CidV1) (ws : List H) (g : Signer) : NodeRequest :=
  -- The front of the queue, as CIDs.
  ⟨(ws.take maxNodes).map nodeCid, g⟩

-- An honest responder (each node it holds hashes to its hash) that holds the first wanted node
-- answers with a page the requester takes.
theorem honest_page_taken (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H)
    (nodeCid : H → CidV1) (hcid : ∀ h, nodeHash (nodeCid h) = some h) (budget : Nat)
    (src : Source H) (hsrc : ∀ h b, src.node h = some b → hashOf b = h) (g : Signer)
    (w : H) (ws : List H) (hheld : ∃ b, src.node w = some b) :
    ∃ acc rest, receive hashOf nodeHash (w :: ws) ((w :: ws).take maxNodes).length
      (page nodeHash budget src (requestFor nodeCid (w :: ws) g)) = .taken acc rest := by
  -- The first node, held.
  obtain ⟨b, hb⟩ := hheld
  -- Its CID reads the node back.
  have hlook : src.lookup nodeHash (nodeCid w) = some b := by simp [Source.lookup, hcid, hb]
  -- The request starts with the first node's CID.
  have hreq : (requestFor nodeCid (w :: ws) g).nodes = nodeCid w :: (ws.take 1023).map nodeCid := by
    -- 1024 is 1023 and one.
    simp [requestFor, maxNodes]
  -- So the page starts with it.
  obtain ⟨more, hp⟩ := page_starts nodeHash budget src (nodeCid w) ((ws.take 1023).map nodeCid) g
    b hlook
  -- The page of the request the requester sends, then, starts with it.
  have hp' : page nodeHash budget src (requestFor nodeCid (w :: ws) g) = (nodeCid w, b) :: more := by
    -- The request is that one.
    have e : requestFor nodeCid (w :: ws) g = ⟨nodeCid w :: (ws.take 1023).map nodeCid, g⟩ := by
      -- Its nodes are those CIDs.
      simp [requestFor, maxNodes]
    -- So its page is that page.
    rw [e]; exact hp
  -- The page is the front of the request.
  obtain ⟨t, ht⟩ := page_prefix nodeHash budget src (requestFor nodeCid (w :: ws) g)
  -- Every node on it is held under its CID.
  have hheld' := page_held nodeHash budget src (requestFor nodeCid (w :: ws) g)
  -- Name the page by its first pair.
  rw [hp'] at ht hheld'
  -- The request's CIDs are those of the queue's front.
  simp only [requestFor] at ht
  -- Every pair on it names the hash of its bytes, since the responder is honest.
  have hagree : ∀ n ∈ (nodeCid w, b) :: more, nodeHash n.1 = some (hashOf n.2) := by
    -- Each pair.
    intro n hn
    -- Its CID is one the request named.
    have hmem : n.1 ∈ List.map nodeCid (List.take maxNodes (w :: ws)) := by
      -- The page's CIDs are the front of the request's.
      rw [← ht]; exact List.mem_append_left _ (List.mem_map_of_mem _ hn)
    -- So it is the CID of some wanted hash `x`.
    obtain ⟨x, _, hx⟩ := List.mem_map.1 hmem
    -- Which `node_hash` reads back: a node CID.
    have hh : nodeHash n.1 = some x := by rw [← hx]; exact hcid x
    -- So the node is held under `x`.
    have hnode := hheld' n hn
    -- The lookup of a node CID reads the node.
    simp only [Source.lookup, hh] at hnode
    -- Which its bytes hash to.
    rw [hh, hsrc x n.2 hnode]
  -- It matches the queue.
  obtain ⟨acc, rest, hm⟩ := matchPage_ok hashOf nodeHash nodeCid hcid _ (w :: ws)
    ((w :: ws).take maxNodes) ⟨t, ht⟩ ⟨(w :: ws).drop maxNodes, List.take_append_drop _ _⟩ hagree
  -- It is no longer than the request.
  have hlen : ((nodeCid w, b) :: more).length ≤ ((w :: ws).take maxNodes).length := by
    -- Count the request as the page and the rest.
    have := congrArg List.length ht
    -- Lengths.
    simp only [List.length_append, List.length_map] at this
    -- Arithmetic.
    omega
  -- Not empty, within the count, matched: taken.
  refine ⟨acc, rest, ?_⟩
  -- The page is that one.
  rw [hp']
  -- Unfold the check: not empty.
  simp only [receive]
  -- Within the count.
  rw [if_neg (Nat.not_lt.2 hlen)]
  -- Matched.
  simp [hm]

-- The requester's loop, `Pull::fetch`: ask for the front of the queue, take the page, ask
-- again for the rest, until the queue is empty; `fuel` bounds the round trips. `none` when a
-- reply is not taken.
def fetch (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) (nodeCid : H → CidV1)
    (budget : Nat) (src : Source H) (g : Signer) : Nat → List H → Option (List (H × ByteStr))
  -- Nothing wanted: done.
  | _, [] => some []
  -- Out of round trips with nodes still wanted.
  | 0, _ :: _ => none
  -- One round trip, then the rest.
  | fuel + 1, w :: ws =>
    match receive hashOf nodeHash (w :: ws) ((w :: ws).take maxNodes).length
        (page nodeHash budget src (requestFor nodeCid (w :: ws) g)) with
    -- Taken: these nodes, then what the rest of the loop takes.
    | .taken acc rest => (fetch hashOf nodeHash nodeCid budget src g fuel rest).map (acc ++ ·)
    -- Missing or refused: the pull fails.
    | _ => none

-- From an honest responder that holds every wanted node, the loop ends within one round trip
-- per node with every wanted node, once each, in order, each node's bytes hashing to it.
theorem fetch_all (hashOf : ByteStr → H) (nodeHash : CidV1 → Option H) (nodeCid : H → CidV1)
    (hcid : ∀ h, nodeHash (nodeCid h) = some h) (budget : Nat) (src : Source H)
    (hsrc : ∀ h b, src.node h = some b → hashOf b = h) (g : Signer) :
    ∀ (fuel : Nat) (ws : List H), ws.length ≤ fuel → (∀ w ∈ ws, ∃ b, src.node w = some b) →
      ∃ acc, fetch hashOf nodeHash nodeCid budget src g fuel ws = some acc ∧
        acc.map Prod.fst = ws ∧ ∀ a ∈ acc, hashOf a.2 = a.1
  -- Nothing wanted: nothing fetched.
  | fuel, [], _, _ => ⟨[], by cases fuel <;> rfl, rfl, by simp⟩
  -- Out of round trips with nodes wanted: ruled out by the fuel.
  | 0, _ :: _, hlen, _ => by simp at hlen
  -- One round trip, then the rest.
  | fuel + 1, w :: ws, hlen, hheld => by
    -- The responder's page is taken.
    obtain ⟨acc, rest, hr⟩ := honest_page_taken hashOf nodeHash nodeCid hcid budget src hsrc g
      w ws (hheld w (by simp))
    -- What it took, then what is left, is the queue.
    have hpre := receive_taken_prefix hashOf nodeHash _ _ _ _ _ hr
    -- What is left is shorter.
    have hprog := receive_taken_progress hashOf nodeHash _ _ _ _ _ hr
    -- The rest of the loop fetches what is left: it is held, and fits the remaining fuel.
    obtain ⟨acc', h1, h2, h3⟩ := fetch_all hashOf nodeHash nodeCid hcid budget src hsrc g fuel
      rest (by simp only [List.length_cons] at hlen hprog; omega)
      (fun x hx => hheld x (by rw [← hpre]; exact List.mem_append_right _ hx))
    -- Both rounds' nodes, in order.
    refine ⟨acc ++ acc', by simp only [fetch, hr, h1, Option.map_some'], by simp [h2, hpre], ?_⟩
    -- Each node from either round hashes to itself.
    intro a ha
    -- From this round or a later one.
    rcases List.mem_append.1 ha with ha | ha
    -- This round.
    · exact receive_taken_hashes hashOf nodeHash _ _ _ _ _ hr a ha
    -- A later one.
    · exact h3 a ha

end Pages

end ProllyPullMessages
