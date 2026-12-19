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
\* Each requester gets a fresh key per round. A stolen key can open replies
\* from the round it belonged to, never a later round. Replies stay on the
\* wire so replay after rotation is reachable.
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
  "LegacyTopicRequest",
  "ServeBeforeParse",
  "RefusalCarriesKey",
  "LegacyTopicServes",
  "AdvertisesX25519",
  "AcceptsClassical",
  "DropCombinerHalf",
  "DropContext",
  "OpenIgnoresVersion",
  "AcceptOldRound"
}

Fault(name) == name \in Faults

Requesters == {"rust", "legacy"}
Responders == {"rust", "legacy", "rogue", "spoofed"}
Forms == {"Hybrid", "HybridWeak", "Classical", "Refusal"}

VARIABLES
  round,          \* the current requester key round
  asked,          \* a request for the current round is on the wire
  answered,       \* a reply exists, possibly from an earlier round
  reply,          \* one reply per requester, kept across rotation for replay
  harvested,      \* the harvester learned the reply's key under quantum
  accepted,       \* a node of this line used the reply's key
  stolen,         \* the requester's previous-round key was stolen and it rotated
  stolenOpened,   \* the harvester opened an old reply with that stolen key
  quantum         \* the harvester has a quantum computer

\* The request a requester puts on the wire. A node of this line advertises
\* its versioned X-Wing key; the legacy peer advertises a bare X25519 key.
RequestFor(r) ==
  IF r = "rust" THEN
    [to |-> r,
     round |-> round[r],
     topic |-> IF Fault("LegacyTopicRequest") THEN "encryption" ELSE "encryption/v1",
     keyVersion |-> IF Fault("AdvertisesX25519") THEN 0 ELSE VERSION,
     keyLen |-> IF Fault("AdvertisesX25519") THEN 32 ELSE PUBLIC_KEY_SIZE,
     keyValid |-> ~Fault("AdvertisesX25519")]
  ELSE
    [to |-> r,
     round |-> round[r],
     topic |-> "encryption",
     keyVersion |-> 0,
     keyLen |-> 32,
     keyValid |-> FALSE]

\* Recipient::parse, after `versioned(bytes, PUBLIC_KEY_SIZE)`.
RecipientAccepts(version, len, valid) ==
  version = VERSION /\ len = PUBLIC_KEY_SIZE /\ valid

\* DefraKms::serve_request's refusal mapping after Recipient::parse.
RequestRefusal(version, len, valid) ==
  IF len = 32 THEN "hybridKeyRequired"
  ELSE IF RecipientAccepts(version, len, valid) THEN "accept"
  ELSE "unsupportedEnvelope"

\* PubsubKeyTransport::dispatch_incoming's request-topic branches.
DispatchIncoming(topic, version, len, valid) ==
  IF topic = "encryption" THEN "hybridKeyRequired"
  ELSE IF topic = "encryption/v1" THEN RequestRefusal(version, len, valid)
  ELSE "drop"

DispatchRequest(req) ==
  DispatchIncoming(req.topic, req.keyVersion, req.keyLen, req.keyValid)

\* The wire source and the context used by derive_keys. Honest responders use
\* their own peer id for both. The spoofed responder claims to be the rust peer
\* while sealing under the rogue context.
FromFor(resp) == IF resp = "spoofed" THEN "rust" ELSE resp
SealerFor(resp) == IF resp = "spoofed" THEN "rogue" ELSE resp

FormFor(resp, req) ==
  IF resp = "rust" THEN
    IF Fault("ServeBeforeParse") THEN
      IF req.keyLen = 32 THEN "Classical" ELSE "Hybrid"
    ELSE IF DispatchRequest(req) = "accept" THEN
      IF Fault("DropCombinerHalf") THEN "HybridWeak" ELSE "Hybrid"
    ELSE IF Fault("RefusalCarriesKey") THEN "Classical"
    ELSE IF Fault("LegacyTopicServes") /\ req.topic = "encryption" THEN "Hybrid"
    ELSE "Refusal"
  ELSE IF resp = "legacy" THEN
    IF req.keyLen = 32 THEN "Classical" ELSE "Refusal"
  ELSE IF resp = "rogue" THEN
    "Classical"
  ELSE
    "Hybrid"

