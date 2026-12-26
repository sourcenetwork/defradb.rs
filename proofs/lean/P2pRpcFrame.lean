/-!
# P2pRpcFrame — the messages of the P2P RPC

The story. A node asks a peer to run one operation of its API. Over one stream
the requester sends a call, and for a large upload its pieces; the target sends
back a result, an error, or a large result in pieces. Every message is a frame:
four bytes that say how long it is, then its CBOR body.

Who acts: the writer, which frames a message; the reader, which reads the
length, refuses a frame longer than its cap, and reads the message back.

What must never happen:
* the reader takes bytes of the next message, or leaves some of this one;
* a frame longer than the cap is read;
* a message comes back different from the one sent;
* a call says who the caller is beside its token: an extra field is refused, so
  nobody can write "identity" into a call and be believed;
* a result sent in pieces, whose stream was cut, is taken for the whole one;
* an upload sent in pieces (a backup a peer imports, or the parent chain of an
  incremental export), whose stream was cut, is taken for the whole one;
* a write to a peer that was never reached, or that serves no API, is called
  indeterminate, or one something was sent for is called aborted.

The CBOR bytes of a value are serde's (`defra_core::cbor`). This proof models
the value a message is written as, and takes serde's own round trip of that
value as given.

Rust anchors: `crates/surfaces/p2p-adapter/src/rpc/frame.rs` `Call`, `Reply`,
`Failure`, `encode`, `write`, `read`;
`crates/surfaces/p2p-adapter/src/rpc/sign_wire.rs` `Wave`, `Signatures`, `Ask`;
`crates/surfaces/p2p-adapter/src/rpc/serve.rs`
`write_result` (a result in pieces) and
`crates/surfaces/p2p-adapter/src/rpc/client.rs` `RpcClient::call` (put back together); `crates/surfaces/p2p-adapter/src/rpc/stream/serve.rs` `deliver` and
`crates/surfaces/p2p-adapter/src/rpc/stream/writing.rs` `write_item` (the replies
of a stream, an item in pieces) and
`crates/surfaces/p2p-adapter/src/rpc/stream/client.rs` `RpcSubscription::next`
(put back together). The first frame of a stream is written by
`crates/database/pinc/src/wire.rs` `length_prefix` and read, under the same cap,
by `crates/database/pinc/src/serve.rs` `admit`. A signing stream's waves and
their answers are written and read by
`crates/surfaces/p2p-adapter/src/rpc/stream/sign_transport.rs` `sink` and `inbound`
(the target) and `crates/surfaces/p2p-adapter/src/rpc/stream/sign_client.rs`
`client_sign` (the caller); its response is a result in pieces. A backup's
pieces are the same messages: an export's are replies
(`crates/surfaces/p2p-adapter/src/rpc/stream/backup_pump.rs` `export`,
read by `crates/surfaces/p2p-adapter/src/rpc/stream/backup_client.rs`
`RpcExport::next`), and an upload's are the requester's messages, written by
`backup_client.rs` `send_pieces` (as `backup_wire.rs` `Upload`) and read by
`backup_core.rs` `Caller`. What a request that gave no result became is told by
`crates/surfaces/p2p-adapter/src/rpc/client.rs` `RpcClient::open_failed` (a stream
that did not open) and `lost_reading` (one that ended without an answer, which asks
the reader what the peer already said), both
through `stopped`, from what `crates/database/pinc/src/error.rs` `Error::reach`
says of the error, and `read_stopped` (a read that failed, with how the request
half ended).
-/

namespace P2pRpcFrame

/-! ## 1. The length prefix -/

/-- The four bytes of `n`, most significant first (`u32::to_be_bytes`). -/
def prefix4 (n : Nat) : List Nat :=
  -- each byte is one base-256 digit of `n`
  [n / 16777216 % 256, n / 65536 % 256, n / 256 % 256, n % 256]

/-- Read four bytes as a big-endian number (`u32::from_be_bytes`), and what follows. -/
def read4 : List Nat → Option (Nat × List Nat)
  -- four bytes are there: their number, and the rest of the stream
  | a :: b :: c :: d :: rest => some (a * 16777216 + b * 65536 + c * 256 + d, rest)
  -- fewer than four: no length yet
  | _ => none

/-- Reading a prefix gives back the length it was written from, and leaves what follows. -/
theorem read4_prefix4 (n : Nat) (rest : List Nat) (h : n < 4294967296) :
    read4 (prefix4 n ++ rest) = some (n, rest) := by
  -- the four digits put back together are `n`
  simp only [prefix4, List.cons_append, List.nil_append, read4, Option.some.injEq, Prod.mk.injEq,
    and_true]
  omega

/-! ## 2. The frame -/

/-- A frame: the body's length, then the body (`wire::frame`). -/
def frame (body : List Nat) : List Nat :=
  -- the prefix, then the bytes
  prefix4 body.length ++ body

/-- Read one frame of at most `cap` bytes: its body, and the stream after it. -/
def readFrame (cap : Nat) (stream : List Nat) : Option (List Nat × List Nat) :=
  -- first the length
  match read4 stream with
  -- no length yet: nothing to read
  | none => none
  -- a length: refused past the cap, short if the bytes are not all there
  | some (n, rest) =>
    if cap < n then none
    else if rest.length < n then none
    else some (rest.take n, rest.drop n)

/-- A frame within the cap reads back as its body, and the next message is left whole. -/
theorem readFrame_frame (cap : Nat) (body next : List Nat)
    (hcap : body.length ≤ cap) (h32 : body.length < 4294967296) :
    readFrame cap (frame body ++ next) = some (body, next) := by
  -- the prefix reads back as the body's length
  unfold readFrame frame
  rw [List.append_assoc, read4_prefix4 _ _ h32]
  -- within the cap, and all the bytes are there
  have hlen : ¬ (body ++ next).length < body.length := by simp
  simp [Nat.not_lt.mpr hcap, hlen]

