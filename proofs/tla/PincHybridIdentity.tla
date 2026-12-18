---- MODULE PincHybridIdentity ----
\* The story, in plain words.
\*
\* A pinc node starts from one stored 32-byte peer seed and derives a hybrid
\* identity: an Ed25519 half and an ML-DSA-65 half. Its public node id is a
\* 32-byte value; a hybrid id is written as `04.` followed by 64 lowercase
\* hex characters, while an older Ed25519 id is the bare 64 hex characters of
\* its public key.
\*
\* A peer proves an origin with a public key and signatures for both halves.
\* The Rust rules this model follows are:
\* - `NodeId::matches` checks `from_public` and compares algorithm and bytes;
\*   a wrong key length is therefore a mismatch before `verify` runs;
\* - `verify_node` calls `matches` first, returning `NodeIdMismatch`, then
\*   calls `verify`, which checks exact key and signature lengths and, for a
\*   hybrid id, both the Ed25519 and ML-DSA-65 halves;
\* - `serve::verify_signed_sender` checks the sender id, signature presence,
\*   node parsing, binding and verification;
\* - `topics::verify_origin` supplies the node-id bytes as the key for a
\*   keyless legacy Ed25519 origin, requires a key for a hybrid origin, and
\*   delegates to `verify_node`;
\* - `local_link::proof::Handshake::check` accepts exactly a 64-byte legacy
\*   proof or a 5,357-byte hybrid proof (1,984-byte key then 3,373-byte
\*   signature), then delegates to `verify_node`.
\*
\* `Faults` selects concrete regressions for RED configurations. Acceptance is
\* computed by the modeled key, length, mismatch-first, and both-half checks,
\* not by free input booleans.
\*
\* The independent-ML-DSA-seed property for a stolen Ed25519 seed is the W1
\* follow-up tracked separately by #4443; this model binds the verification
\* path in the current code and leaves seed separation to that proof.

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS Faults

AlgEd25519 == 1
AlgHybrid == 4

ED_KEY_LEN == 32
ED_SIG_LEN == 64
HYBRID_KEY_LEN == 32 + 1952
HYBRID_SIG_LEN == 64 + 3309
HYBRID_PROOF_LEN == HYBRID_KEY_LEN + HYBRID_SIG_LEN
HYBRID_TAG == "04."
NODE_HEX_CHARS == 64

FaultNames == {
  "NoEd",
  "NoMlDsa",
  "NoKeyPresent",
  "NoKeyBinding",
  "NoLegacyBinding"
}

Fault(faults, name) == name \in faults

InvalidNode == [alg |-> 0, bytes |-> "invalid"]
NoKey == [len |-> 0, id |-> "none"]

PublicKeyLen(alg) ==
  IF alg = AlgEd25519 THEN ED_KEY_LEN
  ELSE IF alg = AlgHybrid THEN HYBRID_KEY_LEN
  ELSE 0

SignatureLen(alg) ==
  IF alg = AlgEd25519 THEN ED_SIG_LEN
  ELSE IF alg = AlgHybrid THEN HYBRID_SIG_LEN
  ELSE 0

\* The text representation pinc prints for a node id. A hybrid id always has
\* the `04.` tag and 64 lowercase hex characters; an Ed25519 id has no tag and
\* the same 64 hex characters.
Hex64(value) == [characters |-> NODE_HEX_CHARS, lowercase |-> TRUE, value |-> value]
Text(prefix, value) == [prefix |-> prefix, hex |-> Hex64(value)]
NodeText(node) ==
  IF node.alg = AlgEd25519 THEN Text("", node.bytes)
  ELSE IF node.alg = AlgHybrid THEN Text(HYBRID_TAG, node.bytes)
  ELSE Text("invalid", node.bytes)

NodeFromText(text) ==
  IF text.hex.characters = NODE_HEX_CHARS /\ text.hex.lowercase THEN
    IF text.prefix = "" THEN [alg |-> AlgEd25519, bytes |-> text.hex.value]
    ELSE IF text.prefix = HYBRID_TAG THEN [alg |-> AlgHybrid, bytes |-> text.hex.value]
    ELSE InvalidNode
  ELSE InvalidNode

\* Public keys are abstracted by their algorithm, exact byte length and a
\* stable identifier. The hash fold below stands for BLAKE3's 32-byte node-id
\* digest; collision resistance is a crypto boundary.
Key(len, id) == [len |-> len, id |-> id]
EdAKey == Key(ED_KEY_LEN, "a")
EdBKey == Key(ED_KEY_LEN, "b")
HybridAKey == Key(HYBRID_KEY_LEN, "a")
HybridBKey == Key(HYBRID_KEY_LEN, "b")
HybridShortKey == Key(HYBRID_KEY_LEN - 1, "a")
DummyHybridKey == Key(HYBRID_KEY_LEN, "dummy")

