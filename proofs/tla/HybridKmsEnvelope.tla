---- MODULE HybridKmsEnvelope ----
\* The story, in plain words.
\*
\* Two nodes ask for a document key: a node of this line ("rust") and an
\* older node ("legacy") that only knows the classical X25519 envelope.
\* Three nodes may answer: a node of this line, an older node, and a rogue
\* node that takes the X25519 half out of any X-Wing key it sees and wraps
\* the key to that half alone. Everything sent is visible on the wire, and a
\* harvester records it all. One day the harvester gets a quantum computer:
\* from then on it breaks every X25519-only protection it recorded.
\*
\* What the code does, guard by guard:
\* - G1: a node of this line answers only a request that advertises a
\*   version 2 X-Wing key, and refuses every other request with no key in the
\*   refusal: a bare X25519 key with `ML-KEM-768 key required`, anything else
\*   (the version 1 format included) with `X-Wing key envelope version 2
\*   required`, and a request on the previous `encryption` topic with the
\*   first (DefraKms::serve_request -> Recipient::parse ->
\*   ecies_envelope::request_refusal, crates/database/kms; and
\*   PubsubKeyTransport::dispatch_incoming, crates/database/p2p/src/kms/
\*   pubsub_transport.rs).
\* - G2: a node of this line advertises only its X-Wing key, never a bare
\*   X25519 key an older node could wrap to (RemoteKeys::fetch_batch ->
\*   RequestKey::public_key, crates/database/kms/src/remote.rs).
\* - G3: a node of this line refuses a reply whose encapsulation or sealed
\*   block is not version 2 X-Wing, a classical reply included
\*   (RequestKey::decapsulate and ReplyOpener::open,
\*   crates/foundation/crypto/src/encryption/hybrid_ecies.rs).
\* - G4: the keys of a hybrid reply come from both halves: X-Wing's combiner
\*   (hpke's XWingRejectNonContrib) and the transcript-bound key schedule
\*   (derive_keys, crates/foundation/crypto/src/encryption/hybrid_ecies.rs).
\*
\* The responder encapsulates once per reply; how many keys share one
\* encapsulation changes none of these guards, so the model has one reply per
\* request and responder.
\*
\* What must never happen:
\* - the harvester learns a key that a node of this line sent or asked for
\*   (INV_HarvestLearnsNoKeyOfThisLine);
\* - a node of this line uses a key that reached it in the classical
\*   envelope: that would be a silent downgrade (INV_UsesOnlyHybrid);
\* - a refusal carries a key (INV_RefusalCarriesNoKey).

EXTENDS FiniteSets

CONSTANTS
  \* G1 broken when TRUE: a node of this line also serves a classical request.
  ResponderServesClassical,
  \* G2 broken when TRUE: a node of this line also advertises a bare X25519 key.
  RequesterAdvertisesX25519,
  \* G3 broken when TRUE: a node of this line accepts a classical reply.
  RequesterAcceptsClassical,
  \* G4 broken when FALSE: a hybrid reply's keys come from the X25519 half alone.
  CombinerBindsBoth

\* The nodes that ask for a key.
Requesters == {"rust", "legacy"}

\* The nodes that may answer.
Responders == {"rust", "legacy", "rogue"}

\* How a reply carries the key: under both halves, under a hybrid exchange
\* whose keys came from the X25519 half alone, under X25519 only, or not at
\* all (a refusal).
Forms == {"Hybrid", "HybridWeak", "Classical", "Refusal"}

\* The keys a requester advertises. A node of this line advertises its X-Wing
\* key, and a bare X25519 key too only when G2 is broken; an older node
\* advertises a bare X25519 key.
Advertised(req) ==
  IF req = "rust"
  THEN IF RequesterAdvertisesX25519 THEN {"xwing", "x25519"} ELSE {"xwing"}
  ELSE {"x25519"}

\* The form a responder answers a request with.
\* - A node of this line seals to an X-Wing key when there is one (weakly when
\*   G4 is broken); otherwise it refuses, unless G1 is broken and there is an
\*   X25519 key to wrap to.
\* - An older node wraps to a bare X25519 key when there is one; an X-Wing key
\*   it cannot read, so it answers with an error and no key.
\* - The rogue node wraps to the X25519 half of whatever was advertised.
FormOf(resp, req) ==
  CASE resp = "rust" ->
         IF "xwing" \in Advertised(req)
         THEN IF CombinerBindsBoth THEN "Hybrid" ELSE "HybridWeak"
         ELSE IF ResponderServesClassical /\ "x25519" \in Advertised(req)
              THEN "Classical"
              ELSE "Refusal"
    [] resp = "legacy" ->
         IF "x25519" \in Advertised(req) THEN "Classical" ELSE "Refusal"
    [] resp = "rogue" -> "Classical"

\* A form the harvester can break once it has a quantum computer.
Breakable(form) == form \in {"Classical", "HybridWeak"}

\* A reply: who sent it, to whom, and in what form.
Reply(resp, req) == [from |-> resp, to |-> req, form |-> FormOf(resp, req)]

VARIABLES
  \* The requesters whose request is on the wire.
  asked,
  \* Every reply sent; the harvester records all of them.
  wire,
  \* Whether the harvester has its quantum computer yet.
  quantum,
  \* The replies whose key the harvester has learned.
  harvested,
  \* The replies a node of this line used the key of.
  accepted

vars == << asked, wire, quantum, harvested, accepted >>

\* Every variable holds a value of the right kind.
TypeOK ==
  /\ asked \subseteq Requesters
  /\ wire \subseteq { Reply(s, r) : s \in Responders, r \in Requesters }
  /\ quantum \in BOOLEAN
  /\ harvested \subseteq wire
  /\ accepted \subseteq wire

\* Nothing asked, nothing sent, no quantum computer yet.
Init ==
  /\ asked = {}
  /\ wire = {}
  /\ quantum = FALSE
  /\ harvested = {}
  /\ accepted = {}

\* A requester puts its request on the wire.
Ask(req) ==
  /\ req \notin asked
  /\ asked' = asked \cup {req}
  /\ UNCHANGED << wire, quantum, harvested, accepted >>

\* A responder answers a request it saw, in the form its code gives.
Answer(resp, req) ==
  /\ req \in asked
  /\ Reply(resp, req) \notin wire
  /\ wire' = wire \cup {Reply(resp, req)}
  /\ UNCHANGED << asked, quantum, harvested, accepted >>

\* The harvester gets its quantum computer.
GetQuantum ==
  /\ ~quantum
  /\ quantum' = TRUE
  /\ UNCHANGED << asked, wire, harvested, accepted >>

\* With a quantum computer the harvester breaks a recorded reply whose key
\* sits under X25519 alone.
Harvest(rep) ==
  /\ quantum
  /\ rep \in wire
  /\ Breakable(rep.form)
  /\ harvested' = harvested \cup {rep}
  /\ UNCHANGED << asked, wire, quantum, accepted >>

\* A node of this line uses the key of a reply to it: a hybrid one always,
\* a classical one only when G3 is broken. A refusal has no key to use.
Accept(rep) ==
  /\ rep \in wire
  /\ rep.to = "rust"
  /\ \/ rep.form \in {"Hybrid", "HybridWeak"}
     \/ RequesterAcceptsClassical /\ rep.form = "Classical"
  /\ accepted' = accepted \cup {rep}
  /\ UNCHANGED << asked, wire, quantum, harvested >>

\* Each step is one of the actions above.
Next ==
  \/ \E r \in Requesters : Ask(r)
  \/ \E s \in Responders, r \in Requesters : Answer(s, r)
  \/ GetQuantum
  \/ \E rep \in wire : Harvest(rep)
  \/ \E rep \in wire : Accept(rep)

\* The whole behaviour: start in Init, then take any steps.
Spec == Init /\ [][Next]_vars

\* Promise: the harvester never learns a key that a node of this line sent,
\* or that an honest node sent to a node of this line. (The rogue node gives
\* the key away by construction; what G3 protects there is the requester's
\* use of it, below.)
INV_HarvestLearnsNoKeyOfThisLine ==
  \A rep \in harvested :
    /\ rep.from # "rust"
    /\ (rep.to = "rust" => rep.from = "rogue")

\* Promise: a node of this line never uses a key that reached it in the
\* classical envelope.
INV_UsesOnlyHybrid ==
  \A rep \in accepted : rep.form # "Classical"

\* Promise: a node of this line answers a request without an X-Wing key with
\* a refusal, which carries no key.
INV_RefusalCarriesNoKey ==
  \A rep \in wire :
    (rep.from = "rust" /\ "xwing" \notin Advertised(rep.to)) => rep.form = "Refusal"

====