/-- A length past the cap refuses the frame, whether or not any of its body arrived. -/
theorem readFrame_refuses_over_cap (cap n : Nat) (next : List Nat)
    (hover : cap < n) (h32 : n < 4294967296) :
    readFrame cap (prefix4 n ++ next) = none := by
  -- the prefix reads back as the length, which is past the cap
  unfold readFrame
  rw [read4_prefix4 _ _ h32]
  simp [hover]


/-- The writer's check: a body past the cap is refused, as `encode` refuses it,
and never cut. A frame within the cap is written whole. -/
def writeFrame (cap : Nat) (body : List Nat) : Option (List Nat) :=
  -- past the cap: nothing is written
  if cap < body.length then none
  -- within it: the whole frame
  else some (frame body)

/-- A body past the cap is refused by the writer, not cut to fit. -/
theorem writeFrame_refuses_over_cap (cap : Nat) (body : List Nat) (hover : cap < body.length) :
    writeFrame cap body = none := by
  -- the check fails on the length
  simp [writeFrame, hover]

/-- A body within the cap is written whole, and the reader reads it back whole. -/
theorem writeFrame_reads_back (cap : Nat) (body next : List Nat)
    (hcap : body.length ≤ cap) (h32 : body.length < 4294967296) :
    (writeFrame cap body).bind (fun written => readFrame cap (written ++ next)) =
      some (body, next) := by
  -- the check passes, and the frame reads back
  simp [writeFrame, Nat.not_lt.mpr hcap, readFrame_frame cap body next hcap h32]

/-! ## 3. Messages as values -/

/-- The value a message is written as, before serde writes its CBOR bytes. -/
inductive Value where
  -- nothing, for a field left empty
  | null
  -- an unsigned number
  | nat (n : Nat)
  -- a text string
  | text (s : String)
  -- raw bytes
  | bytes (b : List Nat)
  -- named fields
  | map (fields : List (String × Value))
  -- a list of values
  | list (items : List Value)

/-- The value of a named field, if it is there. -/
def field (fields : List (String × Value)) (name : String) : Option Value :=
  -- the first field with that name
  (fields.find? (fun f => f.1 == name)).map Prod.snd

/-- Whether every field has one of the names a message knows (`deny_unknown_fields`). -/
def onlyKnown (known : List String) (fields : List (String × Value)) : Bool :=
  -- each name is in the list
  fields.all (fun f => known.contains f.1)

/-- Whether no name comes twice, so two readers cannot pick different ones. -/
def noRepeat : List (String × Value) → Bool
  -- nothing to repeat
  | [] => true
  -- the first name does not come again, nor do the others
  | f :: fs => !(fs.any (fun g => g.1 == f.1)) && noRepeat fs

/-- A name given twice, anywhere among the fields, is found. -/
theorem noRepeat_finds_repeat (before between after : List (String × Value)) (name : String)
    (v w : Value) :
    noRepeat (before ++ (name, v) :: (between ++ (name, w) :: after)) = false := by
  -- skip the fields before the first one, one at a time
  induction before with
  -- the first field is the repeated one: its name comes again among the others
  | nil => simp [noRepeat]
  -- one more field in front changes nothing
  | cons f fs ih =>
    rw [List.cons_append, noRepeat, ih, Bool.and_false]

/-- An empty text field is written as nothing. -/
def optText : Option String → Value
  -- nothing there
  | none => .null
  -- the text
  | some s => .text s

/-- Read a text field that may be empty. -/
def readOptText : Value → Option (Option String)
  -- it was empty
  | .null => some none
  -- it has a text
  | .text s => some (some s)
  -- anything else is not such a field
  | _ => none

/-- Read a text field that may be left out (`#[serde(default)]`): one that is not
there is empty. -/
def readOptField (fs : List (String × Value)) (name : String) : Option (Option String) :=
  match field fs name with
  -- left out: empty
  | none => some none
  -- there: read as it is
  | some v => readOptText v

/-! ## 4. The call -/

/-- What a requester sends first. There is no field for who it is: that comes
from the token alone, and a call without one is anonymous. -/
structure Call where
  -- the version of the protocol
  version : Nat
  -- the caller's token, made for the target
  token : Option String
  -- the transaction it runs in
  txn : Option String
  -- the operation: its name with its arguments
  operation : Value

/-- The names a call's fields may have. -/
def callFields : List String := ["version", "token", "txn", "operation"]

/-- A call as a value. -/
def encodeCall (c : Call) : Value :=
  -- each field under its name
  .map [("version", .nat c.version), ("token", optText c.token), ("txn", optText c.txn),
    ("operation", c.operation)]

/-- Read a call's four fields, wherever they are. -/
def readCall (fs : List (String × Value)) : Option Call :=
  -- each field, of its kind
  match field fs "version", readOptField fs "token", readOptField fs "txn",
      field fs "operation" with
  -- all four are there
  | some (.nat v), some t, some x, some o => some ⟨v, t, x, o⟩
  -- one is missing or of another kind
  | _, _, _, _ => none

/-- Read a call back; a field it does not know, or one given twice, refuses it. -/
def decodeCall : Value → Option Call
  -- named fields: only known ones, each once
  | .map fs => if onlyKnown callFields fs && noRepeat fs then readCall fs else none
  -- not named fields: not a call
  | _ => none

/-- Text that may be empty reads back as it was. -/
theorem readOptText_optText (o : Option String) : readOptText (optText o) = some o := by
  -- empty or not
  cases o <;> rfl

/-- A call reads back as the one sent. -/
theorem decodeCall_encode (c : Call) : decodeCall (encodeCall c) = some c := by
  -- every field is found under its name and reads back
  obtain ⟨v, t, x, o⟩ := c
  simp [encodeCall, decodeCall, readCall, readOptField, onlyKnown, noRepeat, callFields, field, List.find?, readOptText_optText]

/-- A call that leaves out its token and its transaction is an anonymous one outside
any transaction. -/
theorem decodeCall_left_out (v : Nat) (o : Value) :
    decodeCall (.map [("version", .nat v), ("operation", o)]) = some ⟨v, none, none, o⟩ := by
  -- neither field is there, so both read as empty
  simp [decodeCall, readCall, readOptField, onlyKnown, noRepeat, callFields, field, List.find?]