DerivedNodeBytes(alg, key) ==
  IF alg = AlgEd25519 THEN key.id
  ELSE IF alg = AlgHybrid THEN "h-" \o key.id
  ELSE "invalid"

EdANode == [alg |-> AlgEd25519, bytes |-> DerivedNodeBytes(AlgEd25519, EdAKey)]
EdBNode == [alg |-> AlgEd25519, bytes |-> DerivedNodeBytes(AlgEd25519, EdBKey)]
HybridANode == [alg |-> AlgHybrid, bytes |-> DerivedNodeBytes(AlgHybrid, HybridAKey)]
HybridBNode == [alg |-> AlgHybrid, bytes |-> DerivedNodeBytes(AlgHybrid, HybridBKey)]

\* NodeId::matches: exact length, algorithm and digest equality.
NodeMatches(node, key) ==
  /\ node # InvalidNode
  /\ key # NoKey
  /\ key.len = PublicKeyLen(node.alg)
  /\ node.bytes = DerivedNodeBytes(node.alg, key)

\* A signature carries its exact length and the outcome of each hash-based
\* signature half. The cryptographic verification itself is a boundary.
Sig(alg, len, present, edValid, mlValid) ==
  [alg |-> alg, len |-> len, present |-> present,
   edValid |-> edValid, mlValid |-> mlValid]

EdOkSig == Sig(AlgEd25519, ED_SIG_LEN, TRUE, TRUE, FALSE)
EdBadSig == Sig(AlgEd25519, ED_SIG_LEN, TRUE, FALSE, FALSE)
HybridOkSig == Sig(AlgHybrid, HYBRID_SIG_LEN, TRUE, TRUE, TRUE)
HybridNoEdSig == Sig(AlgHybrid, HYBRID_SIG_LEN, TRUE, FALSE, TRUE)
HybridNoMlSig == Sig(AlgHybrid, HYBRID_SIG_LEN, TRUE, TRUE, FALSE)
HybridShortSig == Sig(AlgHybrid, HYBRID_SIG_LEN - 1, TRUE, TRUE, TRUE)

VerifyLengths(alg, key, sig) ==
  /\ key # NoKey
  /\ sig.present
  /\ key.len = PublicKeyLen(alg)
  /\ sig.len = SignatureLen(alg)

HalfChecks(faults, alg, sig) ==
  IF alg = AlgEd25519 THEN
    Fault(faults, "NoEd") \/ sig.edValid
  ELSE IF alg = AlgHybrid THEN
    (Fault(faults, "NoEd") \/ sig.edValid)
    /\ (Fault(faults, "NoMlDsa") \/ sig.mlValid)
  ELSE
    FALSE

\* pinc_crypto::identity::verify, after the length checks and excluding the
\* hybrid digest split (the half outcomes are inputs to the crypto boundary).
VerifyAlgorithm(faults, alg, key, sig) ==
  IF ~VerifyLengths(alg, key, sig) THEN "invalidLength"
  ELSE IF HalfChecks(faults, alg, sig) THEN "ok"
  ELSE "invalidSignature"

BindingSkipped(faults, entry, node) ==
  \/ Fault(faults, "NoKeyBinding") /\ node.alg = AlgHybrid
  \/ Fault(faults, "NoLegacyBinding") /\ node.alg = AlgEd25519 /\ entry = "origin"

\* pinc_crypto::identity::verify_node: NodeId::matches runs before `verify`,
\* so a key that names another node returns NodeIdMismatch even when the
\* signature also has the wrong length.
VerifyNode(faults, entry, node, key, sig) ==
  IF node = InvalidNode THEN "invalidPeerId"
  ELSE IF key = NoKey THEN "missingPublicKey"
  ELSE IF ~BindingSkipped(faults, entry, node) /\ ~NodeMatches(node, key) THEN "nodeMismatch"
  ELSE IF ~VerifyLengths(node.alg, key, sig) THEN "invalidLength"
  ELSE IF HalfChecks(faults, node.alg, sig) THEN "ok"
  ELSE "invalidSignature"

LegacyNodeKey(node) == Key(ED_KEY_LEN, node.bytes)

