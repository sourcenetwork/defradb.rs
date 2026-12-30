---- MODULE PincHybridIdentity ----
\* The story, in plain words.
\*
\* A pinc node starts from two separately stored 32-byte seeds and builds a
\* hybrid identity: an Ed25519 half and an ML-DSA-65 half. Neither seed is
\* derived from the other. Its public node id is a
\* 32-byte value; a hybrid id is written as `04.` followed by 64 lowercase
\* hex characters, while an older Ed25519 id is the bare 64 hex characters of
\* its public key. Valid P-256 (02.) and ML-DSA-65 (03.) ids are outside
\* this two-algorithm model, not rejected by pinc.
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
\* A thief may steal the stored Ed25519 seed and try to compute the ML-DSA-65
\* seed from it. That must never give the seed the node really uses.
\* Rust: identity.rs PincIdentity::from_seeds, hybrid_seed; seed.rs PeerSeeds,
\* load_or_generate_seeds.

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
  "NoLegacyBinding", "SkipKeyLength", "SkipSigLength", "LengthFirst",
  "SkipEdProof", "SkipHybridProof", "DropPrefix", "AllowUpper", "AllowShort",
  "RestartDrift", "ParseFirst", "SkipSender", "SkipPresence", "AllowBadTag",
  "DerivedSeed"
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
  ELSE IF node.alg = AlgHybrid THEN Text(IF Fault(Faults, "DropPrefix") THEN "" ELSE HYBRID_TAG, node.bytes)
  ELSE Text("invalid", node.bytes)

NodeFromText(text) ==
  IF (Fault(Faults, "AllowShort") \/ text.hex.characters = NODE_HEX_CHARS)
     /\ (Fault(Faults, "AllowUpper") \/ text.hex.lowercase) THEN
    IF text.prefix = "" THEN [alg |-> AlgEd25519, bytes |-> text.hex.value]
    ELSE IF text.prefix = HYBRID_TAG \/ Fault(Faults, "AllowBadTag") THEN [alg |-> AlgHybrid, bytes |-> text.hex.value]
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
  /\ (Fault(Faults, "SkipKeyLength") \/ key.len = PublicKeyLen(node.alg))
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
  /\ (Fault(Faults, "SkipKeyLength") \/ key.len = PublicKeyLen(alg))
  /\ (Fault(Faults, "SkipSigLength") \/ sig.len = SignatureLen(alg))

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
  ELSE IF Fault(faults, "LengthFirst") /\ ~VerifyLengths(node.alg, key, sig) THEN "invalidLength"
  ELSE IF ~BindingSkipped(faults, entry, node) /\ ~NodeMatches(node, key) THEN "nodeMismatch"
  ELSE IF ~VerifyLengths(node.alg, key, sig) THEN "invalidLength"
  ELSE IF HalfChecks(faults, node.alg, sig) THEN "ok"
  ELSE "invalidSignature"

LegacyNodeKey(node) == Key(ED_KEY_LEN, node.bytes)

SenderOutcome(faults, inp) ==
  IF Fault(faults, "ParseFirst") /\ NodeFromText(inp.peerText) = InvalidNode THEN "invalidPeerId"
  ELSE IF ~Fault(faults, "SkipSender") /\ inp.claimedText # inp.peerText THEN "senderMismatch"
  ELSE IF ~Fault(faults, "SkipPresence") /\ ~inp.sig.present THEN "missingSignature"
  ELSE LET node == NodeFromText(inp.peerText) IN
    IF node = InvalidNode THEN "invalidPeerId"
    ELSE IF ~NodeMatches(node, inp.key) THEN "nodeMismatch"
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
  ELSE IF node.alg = AlgEd25519 /\ (Fault(faults, "SkipEdProof") \/ inp.proofLen = ED_SIG_LEN) THEN
    VerifyNode(faults, "localLink", node, LegacyNodeKey(node), inp.sig)
  ELSE IF node.alg = AlgHybrid /\ (Fault(faults, "SkipHybridProof") \/ inp.proofLen = HYBRID_PROOF_LEN) THEN
    VerifyNode(faults, "localLink", node, inp.key, inp.sig)
  ELSE
    "invalidLength"

