---- MODULE AuthKeyReference ----
\* The story, in plain words.
\*
\* A caller presents a signed JWT to a node. An older token carries the full
\* public key in `sub` and its DID in `iss`. A current ML-DSA-65 token carries
\* only a short key reference in its protected header (`ver: 2`, `kid`) and
\* omits `sub` and `iss`.
\*
\* The receiver checks one guard at a time: the header algorithm names the
\* claimed key type; a key-reference header has version 2; the reference is
\* one of the node's configured keys; the resolved key has the claimed type
\* and hashes back to the reference; the token uses no full-key identity
\* claims; and the signature verifies with the resolved key (with `iss` equal
\* to the key's DID for a legacy token).
\*
\* Rust: identity/src/token/mod.rs from_token_with_resolver; token/decoding.rs
\* parse_header; key_resolver.rs ConfiguredKeys::resolve, key_reference;
\* defra-core/src/signing/identity_store.rs find_configured_public_key.
\*
\* `Mode` keeps every guard in "Green"; each other value plants one defect:
\*  - "Unknown" accepts a reference no configured identity has;
\*  - "KeyType" omits the resolved-key-type check;
\*  - "Binding" omits the reference recheck and lets the signer key win;
\*  - "Signature" omits signature verification;
\*  - "CompactClaims" accepts a key-reference token that still embeds identity
\*    claims;
\*  - "Version" accepts an unsupported key-reference format version;
\*  - "Algorithm" omits the header-algorithm/key-type binding;
\*  - "LegacyIssuer" omits the legacy issuer/DID binding.
EXTENDS Naturals, FiniteSets

CONSTANT
  Mode,
  RefA,
  RefB,
  RefEd,
  RefUnknown,
  DidA,
  DidB,
  DidEd,
  DidUnknown

KeyA == "keyA"
KeyB == "keyB"
KeyEd == "keyEd"
KeyUnknown == "keyUnknown"
Keys == {KeyA, KeyB, KeyEd, KeyUnknown}
ConfiguredRefs == {RefA, RefB, RefEd}

KeyType(k) ==
  CASE k = KeyEd -> "ed25519"
    [] k \in {KeyA, KeyB, KeyUnknown} -> "ML-DSA-65"
    [] OTHER -> "none"

Reference(k) ==
  CASE k = KeyA -> RefA
    [] k = KeyB -> RefB
    [] k = KeyEd -> RefEd
    [] k = KeyUnknown -> RefUnknown
    [] OTHER -> "none"

Did(k) ==
  CASE k = KeyA -> DidA
    [] k = KeyB -> DidB
    [] k = KeyEd -> DidEd
    [] k = KeyUnknown -> DidUnknown
    [] OTHER -> "none"

\* The resolver can return only a configured key. KeyUnknown models a key
\* whose bytes and type match an unconfigured reference.
Resolve(ref) ==
  CASE ref = RefA -> KeyA
    [] ref = RefB -> KeyB
    [] ref = RefEd -> KeyEd
    [] OTHER -> "none"

ExpectedAlg(keyType) ==
  IF keyType = "ML-DSA-65" THEN "ML-DSA-65" ELSE "EdDSA"

KeyRefToken(signer, kid, keyType, alg, version, omitted) ==
  [format |-> "keyRef",
   version |-> version,
   alg |-> alg,
   key_type |-> keyType,
   kid |-> kid,
   omitted |-> omitted,
   subject |-> "none",
   issuer |-> "none",
   signer |-> signer]

LegacyToken(signer, subject, issuer) ==
  [format |-> "legacy",
   \* A legacy header carries no `ver` field at all; 0 stands for that absence.
   version |-> 0,
   alg |-> ExpectedAlg(KeyType(subject)),
   key_type |-> KeyType(subject),
   kid |-> RefUnknown,
   omitted |-> FALSE,
   subject |-> subject,
   issuer |-> issuer,
   signer |-> signer]

\* Every shape of token the receiver can meet, including each mutation's
\* witness. The set stays fixed across the run.
Tokens == {
  KeyRefToken(KeyA, RefA, "ML-DSA-65", "ML-DSA-65", 2, TRUE),
  KeyRefToken(KeyUnknown, RefUnknown, "ML-DSA-65", "ML-DSA-65", 2, TRUE),
  KeyRefToken(KeyB, RefA, "ML-DSA-65", "ML-DSA-65", 2, TRUE),
  KeyRefToken(KeyEd, RefEd, "ML-DSA-65", "ML-DSA-65", 2, TRUE),
  KeyRefToken(KeyA, RefA, "ML-DSA-65", "ML-DSA-65", 2, FALSE),
  KeyRefToken(KeyA, RefA, "ML-DSA-65", "ML-DSA-65", 3, TRUE),
  \* `ver: 1` is no wire form either: legacy tokens omit `ver`.
  KeyRefToken(KeyA, RefA, "ML-DSA-65", "ML-DSA-65", 1, TRUE),
  KeyRefToken(KeyA, RefA, "ML-DSA-65", "EdDSA", 2, TRUE),
  LegacyToken(KeyA, KeyA, DidA),
  LegacyToken(KeyA, KeyA, DidB),
  LegacyToken(KeyA, KeyB, DidA)
}

VARIABLES
  token,
  stage,
  resolved,
  decision

vars == <<token, stage, resolved, decision>>

TypeOK ==
  /\ token \in Tokens
  /\ stage \in {"header", "resolve", "verify", "done"}
  /\ resolved \in Keys \cup {"none"}
  /\ decision \in {"pending", "accepted", "refused"}

Init ==
  /\ token \in Tokens
  /\ stage = "header"
  /\ resolved = "none"
  /\ decision = "pending"

HeaderOk(tok) ==
  /\ Mode = "Algorithm" \/ tok.alg = ExpectedAlg(tok.key_type)
  /\ tok.format = "legacy" \/ Mode = "Version" \/ tok.version = 2

HeaderStep ==
  /\ stage' = IF HeaderOk(token) THEN "resolve" ELSE "done"
  /\ decision' = IF HeaderOk(token) THEN "pending" ELSE "refused"
  /\ UNCHANGED <<token, resolved>>

CandidateResolved(tok) ==
  IF tok.format = "legacy"
  THEN IF tok.subject \in Keys THEN tok.subject ELSE "none"
  ELSE IF Mode = "Unknown" /\ tok.kid \notin ConfiguredRefs
       THEN tok.signer
       ELSE IF Mode = "Binding"
            THEN tok.signer
            ELSE Resolve(tok.kid)

KeyRefResolveOk(tok, candidate) ==
  /\ Mode = "KeyType" \/ KeyType(candidate) = tok.key_type
  /\ Mode = "Binding" \/ Reference(candidate) = tok.kid
  /\ Mode = "CompactClaims" \/ tok.omitted

ResolveOk(tok, candidate) ==
  candidate # "none" /\
  (tok.format = "legacy" \/ KeyRefResolveOk(tok, candidate))

ResolveStep ==
  LET candidate == CandidateResolved(token)
      ok == ResolveOk(token, candidate)
  IN /\ resolved' = candidate
     /\ stage' = IF ok THEN "verify" ELSE "done"
     /\ decision' = IF ok THEN "pending" ELSE "refused"
     /\ UNCHANGED token

VerifyOk(tok, candidate) ==
  /\ Mode = "Signature" \/ candidate = tok.signer
  /\ (tok.format = "legacy" =>
        (Mode = "LegacyIssuer" \/ tok.issuer = Did(candidate)))

VerifyStep ==
  /\ stage' = "done"
  /\ decision' = IF VerifyOk(token, resolved) THEN "accepted" ELSE "refused"
  /\ UNCHANGED <<token, resolved>>

Next ==
  \/ decision # "pending" /\ UNCHANGED vars
  \/ decision = "pending" /\ stage = "header" /\ HeaderStep
  \/ decision = "pending" /\ stage = "resolve" /\ ResolveStep
  \/ decision = "pending" /\ stage = "verify" /\ VerifyStep

Spec == Init /\ [][Next]_vars

\* Every accepted key-reference token resolved a configured key, bound its type
\* and reference, used version 2 with no full-key claims, and verified against
\* the signer key.
INV_AcceptedKeyReference ==
  (decision = "accepted" /\ token.format = "keyRef") =>
    /\ token.version = 2
    /\ token.alg = "ML-DSA-65"
    /\ token.key_type = "ML-DSA-65"
    /\ token.kid \in ConfiguredRefs
    /\ token.omitted
    /\ resolved \in Keys
    /\ KeyType(resolved) = token.key_type
    /\ Reference(resolved) = token.kid
    /\ resolved = token.signer

\* Every accepted legacy token verified against its full subject key and named
\* that key's DID as issuer.
INV_AcceptedLegacy ==
  (decision = "accepted" /\ token.format = "legacy") =>
    /\ token.subject = token.signer
    /\ token.issuer = Did(token.signer)
    /\ resolved = token.signer

====