\* A reply carries the fields of the request it answers so the receiver can
\* run the same entry checks, plus the encapsulation and sealed-block shape.
MakeReply(r, resp) ==
  LET req == RequestFor(r)
      form == FormFor(resp, req)
      hybrid == form \in {"Hybrid", "HybridWeak"}
  IN [from |-> FromFor(resp),
      sealer |-> SealerFor(resp),
      to |-> r,
      round |-> round[r],
      topic |-> req.topic,
      keyVersion |-> req.keyVersion,
      keyLen |-> req.keyLen,
      keyValid |-> req.keyValid,
      form |-> form,
      encVersion |-> IF hybrid THEN VERSION ELSE 0,
      encLen |-> IF hybrid THEN ENCAPSULATION_SIZE ELSE 32,
      encValid |-> hybrid,
      blockVersion |-> IF Fault("OpenIgnoresVersion") THEN 1 ELSE VERSION,
      blockLen |-> MIN_SEALED_SIZE]

NoReply(r) ==
  [from |-> "none",
   sealer |-> "none",
   to |-> r,
   round |-> 1,
   topic |-> "encryption/v1",
   keyVersion |-> 0,
   keyLen |-> 0,
   keyValid |-> FALSE,
   form |-> "Refusal",
   encVersion |-> 0,
   encLen |-> 0,
   encValid |-> FALSE,
   blockVersion |-> 0,
   blockLen |-> 0]

Replies == [
  from : {"none", "rust", "legacy", "rogue"},
  sealer : {"none", "rust", "legacy", "rogue"},
  to : Requesters,
  round : 1..2,
  topic : {"encryption", "encryption/v1"},
  keyVersion : {0, VERSION},
  keyLen : {0, 32, PUBLIC_KEY_SIZE},
  keyValid : BOOLEAN,
  form : Forms,
  encVersion : {0, VERSION},
  encLen : {0, 32, ENCAPSULATION_SIZE},
  encValid : BOOLEAN,
  blockVersion : {0, 1, VERSION},
  blockLen : {0, MIN_SEALED_SIZE}
]

vars == <<round, asked, answered, reply, harvested, accepted, stolen,
          stolenOpened, quantum>>

TypeOK ==
  /\ Faults \subseteq FaultNames
  /\ round \in [Requesters -> 1..2]
  /\ asked \in [Requesters -> BOOLEAN]
  /\ answered \in [Requesters -> BOOLEAN]
  /\ reply \in [Requesters -> Replies]
  /\ harvested \in [Requesters -> BOOLEAN]
  /\ accepted \in [Requesters -> BOOLEAN]
  /\ stolen \in [Requesters -> BOOLEAN]
  /\ stolenOpened \in [Requesters -> BOOLEAN]
  /\ quantum \in BOOLEAN

Init ==
  /\ round = [r \in Requesters |-> 1]
  /\ asked = [r \in Requesters |-> FALSE]
  /\ answered = [r \in Requesters |-> FALSE]
  /\ reply = [r \in Requesters |-> NoReply(r)]
  /\ harvested = [r \in Requesters |-> FALSE]
  /\ accepted = [r \in Requesters |-> FALSE]
  /\ stolen = [r \in Requesters |-> FALSE]
  /\ stolenOpened = [r \in Requesters |-> FALSE]
  /\ quantum = FALSE

Ask(r) ==
  /\ ~asked[r]
  /\ asked' = [asked EXCEPT ![r] = TRUE]
  /\ UNCHANGED <<round, answered, reply, harvested, accepted, stolen,
                 stolenOpened, quantum>>

Answer(r, resp) ==
  /\ asked[r]
  /\ ~answered[r] \/ reply[r].round # round[r]
  /\ asked' = [asked EXCEPT ![r] = FALSE]
  /\ answered' = [answered EXCEPT ![r] = TRUE]
  /\ reply' = [reply EXCEPT ![r] = MakeReply(r, resp)]
  /\ harvested' = [harvested EXCEPT ![r] = FALSE]
  /\ accepted' = [accepted EXCEPT ![r] = FALSE]
  /\ stolenOpened' = [stolenOpened EXCEPT ![r] = FALSE]
  /\ UNCHANGED <<round, stolen, quantum>>

Rotate(r) ==
  /\ round[r] = 1
  /\ ~stolen[r]
  /\ round' = [round EXCEPT ![r] = 2]
  /\ asked' = [asked EXCEPT ![r] = FALSE]
  /\ accepted' = [accepted EXCEPT ![r] = FALSE]
  /\ UNCHANGED <<answered, reply, harvested, stolen, stolenOpened, quantum>>

\* A stolen request key is confined to the round it came from by rotating.
StealAndRotate(r) ==
  /\ round[r] = 1
  /\ ~stolen[r]
  /\ round' = [round EXCEPT ![r] = 2]
  /\ asked' = [asked EXCEPT ![r] = FALSE]
  /\ accepted' = [accepted EXCEPT ![r] = FALSE]
  /\ stolen' = [stolen EXCEPT ![r] = TRUE]
  /\ UNCHANGED <<answered, reply, harvested, stolenOpened, quantum>>