/-- A call with a field it does not know, such as `identity`, is refused. -/
theorem decodeCall_refuses_unknown (fs : List (String × Value)) (name : String) (v : Value)
    (hin : (name, v) ∈ fs) (hunknown : name ∉ callFields) : decodeCall (.map fs) = none := by
  -- the names check fails on that field
  have h : onlyKnown callFields fs = false := by
    simp only [onlyKnown, List.all_eq_false]
    exact ⟨(name, v), hin, by simpa using hunknown⟩
  simp [decodeCall, h]

/-- A call that gives a field twice is refused, wherever the two are and whatever they hold. -/
theorem decodeCall_refuses_repeat (before between after : List (String × Value)) (name : String)
    (v w : Value) :
    decodeCall (.map (before ++ (name, v) :: (between ++ (name, w) :: after))) = none := by
  -- the check for repeats fails
  simp only [decodeCall, noRepeat_finds_repeat, Bool.and_false, Bool.false_eq_true, if_false]

/-- `identity` is not a field of a call. -/
theorem identity_not_a_field : "identity" ∉ callFields := by
  -- it is none of the four names
  decide

/-! ## 4b. A wave and its answer -/

/-- What a wave and the answer to it both carry: the wave's number and one byte
string for each block, in the wave's order. A wave carries the blocks to sign, and
the answer one signature for each. -/
structure Numbered where
  -- the number the target gave the wave, counted from 1
  number : Nat
  -- the byte strings, in order
  items : List (List Nat)

/-- The names a wave's or an answer's fields may have: the number, and the list's own name. -/
def numberedFields (name : String) : List String :=
  -- two fields
  ["wave", name]

/-- The byte strings as the list of values serde writes. -/
def encodeItems (items : List (List Nat)) : Value :=
  -- each one as raw bytes
  .list (items.map Value.bytes)

/-- Read the list back: every entry must be raw bytes. -/
def readItems : List Value → Option (List (List Nat))
  -- no entry left
  | [] => some []
  -- raw bytes, then the rest
  | .bytes b :: rest => (readItems rest).map (b :: ·)
  -- an entry of another kind is not a list of byte strings
  | _ => none

/-- A list of byte strings reads back as it was. -/
theorem readItems_map_bytes (items : List (List Nat)) :
    readItems (items.map Value.bytes) = some items := by
  -- one entry at a time
  induction items with
  -- nothing to read
  | nil => rfl
  -- the first entry, then the rest
  | cons b bs ih => simp [readItems, ih]

/-- A wave or an answer as named fields: its number, and the list under `name`. -/
def encodeNumbered (name : String) (m : Numbered) : Value :=
  -- each field under its name
  .map [("wave", .nat m.number), (name, encodeItems m.items)]

/-- Read the two fields, wherever they are. -/
def readNumbered (name : String) (fs : List (String × Value)) : Option Numbered :=
  match field fs "wave", field fs name with
  -- a number and a list of values
  | some (.nat n), some (.list vs) => (readItems vs).map (fun items => ⟨n, items⟩)
  -- one is missing or of another kind
  | _, _ => none

/-- Read a wave or an answer back; a field it does not know, or one given twice, refuses it. -/
def decodeNumbered (name : String) : Value → Option Numbered
  -- named fields: only known ones, each once
  | .map fs =>
    if onlyKnown (numberedFields name) fs && noRepeat fs then readNumbered name fs else none
  -- not named fields
  | _ => none

