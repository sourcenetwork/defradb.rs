---- MODULE HybridKmsEnvelope ----
\* The story, in plain words.
\*
\* A node of this line asks a peer for document keys by advertising a fresh
\* X-Wing public key: one version byte followed by the 1,216-byte X-Wing key.
\* An older peer understands only a bare 32-byte X25519 key. A rogue peer can
\* take the X25519 half out of an X-Wing key and wrap a key to that half alone.
\* A harvester records every reply and later gets a quantum computer.
\*
\* The Rust operators this model follows are:
\* - `Recipient::parse`: accepts only version 2, length 1,217, valid X-Wing;
\* - `request_refusal`: a bare 32-byte key gets `ML-KEM-768 key required`;
\*   every other parse refusal gets `X-Wing key envelope version 2 required`;
\* - `PubsubKeyTransport::dispatch_incoming`: the legacy topic refuses a
\*   decodable request without consulting the KMS; only `encryption/v1` calls
\*   the KMS request path;
\* - `RequestKey::decapsulate`: checks the versioned X-Wing encapsulation and
\*   binds the surrounding peer id into `derive_keys`;
\* - `ReplyOpener::open`: checks version 2, the minimum sealed length, the
\*   HMAC under keys that bind the context, and the AES-GCM block.
\*
\* RemoteKeys::fetch_batch generates a fresh key per request. We track one
\* requested block across two fetches, retaining all replies for replay.
\*
\* `Faults` names concrete code regressions used by the RED configurations;
\* the green run uses the empty set. The checks themselves are operators over
\* request and reply records, not free boolean guards.

EXTENDS Naturals, FiniteSets

CONSTANTS Faults

VERSION == 2
XWING_KEY_SIZE == 1216
PUBLIC_KEY_SIZE == 1 + XWING_KEY_SIZE
XWING_CIPHERTEXT_SIZE == 1120
ENCAPSULATION_SIZE == 1 + XWING_CIPHERTEXT_SIZE
AES_NONCE_SIZE == 12
AES_TAG_SIZE == 16
HMAC_SIZE == 32
MIN_SEALED_SIZE == 1 + AES_NONCE_SIZE + AES_TAG_SIZE + HMAC_SIZE

FaultNames == {
  "ServeBeforeParse", "RefusalCarriesKey", "LegacyTopicServes",
  "AdvertisesX25519", "AcceptsClassical", "DropCombinerHalf", "DropContext",
  "OpenIgnoresVersion", "AcceptOldRound", "SkipKeyVersion", "SkipKeySize",
  "SkipKeyValidation", "SkipBareRefusal", "SkipEncVersion", "SkipEncSize",
  "SkipEncValidation", "SkipBlockSize"
}
Fault(name) == name \in Faults

\* Independent wire fixtures: each malformed input changes just one field.
Good == [topic |-> "encryption/v1", version |-> 2, len |-> 1217, valid |-> TRUE]
Bare == [Good EXCEPT !.version = 0, !.len = 32, !.valid = FALSE]
Legacy(req) == [req EXCEPT !.topic = "encryption"]
Unsupported == {
  [Good EXCEPT !.version = 1],
  [Good EXCEPT !.len = 1216],
  [Good EXCEPT !.len = 1218],
  [Good EXCEPT !.valid = FALSE]
}

\* Recipient::parse checks the frame before the library validates the key.
RecipientAccepts(req) ==
  /\ (Fault("SkipKeyVersion") \/ req.version = VERSION)
  /\ (Fault("SkipKeySize") \/ req.len = PUBLIC_KEY_SIZE)
  /\ (Fault("SkipKeyValidation") \/ req.valid)

\* request_refusal distinguishes the old bare key from other bad frames.
RequestRefusal(req) ==
  IF req.len = 32 /\ ~Fault("SkipBareRefusal") THEN "hybridKeyRequired"
  ELSE IF RecipientAccepts(req) THEN "accept"
  ELSE "unsupportedEnvelope"

\* Only decoded requests from another peer reach this dispatch slice.
\* The legacy topic returns a correlated refusal without calling the KMS.
DispatchIncoming(req) ==
  IF req.topic = "encryption" THEN
    IF Fault("LegacyTopicServes") THEN "accept" ELSE "hybridKeyRequired"
  ELSE IF req.topic = "encryption/v1" THEN
    IF Fault("ServeBeforeParse") /\ req.len = 32 THEN "accept" ELSE RequestRefusal(req)
  ELSE "drop"

\* The responder has a key to serve and authorization succeeded.
Serve(req) ==
  LET status == DispatchIncoming(req) IN
  [status |-> status,
   form |-> IF status # "accept" THEN
              IF Fault("RefusalCarriesKey") THEN "Classical" ELSE "Refusal"
            ELSE IF req.len = 32 THEN "Classical"
            ELSE IF Fault("DropCombinerHalf") THEN "HybridWeak" ELSE "Hybrid"]

\* Observe the service result of each independent request fixture.
VARIABLE served
Requests == {Good, Legacy(Good), Legacy(Bare), Bare} \cup Unsupported
\* Promise: a valid request succeeds; each refusal has the right reason and no key.
INV_RefusalCarriesNoKey ==
  /\ served[Good] = [status |-> "accept", form |-> "Hybrid"]
  /\ \A req \in {Legacy(Good), Legacy(Bare), Bare} :
       served[req] = [status |-> "hybridKeyRequired", form |-> "Refusal"]
  /\ \A req \in Unsupported :
       served[req] = [status |-> "unsupportedEnvelope", form |-> "Refusal"]