OpenWithStolen(r) ==
  /\ stolen[r]
  /\ answered[r]
  /\ reply[r].round < round[r]
  /\ stolenOpened' = [stolenOpened EXCEPT ![r] = TRUE]
  /\ UNCHANGED <<round, asked, answered, reply, harvested, accepted,
                 stolen, quantum>>

GetQuantum ==
  /\ ~quantum
  /\ quantum' = TRUE
  /\ UNCHANGED <<round, asked, answered, reply, harvested, accepted,
                 stolen, stolenOpened>>

Harvest(r) ==
  /\ quantum
  /\ answered[r]
  /\ reply[r].form \in {"Classical", "HybridWeak"}
  /\ harvested' = [harvested EXCEPT ![r] = TRUE]
  /\ UNCHANGED <<round, asked, answered, reply, accepted, stolen,
                 stolenOpened, quantum>>

\* RequestKey::decapsulate followed by ReplyOpener::open. Keys bind the
\* requester key, encapsulation and responder peer-id context in derive_keys;
\* a different context produces different keys, so opening fails before the
\* block can be accepted. The Fault("DropContext") mutant drops that input.
OpenReply(r) ==
  LET rep == reply[r] IN
  /\ answered[r]
  /\ rep.form # "Refusal"
  /\ (Fault("AcceptsClassical") \/ rep.form # "Classical")
  /\ (Fault("AcceptsClassical") \/ (rep.encVersion = VERSION
      /\ rep.encLen = ENCAPSULATION_SIZE /\ rep.encValid))
  /\ (Fault("OpenIgnoresVersion") \/ rep.blockVersion = VERSION)
  /\ rep.blockLen >= MIN_SEALED_SIZE
  /\ (Fault("DropContext") \/ rep.sealer = rep.from)

Accept(r) ==
  /\ OpenReply(r)
  /\ (reply[r].round = round[r] \/ Fault("AcceptOldRound"))
  /\ accepted' = [accepted EXCEPT ![r] = TRUE]
  /\ UNCHANGED <<round, asked, answered, reply, harvested, stolen,
                 stolenOpened, quantum>>

Next ==
  \/ \E r \in Requesters : Ask(r)
  \/ \E r \in Requesters, resp \in Responders : Answer(r, resp)
  \/ \E r \in Requesters : Rotate(r)
  \/ \E r \in Requesters : StealAndRotate(r)
  \/ \E r \in Requesters : OpenWithStolen(r)
  \/ GetQuantum
  \/ \E r \in Requesters : Harvest(r)
  \/ \E r \in Requesters : Accept(r)

Spec == Init /\ [][Next]_vars

\* Promise: a reply from an honest responder of this line is never broken by
\* the quantum harvester, and a node of this line asks for a key only from a
\* rogue peer's classical downgrade after advertising the hybrid key itself.
INV_HarvestLearnsNoKeyOfThisLine ==
  \A r \in Requesters :
    harvested[r] =>
      /\ reply[r].from # "rust"
      /\ (r = "rust" => reply[r].from = "rogue")

\* Promise: a node of this line never uses a key from a classical reply.
INV_UsesOnlyHybrid ==
  \A r \in Requesters : accepted[r] => reply[r].form # "Classical"

\* Promise: the rust responder refuses every request that the production
\* dispatch refuses; a refusal carries no key block.
INV_RefusalCarriesNoKey ==
  \A r \in Requesters :
    (answered[r] /\ reply[r].from = "rust" /\ reply[r].sealer = "rust"
     /\ DispatchIncoming(reply[r].topic, reply[r].keyVersion,
                         reply[r].keyLen, reply[r].keyValid) # "accept")
    => reply[r].form = "Refusal"

\* Promise: a reply used in the current round is bound to its claimed sender
\* through the decapsulation context and carries the version 2 block.
INV_AcceptedContextBound ==
  \A r \in Requesters : accepted[r] => reply[r].sealer = reply[r].from

INV_AcceptedBlockVersion ==
  \A r \in Requesters : accepted[r] => reply[r].blockVersion = VERSION

\* Promise: a reply from an earlier key round cannot be accepted after the
\* requester rotated to a fresh key.
INV_AcceptedCurrentRound ==
  \A r \in Requesters : accepted[r] => reply[r].round = round[r]

\* Promise: opening with a stolen request key reaches only the round whose key
\* was stolen, never the replacement key created by rotation.
INV_StolenKeyOnlyOldRounds ==
  \A r \in Requesters :
    stolenOpened[r] => stolen[r] /\ reply[r].round < round[r]

====