Outcome(faults, inp) ==
  IF inp.entry = "sender" THEN SenderOutcome(faults, inp)
  ELSE IF inp.entry = "origin" THEN OriginOutcome(faults, inp)
  ELSE LocalLinkOutcome(faults, inp)

\* Literal wire text is independent of NodeText and its formatting constants.
EdText == [prefix |-> "", hex |-> [characters |-> 64, lowercase |-> TRUE, value |-> "a"]]
HybridText == [prefix |-> "04.", hex |-> [characters |-> 64, lowercase |-> TRUE, value |-> "h-a"]]
BadTag == [HybridText EXCEPT !.prefix = "01."]
Short == [HybridText EXCEPT !.hex.characters = 63]
Upper == [HybridText EXCEPT !.hex.lowercase = FALSE]
Absent == Sig(AlgHybrid, 0, FALSE, FALSE, FALSE)

\* Expected results name the first failing check, before Rust maps errors
\* to the public transport error. No verifier computes these answers.
Input(entry, claimed, peer, key, sig, size, expected) ==
  [entry |-> entry, claimedText |-> claimed, peerText |-> peer, key |-> key,
   sig |-> sig, proofLen |-> size, expected |-> expected]
Sender(claimed, peer, key, sig, expected) ==
  Input("sender", claimed, peer, key, sig, 0, expected)
Origin(text, key, sig, expected) == Input("origin", text, text, key, sig, 0, expected)
Link(text, key, sig, size, expected) == Input("localLink", text, text, key, sig, size, expected)

\* Check overlapping failures as well as each isolated refusal.
Inputs == {
  Sender(EdText, EdText, EdAKey, EdOkSig, "ok"),
  Sender(EdText, EdText, EdAKey, EdBadSig, "invalidSignature"),
  Sender(EdText, HybridText, HybridAKey, HybridOkSig, "senderMismatch"),
  Sender(EdText, BadTag, NoKey, Absent, "senderMismatch"),
  Sender(BadTag, BadTag, NoKey, Absent, "missingSignature"),
  Sender(BadTag, BadTag, NoKey, HybridOkSig, "invalidPeerId"),
  Sender(HybridText, HybridText, NoKey, HybridOkSig, "nodeMismatch"),
  Sender(HybridText, HybridText, HybridAKey, HybridOkSig, "ok"),
  Sender(HybridText, HybridText, HybridAKey, HybridNoMlSig, "invalidSignature"),
  Sender(HybridText, HybridText, HybridShortKey, HybridOkSig, "nodeMismatch"),
  Sender(HybridText, HybridText, HybridAKey, HybridShortSig, "invalidLength"),
  Origin(EdText, NoKey, EdOkSig, "ok"),
  Origin(EdText, EdBKey, EdOkSig, "nodeMismatch"),
  Origin(HybridText, HybridAKey, HybridOkSig, "ok"),
  Origin(HybridText, NoKey, HybridOkSig, "missingPublicKey"),
  Origin(HybridText, HybridBKey, HybridOkSig, "nodeMismatch"),
  Origin(HybridText, HybridBKey, HybridShortSig, "nodeMismatch"),
  Origin(HybridText, HybridShortKey, HybridShortSig, "nodeMismatch"),
  Origin(HybridText, HybridAKey, HybridShortSig, "invalidLength"),
  Origin(HybridText, HybridAKey, HybridNoEdSig, "invalidSignature"),
  Origin(HybridText, HybridAKey, HybridNoMlSig, "invalidSignature"),
  Origin(BadTag, HybridAKey, HybridOkSig, "invalidPeerId"),
  Origin(Short, HybridAKey, HybridOkSig, "invalidPeerId"),
  Link(EdText, NoKey, EdOkSig, 64, "ok"),
  Link(EdText, NoKey, EdOkSig, 63, "invalidLength"),
  Link(HybridText, HybridAKey, HybridOkSig, 5357, "ok"),
  Link(HybridText, HybridAKey, HybridOkSig, 5356, "invalidLength"),
  Link(HybridText, HybridAKey, HybridOkSig, 64, "invalidLength")
}