\* RequestKey::decapsulate validates the encapsulation before ReplyOpener::open.
\* Authentication is ideal: only matching context and fresh request key work.
OpenFrame(f) ==
  /\ (Fault("SkipEncVersion") \/ f.encVersion = VERSION)
  /\ (Fault("SkipEncSize") \/ f.encLen = ENCAPSULATION_SIZE)
  /\ (Fault("SkipEncValidation") \/ f.encValid)
  /\ (Fault("OpenIgnoresVersion") \/ f.blockVersion = VERSION)
  /\ (Fault("SkipBlockSize") \/ f.blockLen >= MIN_SEALED_SIZE)

\* Literal lengths are independent of the production size calculations.
Frame == [encVersion |-> 2, encLen |-> 1121, encValid |-> TRUE,
          blockVersion |-> 2, blockLen |-> 61]
BadFrames == {
  [Frame EXCEPT !.encVersion = 1],
  [Frame EXCEPT !.encLen = 1120],
  [Frame EXCEPT !.encLen = 1122],
  [Frame EXCEPT !.encValid = FALSE],
  [Frame EXCEPT !.blockVersion = 1],
  [Frame EXCEPT !.blockLen = 60]
}

VARIABLE opened
GoodFrames == {Frame, [Frame EXCEPT !.blockLen = 62]}
\* Promise: the opener accepts the floor and larger blocks but no malformed frame.
INV_AcceptedBlockVersion == opened = GoodFrames

\* Rust fetches twice; the external legacy requester only generates traffic.
Requesters == {"rust", "legacy"}
Responders == {"rust", "legacy", "rogue", "spoofed"}
RequestFor(r) ==
  IF r = "legacy" THEN Legacy(Bare)
  ELSE IF Fault("AdvertisesX25519") THEN Bare ELSE Good

\* A rogue can send a classical reply or claim another responder's name.
FormFor(resp, req) ==
  IF resp = "rust" THEN Serve(req).form
  ELSE IF resp = "legacy" THEN IF req.len = 32 THEN "Classical" ELSE "Refusal"
  ELSE IF resp = "rogue" THEN "Classical" ELSE "Hybrid"

\* Keep the destination, request key generation and actual and claimed senders.
MakeReply(r, n, resp) ==
  [to |-> r, round |-> n, form |-> FormFor(resp, RequestFor(r)),
   from |-> IF resp = "spoofed" THEN "rust" ELSE resp,
   sealer |-> IF resp = "spoofed" THEN "rogue" ELSE resp]

VARIABLES round, wire, accepted
vars == <<round, wire, accepted, served, opened>>

\* At most one accepted reply for the single block in this fetch.
TypeOK ==
  /\ Faults \subseteq FaultNames
  /\ round \in 0..2
  /\ wire \subseteq {MakeReply(r, n, p) : r \in Requesters, n \in 1..2, p \in Responders}
  /\ accepted \subseteq wire /\ Cardinality(accepted) <= 1
  /\ \A rep \in accepted : rep.to = "rust"

\* No Rust request is active yet.
Init ==
  /\ round = 0 /\ wire = {} /\ accepted = {}
  \* Run the independent frame probes once, before exploring reply order.
  /\ served = [req \in Requests |-> Serve(req)]
  /\ opened = {f \in GoodFrames \cup BadFrames : OpenFrame(f)}

\* A fresh fetch forgets local success but not recorded traffic.
Ask ==
  /\ round < 2
  /\ round' = round + 1
  /\ accepted' = {}
  /\ UNCHANGED wire

\* One reply per responder per request. Neither refusals nor later replies
\* overwrite a previous reply. Legacy traffic only exercises Rust service.
Answer(r, resp) ==
  /\ IF r = "rust" THEN round > 0 ELSE resp = "rust"
  /\ wire' = wire \cup {MakeReply(r, IF r = "rust" THEN round ELSE 1, resp)}
  /\ UNCHANGED <<round, accepted>>

\* Refusals do not end the stream. Only Rust's requester is under test.
Accept(rep) ==
  /\ rep.to = "rust" /\ accepted = {}
  /\ rep.form # "Refusal"
  /\ IF rep.form = "Classical" THEN Fault("AcceptsClassical") ELSE OpenFrame(Frame)
  /\ (Fault("DropContext") \/ rep.sealer = rep.from)
  \* Plant the replay only after a current reply and a refusal have arrived.
  /\ (rep.round = round \/
      (Fault("AcceptOldRound") /\ MakeReply("rust", round, "rust") \in wire
       /\ MakeReply("rust", round, "legacy") \in wire))
  /\ accepted' = {rep}
  /\ UNCHANGED <<round, wire>>

Exchange ==
  \/ Ask
  \/ \E r \in Requesters, resp \in Responders : Answer(r, resp)
  \/ \E rep \in wire : Accept(rep)
Next == Exchange /\ UNCHANGED <<served, opened>>
Spec == Init /\ [][Next]_vars

\* Promise: no Rust sealer exposes a key to a classical-only harvest, and
\* only a rogue sends a classical downgrade to a Rust requester.
INV_HarvestLearnsNoKeyOfThisLine ==
  \A rep \in wire : rep.form \in {"Classical", "HybridWeak"} =>
    /\ rep.sealer # "rust"
    /\ (rep.to = "rust" => rep.sealer = "rogue")

\* Promise: only hybrid replies supply the requested block.
INV_UsesOnlyHybrid == \A rep \in accepted : rep.form = "Hybrid"
\* Promise: the claimed responder sealed the accepted block.
INV_AcceptedContextBound == \A rep \in accepted : rep.sealer = rep.from
\* Promise: a recorded reply cannot supply a new fetch.
INV_AcceptedCurrentRound == \A rep \in accepted : rep.round = round
====