SenderOutcome(faults, inp) ==
  LET node == NodeFromText(inp.peerText) IN
  IF node = InvalidNode THEN "invalidPeerId"
  ELSE IF ~inp.senderMatches THEN "senderMismatch"
  ELSE IF ~inp.sig.present THEN "missingSignature"
  ELSE VerifyNode(faults, "sender", node, inp.key, inp.sig)

OriginOutcome(faults, inp) ==
  LET node == NodeFromText(inp.claimedText) IN
  IF node = InvalidNode THEN "invalidPeerId"
  ELSE IF inp.key = NoKey THEN
    IF node.alg = AlgEd25519 THEN
      VerifyNode(faults, "origin", node, LegacyNodeKey(node), inp.sig)
    ELSE IF Fault(faults, "NoKeyPresent") THEN
      VerifyAlgorithm(faults, node.alg, DummyHybridKey, inp.sig)
    ELSE
      "missingPublicKey"
  ELSE
    VerifyNode(faults, "origin", node, inp.key, inp.sig)

LocalLinkOutcome(faults, inp) ==
  LET node == NodeFromText(inp.claimedText) IN
  IF node = InvalidNode THEN "invalidPeerId"
  ELSE IF node.alg = AlgEd25519 /\ inp.proofLen = ED_SIG_LEN THEN
    VerifyNode(faults, "localLink", node, LegacyNodeKey(node), inp.sig)
  ELSE IF node.alg = AlgHybrid /\ inp.proofLen = HYBRID_PROOF_LEN THEN
    VerifyNode(faults, "localLink", node, inp.key, inp.sig)
  ELSE
    "invalidLength"

Outcome(faults, inp) ==
  IF inp.entry = "sender" THEN SenderOutcome(faults, inp)
  ELSE IF inp.entry = "origin" THEN OriginOutcome(faults, inp)
  ELSE LocalLinkOutcome(faults, inp)

Input(entry, senderMatches, claimedText, peerText, key, sig, proofLen) ==
  [entry |-> entry,
   senderMatches |-> senderMatches,
   claimedText |-> claimedText,
   peerText |-> peerText,
   key |-> key,
   sig |-> sig,
   proofLen |-> proofLen]

BadTagText == Text("01.", DerivedNodeBytes(AlgHybrid, HybridAKey))
ShortHybridText ==
  [prefix |-> HYBRID_TAG,
   hex |-> [characters |-> NODE_HEX_CHARS - 1, lowercase |-> TRUE,
            value |-> DerivedNodeBytes(AlgHybrid, HybridAKey)]]

\* Representative concrete cases: valid and invalid signatures, wrong key
\* lengths, missing keys, mismatched keys, wrong sender, invalid text, and
\* shortened local-link proofs. The operators above decide every outcome.
Inputs == {
  Input("sender", TRUE, NodeText(EdANode), NodeText(EdANode), EdAKey, EdOkSig, 0),
  Input("sender", TRUE, NodeText(EdANode), NodeText(EdANode), EdAKey, EdBadSig, 0),
  Input("sender", FALSE, NodeText(EdANode), NodeText(EdANode), EdAKey, EdOkSig, 0),
  Input("sender", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridOkSig, 0),
  Input("sender", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridNoMlSig, 0),
  Input("sender", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridShortKey, HybridShortSig, 0),
  Input("sender", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridShortSig, 0),
  Input("origin", TRUE, NodeText(EdANode), NodeText(EdANode), NoKey, EdOkSig, 0),
  Input("origin", TRUE, NodeText(EdANode), NodeText(EdANode), EdBKey, EdOkSig, 0),
  Input("origin", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridOkSig, 0),
  Input("origin", TRUE, NodeText(HybridANode), NodeText(HybridANode), NoKey, HybridOkSig, 0),
  Input("origin", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridBKey, HybridOkSig, 0),
  Input("origin", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridNoEdSig, 0),
  Input("origin", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridNoMlSig, 0),
  Input("origin", TRUE, BadTagText, Text("", "a"), HybridAKey, HybridOkSig, 0),
  Input("origin", TRUE, ShortHybridText, Text("", "a"), HybridAKey, HybridOkSig, 0),
  Input("localLink", TRUE, NodeText(EdANode), NodeText(EdANode), NoKey, EdOkSig, ED_SIG_LEN),
  Input("localLink", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridOkSig, HYBRID_PROOF_LEN),
  Input("localLink", TRUE, NodeText(HybridANode), NodeText(HybridANode), HybridAKey, HybridOkSig, ED_SIG_LEN)
}