\* Remember each first start, even if another seed is loaded in between.
\* A stored pair is <<Ed25519 seed, ML-DSA-65 seed>>. The two pairs share the
\* Ed25519 seed, so only the ML-DSA-65 seed can tell their identities apart.
Seeds == {<<1, 1>>, <<1, 2>>}
\* The other stored pair.
Other(s) == CHOOSE t \in Seeds : t # s
\* The value anyone who knows an Ed25519 seed can compute from it.
DerivedMlDsa(ed) == ed * 17 + 1
\* The identity keeps both stored halves; the fault derives the second one.
HybridIdentity(s) ==
  [edSeed |-> s[1],
   mlDsaSeed |-> IF Fault(Faults, "DerivedSeed") THEN DerivedMlDsa(s[1]) ELSE s[2]]
\* Stands for a pair the node has not started with yet.
Unseen == [edSeed |-> 0, mlDsaSeed |-> 0]
\* `guessed` holds the ML-DSA-65 seeds a thief computed from stolen Ed25519 seeds.
VARIABLES input, outcome, seed, identity, first, encoded, decoded, guessed
vars == <<input, outcome, seed, identity, first, encoded, decoded, guessed>>
TypeOK ==
  /\ Faults \subseteq FaultNames
  /\ input \in Inputs /\ seed \in Seeds
  /\ outcome \in {i.expected : i \in Inputs}
  /\ first \in [Seeds -> {HybridIdentity(s) : s \in Seeds} \cup {Unseen}]
  /\ guessed \subseteq {DerivedMlDsa(s[1]) : s \in Seeds}

\* Start with one observed identity; the other pair is unseen.
Init ==
  \* Observe both codec directions on independently specified inputs.
  /\ encoded = <<NodeText(EdANode), NodeText(HybridANode)>>
  /\ decoded = [t \in {EdText, HybridText, Upper, Short, BadTag} |-> NodeFromText(t)]
  /\ input \in Inputs
  /\ outcome = Outcome(Faults, input)
  /\ seed = <<1, 1>> /\ identity = HybridIdentity(<<1, 1>>)
  /\ first = [s \in Seeds |-> IF s = <<1, 1>> THEN identity ELSE Unseen]
  /\ guessed = {}

\* Only a restart can trigger the drift regression.
Start(s) ==
  /\ seed' = s
  /\ identity' = IF Fault(Faults, "RestartDrift") /\ first[s] # Unseen
                 THEN HybridIdentity(Other(s)) ELSE HybridIdentity(s)
  /\ first' = IF first[s] = Unseen THEN [first EXCEPT ![s] = identity'] ELSE first
  /\ UNCHANGED <<input, outcome, encoded, decoded, guessed>>
\* A thief takes the Ed25519 seed in use and computes what it can from it.
StealEdSeed ==
  /\ guessed' = guessed \cup {DerivedMlDsa(seed[1])}
  /\ UNCHANGED <<input, outcome, seed, identity, first, encoded, decoded>>
Next == (\E s \in Seeds : Start(s)) \/ StealEdSeed
Spec == Init /\ [][Next]_vars

\* Promise: every result matches the literal verdict, including error precedence.
INV_NoSingleHalfAuthentication == outcome = input.expected

\* Promise: each supported id has exactly its canonical spelling in both directions.
INV_NodeIdEncoding ==
  /\ encoded = <<EdText, HybridText>>
  /\ decoded[EdText] = EdANode /\ decoded[HybridText] = HybridANode
  /\ \A text \in {Upper, Short, BadTag} : decoded[text] = InvalidNode

\* Promise: a restart reproduces the identity observed on the first load.
INV_StableIdentity == identity = first[seed]

\* Promise: a stolen Ed25519 seed never gives the ML-DSA-65 seed in use.
INV_NoMlDsaFromStolenEdSeed == identity.mlDsaSeed \notin guessed

\* Promise: two started pairs that differ only in the ML-DSA-65 seed have
\* different identities.
INV_DifferentMlDsaChangesIdentity ==
  \A s, t \in Seeds :
    (s[2] # t[2] /\ first[s] # Unseen /\ first[t] # Unseen) => first[s] # first[t]
====