/-- A wave or an answer reads back with its number and its byte strings in order. -/
theorem decodeNumbered_encode (name : String) (hname : name ≠ "wave") (m : Numbered) :
    decodeNumbered name (encodeNumbered name m) = some m := by
  -- both fields are found under their names and read back
  obtain ⟨n, items⟩ := m
  have h1 : (name == "wave") = false := by simpa using hname
  have h2 : ("wave" == name) = false := by
    cases h : ("wave" == name)
    · rfl
    · exact absurd (beq_iff_eq.mp h).symm hname
  have hfn : field [("wave", Value.nat n), (name, Value.list (items.map Value.bytes))] "wave" =
      some (Value.nat n) := by
    simp [field, List.find?]
  have hfi : field [("wave", Value.nat n), (name, Value.list (items.map Value.bytes))] name =
      some (Value.list (items.map Value.bytes)) := by
    simp [field, List.find?, h2]
  have hk : onlyKnown (numberedFields name)
      [("wave", Value.nat n), (name, Value.list (items.map Value.bytes))] = true := by
    simp [onlyKnown, numberedFields]
  have hn : noRepeat [("wave", Value.nat n), (name, Value.list (items.map Value.bytes))] =
      true := by
    simp [noRepeat, h1]
  simp only [encodeNumbered, encodeItems, decodeNumbered, hk, hn, Bool.and_self, if_true,
    readNumbered, hfn, hfi, readItems_map_bytes, Option.map_some']

/-- A wave or an answer with a field it does not know is refused. -/
theorem decodeNumbered_refuses_unknown (name : String) (fs : List (String × Value))
    (field' : String) (v : Value) (hin : (field', v) ∈ fs)
    (hunknown : field' ∉ numberedFields name) : decodeNumbered name (.map fs) = none := by
  -- the names check fails on that field
  have h : onlyKnown (numberedFields name) fs = false := by
    simp only [onlyKnown, List.all_eq_false]
    exact ⟨(field', v), hin, by simpa using hunknown⟩
  simp [decodeNumbered, h]

/-- A wave or an answer that gives a field twice, such as two numbers, is refused. -/
theorem decodeNumbered_refuses_repeat (name : String) (before between after : List (String × Value))
    (field' : String) (v w : Value) :
    decodeNumbered name (.map (before ++ (field', v) :: (between ++ (field', w) :: after))) =
      none := by
  -- the check for repeats fails
  simp only [decodeNumbered, noRepeat_finds_repeat, Bool.and_false, Bool.false_eq_true, if_false]

/-! ## 5. The target's messages -/

/-- What became of a write that answered with an error. -/
inductive Outcome where
  -- nothing was written
  | aborted
  -- it is not known whether it was
  | indeterminate

/-- An error, with everything the HTTP API tells about it. -/
structure Failure where
  -- the text a client shows
  message : String
  -- its code
  code : Option String
  -- the status the HTTP API answers with
  status : Nat
  -- what became of the write
  outcome : Option Outcome

/-- What the target sends. -/
inductive Reply where
  -- a whole result
  | ok (result : Value)
  -- one piece of a result
  | chunk (bytes : List Nat)
  -- the last piece was sent
  | done
  -- the operation failed
  | error (failure : Failure)
  -- blocks to sign, numbered
  | wave (w : Numbered)
  -- a subscription is open
  | ready
  -- one change
  | data (result : Value)
  -- changes were lost: read again
  | resyncRequired
  -- a subscription ended
  | complete

/-- An outcome as a value. -/
def encodeOutcome : Option Outcome → Value
  -- not a write
  | none => .null
  -- nothing written
  | some .aborted => .text "aborted"
  -- unknown
  | some .indeterminate => .text "indeterminate"

/-- Read an outcome back. -/
def decodeOutcome : Value → Option (Option Outcome)
  -- not a write
  | .null => some none
  -- one of the two words
  | .text s =>
    if s = "aborted" then some (some .aborted)
    else if s = "indeterminate" then some (some .indeterminate) else none
  -- anything else
  | _ => none

/-- An outcome reads back as it was. -/
theorem decodeOutcome_encode (o : Option Outcome) : decodeOutcome (encodeOutcome o) = some o := by
  -- the three cases
  rcases o with _ | _ | _ <;> simp [encodeOutcome, decodeOutcome]

/-- An error as named fields. -/
def encodeFailure (f : Failure) : Value :=
  -- each field under its name
  .map [("message", .text f.message), ("code", optText f.code), ("status", .nat f.status),
    ("outcome", encodeOutcome f.outcome)]

/-- The names an error's fields may have. -/
def failureFields : List String := ["message", "code", "status", "outcome"]

/-- Read an outcome that may be left out: one that is not there is none. -/
def readOutcomeField (fs : List (String × Value)) : Option (Option Outcome) :=
  match field fs "outcome" with
  -- left out: none
  | none => some none
  -- there: read as it is
  | some v => decodeOutcome v

/-- Read an error's four fields, wherever they are; its code and outcome may be left out. -/
def readFailure (fs : List (String × Value)) : Option Failure :=
    -- each field, of its kind
    match field fs "message", readOptField fs "code", field fs "status",
        readOutcomeField fs with
    -- all four are there
    | some (.text m), some c, some (.nat s), some o => some ⟨m, c, s, o⟩
    -- one is missing or of another kind
    | _, _, _, _ => none

/-- Read an error back; as in a call, an unknown field or one given twice refuses it. -/
def decodeFailure : Value → Option Failure
  -- named fields: only known ones, each once
  | .map fs => if onlyKnown failureFields fs && noRepeat fs then readFailure fs else none
  -- not named fields
  | _ => none

/-- An error reads back with its message, code, status and outcome. -/
theorem decodeFailure_encode (f : Failure) : decodeFailure (encodeFailure f) = some f := by
  -- every field is found under its name and reads back
  obtain ⟨m, c, s, o⟩ := f
  simp [encodeFailure, decodeFailure, readFailure, readOptField, readOutcomeField, onlyKnown, noRepeat, failureFields, field,
    List.find?, readOptText_optText, decodeOutcome_encode]

/-- An error that leaves out its code and its outcome has neither. -/
theorem decodeFailure_left_out (m : String) (s : Nat) :
    decodeFailure (.map [("message", .text m), ("status", .nat s)]) = some ⟨m, none, s, none⟩ := by
  -- neither field is there, so both read as empty
  simp [decodeFailure, readFailure, readOptField, readOutcomeField, onlyKnown, noRepeat,
    failureFields, field, List.find?]

/-- An error with a field it does not know is refused. -/
theorem decodeFailure_refuses_unknown (fs : List (String × Value)) (name : String) (v : Value)
    (hin : (name, v) ∈ fs) (hunknown : name ∉ failureFields) : decodeFailure (.map fs) = none := by
  -- the names check fails on that field
  have h : onlyKnown failureFields fs = false := by
    simp only [onlyKnown, List.all_eq_false]
    exact ⟨(name, v), hin, by simpa using hunknown⟩
  simp [decodeFailure, h]

/-- An error that gives a field twice, such as two statuses, is refused. -/
theorem decodeFailure_refuses_repeat (before between after : List (String × Value)) (name : String)
    (v w : Value) :
    decodeFailure (.map (before ++ (name, v) :: (between ++ (name, w) :: after))) = none := by
  -- the check for repeats fails
  simp only [decodeFailure, noRepeat_finds_repeat, Bool.and_false, Bool.false_eq_true, if_false]

/-- A reply as a value: its kind's name, with its content when it has one. -/
def encodeReply : Reply → Value
  -- a kind with a content is one field named after it
  | .ok r => .map [("Ok", r)]
  | .chunk b => .map [("Chunk", .bytes b)]
  | .error f => .map [("Error", encodeFailure f)]
  | .wave w => .map [("Wave", encodeNumbered "blocks" w)]
  | .data r => .map [("Data", r)]
  -- a kind without a content is its name
  | .done => .text "End"
  | .ready => .text "Ready"
  | .resyncRequired => .text "ResyncRequired"
  | .complete => .text "Complete"

/-- Read a reply back. -/
def decodeReply : Value → Option Reply
  -- one field: its name is the kind
  | .map [(kind, v)] =>
    if kind = "Ok" then some (.ok v)
    else if kind = "Chunk" then (match v with | .bytes b => some (.chunk b) | _ => none)
    else if kind = "Error" then (decodeFailure v).map .error
    else if kind = "Wave" then (decodeNumbered "blocks" v).map .wave
    else if kind = "Data" then some (.data v)
    else none
  -- a name alone
  | .text kind =>
    if kind = "End" then some .done
    else if kind = "Ready" then some .ready
    else if kind = "ResyncRequired" then some .resyncRequired
    else if kind = "Complete" then some .complete
    else none
  -- anything else is not a reply
  | _ => none

/-- Every reply reads back as the one sent, so no kind is taken for another. -/
theorem decodeReply_encode (r : Reply) : decodeReply (encodeReply r) = some r := by
  -- one kind at a time
  cases r <;> simp [encodeReply, decodeReply, decodeFailure_encode,
    decodeNumbered_encode "blocks" (by decide)]

/-! ## 6. The requester's messages -/

/-- What the requester sends after the call, for the calls that need more. The call
itself comes first and is sent as it is ([`encodeCall`]), under no name. -/
inductive Ask where
  -- one piece of an upload
  | chunk (bytes : List Nat)
  -- the last piece was sent
  | done
  -- the signatures of one wave, numbered
  | signatures (s : Numbered)

/-- A requester's message as a value, as a reply is written. -/
def encodeAsk : Ask → Value
  -- a kind with a content is one field named after it
  | .chunk b => .map [("Chunk", .bytes b)]
  | .signatures s => .map [("Signatures", encodeNumbered "signatures" s)]
  -- a kind without a content is its name
  | .done => .text "End"

/-- Read a requester's message back. -/
def decodeAsk : Value → Option Ask
  -- one field: its name is the kind
  | .map [(kind, v)] =>
    if kind = "Chunk" then (match v with | .bytes b => some (.chunk b) | _ => none)
    else if kind = "Signatures" then (decodeNumbered "signatures" v).map .signatures
    else none
  -- a name alone
  | .text kind => if kind = "End" then some .done else none
  -- anything else is not such a message
  | _ => none

/-- Every message of the requester reads back as the one sent. -/
theorem decodeAsk_encode (a : Ask) : decodeAsk (encodeAsk a) = some a := by
  -- one kind at a time
  cases a <;> simp [encodeAsk, decodeAsk, decodeNumbered_encode "signatures" (by decide)]

/-- A wave is no message of the requester: the two directions never take each
other's messages for their own. -/
theorem a_wave_is_no_requester_message (w : Numbered) :
    decodeAsk (encodeReply (.wave w)) = none := by
  -- the kind's name is not one the requester has
  simp [encodeReply, decodeAsk]

/-- Signatures are no reply of the target. -/
theorem signatures_are_no_reply (s : Numbered) :
    decodeReply (encodeAsk (.signatures s)) = none := by
  -- the kind's name is not one the target has
  simp [encodeAsk, decodeReply]

/-! ## 7. A large result in pieces -/

/-- Cut a result into pieces of at most `size + 1` bytes; `fuel` bounds the work.
The size counts the result's own bytes: the code picks one that leaves room in
the frame for what CBOR writes around a piece. -/
def pieces (size : Nat) : Nat → List Nat → List (List Nat)
  -- no work left
  | 0, _ => []
  -- nothing left to send
  | _, [] => []
  -- one piece, then the rest
  | fuel + 1, b :: bs =>
    (b :: bs).take (size + 1) :: pieces size fuel ((b :: bs).drop (size + 1))

/-- The messages of a result sent in pieces: each piece, then the end. -/
def sendPieces (ps : List (List Nat)) : List Reply :=
  -- the end comes last
  ps.map .chunk ++ [.done]

/-- Collect a result: whole only once its end arrived. -/
def collect : List Reply → Option (List Nat)
  -- the end: nothing more to add
  | .done :: _ => some []
  -- a piece: before what follows
  | .chunk b :: rest => (collect rest).map (b ++ ·)
  -- the stream stopped, or something else came: no result
  | _ => none

/-- Every piece fits its bound. -/
theorem pieces_bounded (size fuel : Nat) (bs : List Nat) :
    ∀ p ∈ pieces size fuel bs, p.length ≤ size + 1 := by
  -- one piece at a time
  induction fuel generalizing bs with
  -- no work: no pieces
  | zero => simp [pieces]
  -- the first is cut to the bound; the rest by the same argument
  | succ fuel ih =>
    cases bs with
    | nil => simp [pieces]
    | cons b bs =>
      intro p hp
      simp only [pieces, List.mem_cons] at hp
      rcases hp with rfl | hp
      · exact List.length_take_le _ _
      · exact ih _ p hp

/-- The pieces put together are the result. -/
theorem pieces_join (size fuel : Nat) (bs : List Nat) (h : bs.length ≤ fuel) :
    (pieces size fuel bs).flatten = bs := by
  -- one piece at a time
  induction fuel generalizing bs with
  -- no work left means nothing was left to send
  | zero => simp_all [pieces]
  -- the first piece and what is left of the result are the result
  | succ fuel ih =>
    cases bs with
    | nil => simp [pieces]
    | cons b bs =>
      have hrest : ((b :: bs).drop (size + 1)).length ≤ fuel := by
        simp only [List.length_drop, List.length_cons] at h ⊢
        omega
      simp only [pieces, List.flatten_cons, ih _ hrest, List.take_append_drop]

/-- Collecting what was sent gives the pieces put together. -/
theorem collect_sendPieces (ps : List (List Nat)) : collect (sendPieces ps) = some ps.flatten := by
  -- one piece at a time
  induction ps with
  -- only the end: an empty result
  | nil => rfl
  -- the first piece goes before the rest
  | cons p ps ih =>
    simp only [sendPieces, List.map_cons, List.cons_append, collect] at ih ⊢
    simp [ih]

/-- A result of any size arrives whole. -/
theorem large_result_arrives (size : Nat) (bs : List Nat) :
    collect (sendPieces (pieces size bs.length bs)) = some bs := by
  -- collected, the pieces are put together, and that is the result
  rw [collect_sendPieces, pieces_join size bs.length bs (Nat.le_refl _)]

/-- A stream cut before the end gives no result, never a shorter one. -/
theorem cut_result_is_none (ps : List (List Nat)) : collect (ps.map .chunk) = none := by
  -- pieces alone never reach the end
  induction ps with
  -- nothing came: no result
  | nil => rfl
  -- one more piece changes nothing
  | cons p ps ih => simp [collect, ih]

/-! ## 7b. An upload in pieces -/

/-- The messages of an upload: each piece, then the end. -/
def sendUpload (ps : List (List Nat)) : List Ask :=
  -- the end comes last
  ps.map .chunk ++ [.done]

/-- Collect an upload: whole only once its end arrived. -/
def collectAsk : List Ask → Option (List Nat)
  -- the end: nothing more to add
  | .done :: _ => some []
  -- a piece: before what follows
  | .chunk b :: rest => (collectAsk rest).map (b ++ ·)
  -- the stream stopped, or something else came: no upload
  | _ => none

/-- Collecting what was sent gives the pieces put together. -/
theorem collectAsk_sendUpload (ps : List (List Nat)) :
    collectAsk (sendUpload ps) = some ps.flatten := by
  -- one piece at a time
  induction ps with
  -- only the end: an empty upload
  | nil => rfl
  -- the first piece goes before the rest
  | cons p ps ih =>
    simp only [sendUpload, List.map_cons, List.cons_append, collectAsk] at ih ⊢
    simp [ih]

/-- An upload of any size arrives whole. -/
theorem large_upload_arrives (size : Nat) (bs : List Nat) :
    collectAsk (sendUpload (pieces size bs.length bs)) = some bs := by
  -- collected, the pieces are put together, and that is the file
  rw [collectAsk_sendUpload, pieces_join size bs.length bs (Nat.le_refl _)]

/-- An upload cut before its end is no upload, never a shorter one: the target
records nothing of it. -/
theorem cut_upload_is_none (ps : List (List Nat)) : collectAsk (ps.map .chunk) = none := by
  -- pieces alone never reach the end
  induction ps with
  -- nothing came: no upload
  | nil => rfl
  -- one more piece changes nothing
  | cons p ps ih => simp [collectAsk, ih]

/-- A signature message is no part of an upload: it ends it. -/
theorem a_signature_is_no_upload_piece (s : Numbered) (rest : List Ask) :
    collectAsk (.signatures s :: rest) = none := by
  -- only a piece or the end is read
  rfl

/-! ## 8. RED: readers without a guard -/

/-- RED: collect whatever came, end or not. -/
def collectAnything : List Reply → List Nat
  -- a piece, then the rest
  | .chunk b :: rest => b ++ collectAnything rest
  -- anything else ends it
  | _ => []

/-- RED: without waiting for the end, a cut stream passes for a whole, shorter result. -/
theorem neg_cut_result_looks_whole :
    ∃ whole cut, collectAnything cut ≠ whole ∧
      cut <+: sendPieces (pieces 0 whole.length whole) ∧
      collectAnything cut = [1] := by
  -- two bytes were sent, one arrived
  exact ⟨[1, 2], [.chunk [1]], by decide, ⟨[.chunk [2], .done], rfl⟩, rfl⟩

/-- RED: a reader that does not check the names takes a call that says who it is,
which the real one refuses. -/
theorem neg_unchecked_names_accept_identity :
    ∃ fs : List (String × Value), field fs "identity" = some (.text "node") ∧
      (readCall fs).isSome ∧ (decodeCall (.map fs)).isNone := by
  -- a whole call with one more field
  exact ⟨[("version", .nat 1), ("token", .null), ("txn", .null), ("operation", .text "Purge"),
    ("identity", .text "node")], by simp [field, List.find?],
    by simp [readCall, readOptField, field, List.find?, readOptText],
    by simp [decodeCall, onlyKnown, callFields]⟩

/-- RED: a reader that does not look for repeats takes a call with two sets of arguments,
which the real one refuses. -/
theorem neg_unchecked_repeats_accept_two_operations :
    ∃ fs : List (String × Value), (readCall fs).isSome ∧ (decodeCall (.map fs)).isNone := by
  -- a whole call with its arguments twice
  exact ⟨[("version", .nat 1), ("token", .null), ("txn", .null), ("operation", .text "Purge"),
    ("operation", .text "Dump")],
    by simp [readCall, readOptField, field, List.find?, readOptText],
    by simp [decodeCall, noRepeat]⟩

/-- RED: a reader that does not check the names takes a wave that carries one more
field, which the real one refuses. -/
theorem neg_unchecked_names_accept_foreign_wave_field :
    ∃ fs : List (String × Value), (readNumbered "blocks" fs).isSome ∧
      (decodeNumbered "blocks" (.map fs)).isNone := by
  -- a whole wave with one more field
  exact ⟨[("wave", .nat 1), ("blocks", .list []), ("signer", .text "node")],
    by simp [readNumbered, readItems, field, List.find?],
    by simp [decodeNumbered, onlyKnown, numberedFields]⟩

/-- RED: a writer that cuts a body to the cap instead of refusing it writes a frame that
reads back as a different, shorter body. -/
def cutFrame (cap : Nat) (body : List Nat) : List Nat :=
  -- the first `cap` bytes only
  frame (body.take cap)

/-- RED: a wave cut to the cap reaches the reader as a shorter wave, with no sign of it. -/
theorem neg_cut_wave_reads_as_shorter :
    ∃ cap body, readFrame cap (cutFrame cap body) ≠ some (body, []) ∧
      readFrame cap (cutFrame cap body) = some (body.take cap, []) := by
  -- two bytes, a cap of one: one byte arrives
  exact ⟨1, [1, 2], by decide, by decide⟩

/-- RED: collect whatever of an upload came, end or not. -/
def collectAskAnything : List Ask → List Nat
  -- a piece, then the rest
  | .chunk b :: rest => b ++ collectAskAnything rest
  -- anything else ends it
  | _ => []

/-- RED: without waiting for the end, an upload that was cut passes for a whole, shorter
file, which the target would record as imported. -/
theorem neg_cut_upload_looks_whole :
    ∃ whole cut, collectAskAnything cut ≠ whole ∧
      cut <+: sendUpload (pieces 0 whole.length whole) ∧
      collectAskAnything cut = [1] := by
  -- two bytes were sent, one arrived
  exact ⟨[1, 2], [.chunk [1]], by decide, ⟨[.chunk [2], .done], rfl⟩, rfl⟩

/-! ## 9. Why a request gave no result -/

/-- What stopped a request's stream, as the transport's error says of how far it got. -/
inductive Seen where
  -- no connection was made: the dial or the handshake failed at or before the peer
  | notConnected
  -- this node failed or refused before it sent anything: its connection table is full, it
  -- disconnected the peer, its own access check refused it, its endpoint stopped or had no room
  | nothingSent
  -- the peer reset or stopped the stream with this code
  | reset (code : Nat)
  -- any other error, one the transport adds later included
  | other

/-- What a caller is told of a stream that stopped. -/
inductive Told where
  -- the peer was never reached
  | unreachable
  -- the peer serves no API over P2P
  | notServed
  -- the peer had no place for the stream
  | busy
  -- no answer, and nothing ran
  | ranNothing
  -- no answer, and the peer may have run it
  | lost

/-- The reset codes the peer sends before it runs anything. -/
def unknownService : Nat := 2
def messageTooLarge : Nat := 3
def busyCode : Nat := 4
def stalled : Nat := 5

/-- What a stopped stream is told as. `started` is whether a frame of the peer arrived, or some of
one: once one has, the peer has run the request, so no reset says it is busy, serves nothing, or ran
nothing. -/
def classify (started : Bool) : Seen → Told
  -- a connection that was never made cannot have had a frame
  | .notConnected => if started then .lost else .unreachable
  -- nothing was sent, so nothing can have come back
  | .nothingSent => if started then .lost else .ranNothing
  -- the peer's own word, only before it said anything else
  | .reset c =>
      if started then .lost
      else if c = busyCode then .busy
      else if c = unknownService then .notServed
      else if c = messageTooLarge ∨ c = stalled then .ranNothing
      else .lost
  -- everything else may have run
  | .other => .lost

/-- What a failed request became: a read has no outcome, a write is `aborted` when nothing ran and
`indeterminate` when it may have. -/
def outcomeOf (isWrite : Bool) : Told → Option Outcome
  -- nothing ran
  | .unreachable | .notServed | .ranNothing => if isWrite then some .aborted else none
  -- the call was refused whole, which its own error says
  | .busy => none
  -- it may have run
  | .lost => if isWrite then some .indeterminate else none

/-- Once a frame of the peer arrived, whatever stopped the stream, the answer is lost. -/
theorem after_a_frame_the_answer_is_lost (s : Seen) : classify true s = .lost := by
  -- every case says lost
  cases s <;> simp [classify]

/-- An error that is not on the list is a lost answer: a write is indeterminate, never aborted. -/
theorem an_unlisted_write_may_have_run (started : Bool) (c : Nat)
    (h : c ≠ busyCode ∧ c ≠ unknownService ∧ c ≠ messageTooLarge ∧ c ≠ stalled) :
    outcomeOf true (classify started .other) = some .indeterminate ∧
      outcomeOf true (classify started (.reset c)) = some .indeterminate := by
  -- the other error is lost; so is a reset with a code off the list
  obtain ⟨h1, h2, h3, h4⟩ := h
  cases started <;> simp [classify, outcomeOf, h1, h2, h3, h4]

/-- A write whose stream stopped before any frame is aborted exactly when an error on the list
says nothing ran. -/
theorem a_write_is_aborted_only_by_the_list (s : Seen) :
    outcomeOf true (classify false s) = some .aborted →
      s = .notConnected ∨ s = .nothingSent ∨ s = .reset unknownService ∨
        s = .reset messageTooLarge ∨ s = .reset stalled := by
  -- the cases off the list give another outcome
  cases s with
  | notConnected => simp
  | nothingSent => simp
  | other => simp [classify, outcomeOf]
  | reset c =>
      by_cases h1 : c = busyCode <;> by_cases h2 : c = unknownService <;>
        by_cases h3 : c = messageTooLarge <;> by_cases h4 : c = stalled <;>
        simp [classify, outcomeOf, h1, h2, h3, h4] <;> subst_vars <;> simp_all [busyCode, unknownService, messageTooLarge, stalled]

/-- Why a stream's read failed, as far as the peer said anything in it. -/
inductive Quiet where
  -- no connection was made
  | notConnected
  -- this node failed before it sent anything
  | nothingSent
  -- any other error that is no reset of the peer's
  | other

/-- A read error that said nothing of the peer, as what stopped the stream. -/
def Quiet.seen : Quiet → Seen
  -- the same three cases
  | .notConnected => .notConnected
  | .nothingSent => .nothingSent
  | .other => .other

/-- What a failed read carried of the peer. -/
inductive Heard where
  -- nothing: an error that is no word of the peer
  | quiet (q : Quiet)
  -- its reset, with this code
  | reset (code : Nat)
  -- bytes it sent that are no whole message: one that does not decode, is too large, or ended
  -- half way, whatever then stopped the stream
  | bytes

/-- What a request is told when its read failed and the end of its request half is `ended`, a reset
code or none. The request half's refusal speaks only before a frame of the peer, and only when the
read has nothing of its own to say: a reset of the peer's, or bytes of it that are no whole
message, outrank it. `started` is whether a frame of the peer arrived, or some of one. -/
def settle (started : Bool) (ended : Option Nat) : Heard → Told
  -- bytes of the peer came, so no reset says it ran nothing
  | .bytes => .lost
  -- the peer's own reset is its word, as a read of it says
  | .reset c => classify started (.reset c)
  -- a read that said nothing leaves it to the request half
  | .quiet q =>
      match ended with
      | some c =>
          -- an honest refusal, before any frame of the peer
          if ¬started ∧ c = busyCode then .busy
          else if ¬started ∧ c = unknownService then .notServed
          else classify started q.seen
      | none => classify started q.seen

/-- A message of the peer that cannot be read is a lost answer, whatever its request half ended
with. -/
theorem bytes_outrank_a_refusal (started : Bool) (ended : Option Nat) :
    settle started ended .bytes = .lost := by
  -- the arm says lost
  simp [settle]

/-- Once a frame of the peer arrived, a read that said nothing is a lost answer too: no refusal of
the request half says the peer ran nothing after it. -/
theorem a_frame_outranks_a_refusal (ended : Option Nat) (q : Quiet) :
    settle true ended (.quiet q) = .lost := by
  -- the refusal arms need no frame, and the classifier says lost after one
  cases ended <;> simp [settle, after_a_frame_the_answer_is_lost]

/-- The peer's own reset is read as it is, whatever its request half ended with. -/
theorem a_reset_outranks_a_refusal (started : Bool) (ended : Option Nat) (c : Nat) :
    settle started ended (.reset c) = classify started (.reset c) := by
  -- the arm is the classifier
  simp [settle]

/-- A read that said nothing takes the refusal of the request half: busy, and a protocol that is
not served. -/
theorem a_quiet_read_takes_the_refusal (q : Quiet) :
    settle false (some busyCode) (.quiet q) = .busy ∧
      settle false (some unknownService) (.quiet q) = .notServed := by
  -- both codes are on the list, and neither is the other
  simp [settle, busyCode, unknownService]

/-- RED: a caller that took the refusal of the request half first. -/
def settleRefusalFirst (started : Bool) (ended : Option Nat) (h : Heard) : Told :=
  match ended with
  -- the refusal before the read is looked at
  | some c => if ¬started ∧ c = busyCode then .busy else settle started ended h
  -- no refusal: as above
  | none => settle started ended h

/-- RED: that caller tells a call it is busy when the peer sent bytes that cannot be read, which
a client that retried on busy would send again. -/
theorem neg_a_refusal_first_busies_a_read_of_the_peers_bytes :
    settleRefusalFirst false (some busyCode) .bytes = .busy ∧
      settle false (some busyCode) .bytes = .lost := by
  -- the first says busy; the second lost
  simp [settleRefusalFirst, settle, busyCode]

/-- RED: a classifier whose default is unreachable, so a transport error nobody listed ruled a
write out. -/
def classifyWild (started : Bool) : Seen → Told
  -- the one arm that differs
  | .other => if started then .lost else .unreachable
  -- the rest as above
  | s => classify started s

/-- RED: that classifier says a write the peer may have committed did not happen, which a client
that retried on it would run twice. -/
theorem neg_wildcard_rules_out_a_write_that_may_have_run :
    outcomeOf true (classifyWild false .other) = some .aborted ∧
      outcomeOf true (classify false .other) ≠ some .aborted := by
  -- the wildcard aborts it; the classifier does not
  simp [classifyWild, classify, outcomeOf]

end P2pRpcFrame

#print axioms P2pRpcFrame.read4_prefix4
#print axioms P2pRpcFrame.readFrame_frame
#print axioms P2pRpcFrame.readFrame_refuses_over_cap
#print axioms P2pRpcFrame.noRepeat_finds_repeat
#print axioms P2pRpcFrame.readOptText_optText
#print axioms P2pRpcFrame.decodeCall_encode
#print axioms P2pRpcFrame.decodeCall_left_out
#print axioms P2pRpcFrame.decodeCall_refuses_unknown
#print axioms P2pRpcFrame.decodeCall_refuses_repeat
#print axioms P2pRpcFrame.identity_not_a_field
#print axioms P2pRpcFrame.decodeOutcome_encode
#print axioms P2pRpcFrame.decodeFailure_encode
#print axioms P2pRpcFrame.decodeFailure_left_out
#print axioms P2pRpcFrame.decodeFailure_refuses_unknown
#print axioms P2pRpcFrame.decodeFailure_refuses_repeat
#print axioms P2pRpcFrame.decodeReply_encode
#print axioms P2pRpcFrame.decodeAsk_encode
#print axioms P2pRpcFrame.pieces_bounded
#print axioms P2pRpcFrame.pieces_join
#print axioms P2pRpcFrame.collect_sendPieces
#print axioms P2pRpcFrame.large_result_arrives
#print axioms P2pRpcFrame.cut_result_is_none
#print axioms P2pRpcFrame.neg_cut_result_looks_whole
#print axioms P2pRpcFrame.neg_unchecked_names_accept_identity
#print axioms P2pRpcFrame.neg_unchecked_repeats_accept_two_operations
#print axioms P2pRpcFrame.writeFrame_refuses_over_cap
#print axioms P2pRpcFrame.writeFrame_reads_back
#print axioms P2pRpcFrame.readItems_map_bytes
#print axioms P2pRpcFrame.decodeNumbered_encode
#print axioms P2pRpcFrame.decodeNumbered_refuses_unknown
#print axioms P2pRpcFrame.decodeNumbered_refuses_repeat
#print axioms P2pRpcFrame.a_wave_is_no_requester_message
#print axioms P2pRpcFrame.signatures_are_no_reply
#print axioms P2pRpcFrame.neg_unchecked_names_accept_foreign_wave_field
#print axioms P2pRpcFrame.neg_cut_wave_reads_as_shorter
#print axioms P2pRpcFrame.collectAsk_sendUpload
#print axioms P2pRpcFrame.large_upload_arrives
#print axioms P2pRpcFrame.cut_upload_is_none
#print axioms P2pRpcFrame.a_signature_is_no_upload_piece
#print axioms P2pRpcFrame.neg_cut_upload_looks_whole
#print axioms P2pRpcFrame.after_a_frame_the_answer_is_lost
#print axioms P2pRpcFrame.an_unlisted_write_may_have_run
#print axioms P2pRpcFrame.a_write_is_aborted_only_by_the_list
#print axioms P2pRpcFrame.bytes_outrank_a_refusal
#print axioms P2pRpcFrame.a_frame_outranks_a_refusal
#print axioms P2pRpcFrame.a_reset_outranks_a_refusal
#print axioms P2pRpcFrame.a_quiet_read_takes_the_refusal
#print axioms P2pRpcFrame.neg_a_refusal_first_busies_a_read_of_the_peers_bytes
#print axioms P2pRpcFrame.neg_wildcard_rules_out_a_write_that_may_have_run