DefaultInput == Input("sender", TRUE, NodeText(EdANode), NodeText(EdANode), EdAKey, EdOkSig, 0)

Seeds == {1, 2}

\* The current production migration is deterministic from one stored seed.
\* The second half's SHA-256 domain separation is abstracted as a deterministic
\* token; #4443 replaces this with two independently stored seeds.
HybridIdentity(seed) == [edSeed |-> seed, mlDsaSeed |-> seed * 17 + 1]

VARIABLES
  input,          \* the current proof input
  outcome,        \* the modeled verifier result
  started,        \* whether an identity has been loaded
  seed,           \* the stored seed the identity came from
  identity,       \* the derived identity
  seedsSeen       \* every stored seed this run has loaded

vars == <<input, outcome, started, seed, identity, seedsSeen>>

TypeOK ==
  /\ Faults \subseteq FaultNames
  /\ input \in Inputs
  /\ outcome \in {"none", "ok", "nodeMismatch", "missingPublicKey", "missingSignature",
                  "invalidLength", "invalidSignature", "invalidPeerId",
                  "senderMismatch"}
  /\ started \in BOOLEAN
  /\ seed \in Seeds
  /\ seedsSeen \subseteq Seeds

Init ==
  /\ input = DefaultInput
  /\ outcome = "none"
  /\ started = FALSE
  /\ seed = 1
  /\ identity = HybridIdentity(1)
  /\ seedsSeen = {}

Check(i) ==
  /\ i \in Inputs
  /\ input' = i
  /\ outcome' = Outcome(Faults, i)
  /\ UNCHANGED <<started, seed, identity, seedsSeen>>

Start(s) ==
  /\ s \in Seeds
  /\ started' = TRUE
  /\ seed' = s
  /\ identity' = HybridIdentity(s)
  /\ seedsSeen' = seedsSeen \cup {s}
  /\ UNCHANGED <<input, outcome>>

Next ==
  \/ \E i \in Inputs : Check(i)
  \/ \E s \in Seeds : Start(s)

Spec == Init /\ [][Next]_vars

BoundKey(inp) ==
  LET node == NodeFromText(inp.claimedText) IN
  IF node = InvalidNode THEN NoKey
  ELSE IF inp.key # NoKey THEN inp.key
  ELSE IF (inp.entry = "origin" \/ inp.entry = "localLink") /\ node.alg = AlgEd25519 THEN
    LegacyNodeKey(node)
  ELSE
    NoKey

\* Promise: no accepted proof escapes the production verifier. The production
\* operator checks NodeId::matches first, exact key and signature lengths, the
\* Ed25519 half and (for a hybrid id) both halves, plus the entry's own sender
\* or exact-length proof checks. Every RED mutation accepts a case that the
\* unmutated production verifier refuses.
INV_NoSingleHalfAuthentication ==
  outcome = "ok" =>
    LET node == NodeFromText(input.claimedText) IN
    LET key == BoundKey(input) IN
    /\ Outcome({}, input) = "ok"
    /\ node # InvalidNode
    /\ key # NoKey
    /\ input.sig.present
    /\ NodeMatches(node, key)
    /\ VerifyLengths(node.alg, key, input.sig)
    /\ (node.alg = AlgEd25519 => input.sig.edValid)
    /\ (node.alg = AlgHybrid => input.sig.edValid /\ input.sig.mlValid)
    /\ (input.entry = "sender" => input.senderMatches)
    /\ (input.entry = "localLink" =>
          (node.alg = AlgEd25519 => input.proofLen = ED_SIG_LEN)
          /\ (node.alg = AlgHybrid => input.proofLen = HYBRID_PROOF_LEN))

\* Promise: a parsed hybrid node id is exactly `04.` plus 64 lowercase hex
\* characters, and a parsed legacy id is 64 lowercase hex characters without a
\* tag; encoding a parsed id reproduces its canonical text.
INV_NodeIdEncoding ==
  \A i \in Inputs :
    LET node == NodeFromText(i.claimedText) IN
    node # InvalidNode =>
      /\ i.claimedText = NodeText(node)
      /\ i.claimedText.hex.characters = NODE_HEX_CHARS
      /\ i.claimedText.hex.lowercase
      /\ (node.alg = AlgHybrid => i.claimedText.prefix = HYBRID_TAG)
      /\ (node.alg = AlgEd25519 => i.claimedText.prefix = "")

\* Promise: loading the same stored seed always reports the same deterministic
\* hybrid identity, and the reported identity is the one that seed names.
INV_StableIdentity == started => identity = HybridIdentity(seed)

====
