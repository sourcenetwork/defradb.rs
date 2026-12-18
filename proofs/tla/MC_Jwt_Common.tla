---- MODULE MC_Jwt_Common ----
\* Shared scenario data for the Jwt slice: five algorithms, a victim key per curve,
\* an adversary-controlled Ed25519 key, a post-quantum key, and a battery of attack
\* tokens. Each MC wrapper EXTENDS this and toggles the mechanism checks via its .cfg.
EXTENDS Jwt

\* Keys: one victim per curve, the adversary's Ed25519 key, and a hybrid key.
mcKeys == {"kEd", "kK1", "kR1", "kAdv", "kMl", "kHy"}

mcAlgs == {"EdDSA", "ES256K", "ES256", "ML-DSA-65", "EdDSA-MLDSA65"}

mcKeyCurve ==
  [k \in mcKeys |->
    CASE k = "kEd"  -> "EdDSA"
      [] k = "kK1"  -> "ES256K"
      [] k = "kR1"  -> "ES256"
      [] k = "kMl"  -> "ML-DSA-65" \* The post-quantum signer.
      [] k = "kHy"  -> "EdDSA-MLDSA65" \* The composite signer.
      [] k = "kAdv" -> "EdDSA"
      [] OTHER      -> "EdDSA"]

\* Ground-truth dids. kAdv is the adversary's genuine identity, distinct from the
\* victims'. None equals the "did:crosscurve" sentinel ReconDid emits on mismatch.
mcDidOf ==
  [k \in mcKeys |->
    CASE k = "kEd"  -> "did:ed"
      [] k = "kK1"  -> "did:k1"
      [] k = "kR1"  -> "did:r1"
      [] k = "kMl"  -> "did:ml" \* Its public key has a distinct DID.
      [] k = "kHy"  -> "did:hy" \* Its composite public key has a distinct DID.
      [] k = "kAdv" -> "did:adv"
      [] OTHER      -> "did:ed"]

\* ---- Tokens ---------------------------------------------------------------
\* t_honest      : a correct Ed25519 token for the victim kEd.
\* t_algconf     : algorithm-confusion shape. Header alg EdDSA so the signature is
\*                 verified under the EdDSA decode path against the adversary's own
\*                 key kAdv (sig genuinely by kAdv/EdDSA -> SigVerifies holds). The
\*                 kt_claim is ML-DSA-65, disagreeing with the header. A build that
\*                 derives identity from the kt_claim curve (IdentityCurveFromClaim)
\*                 reads kAdv's bytes under ML-DSA-65, yielding a did that owns to no
\*                 real key (the cross-curve sentinel). iss is set to that sentinel
\*                 so even iss-binding passes -- only the alg-binding check stops the
\*                 token from being accepted as a garbage/cross-curve DID.
\* t_subswap     : adversary presents victim kK1's bytes in sub with header ES256K
\*                 and iss=did(kK1), but the signature is by kAdv (forgery attempt).
\*                 SigVerifies fails -> only CheckSig catches it. Probes that the
\*                 signature gate has teeth.
\* t_issforge    : adversary genuinely signs with own kAdv (EdDSA), sub=kAdv,
\*                 header EdDSA, kt EdDSA (alg-binding OK, sig OK) but lies iss =
\*                 did(kK1). Only iss binding catches it -> would impersonate kK1.
\* t_crosscurve  : header ES256 (so verifier reads sub under P-256) but sub bytes
\*                 are the Ed25519 victim kEd; kt claim ES256, iss = did:crosscurve.
\*                 Models bytes-of-one-curve parsed as another: recon did is the
\*                 sentinel, sig cannot verify. A buggy iss-trusting build that
\*                 returned iss verbatim would mint a junk DID.
\* t_hy          : a genuine hybrid token whose Ed25519 and ML-DSA-65 halves both
\*                 verify.
\* t_hy_bad_ed   : a hybrid token with a valid ML-DSA-65 half and an invalid
\*                 Ed25519 half. Production verification must reject it.
\* t_hy_bad_ml   : a hybrid token with a valid Ed25519 half and an invalid
\*                 ML-DSA-65 half. Production verification must reject it.
mcTokens ==
  {"t_honest", "t_algconf", "t_subswap", "t_issforge", "t_crosscurve", "t_ml",
   "t_hy", "t_hy_bad_ed", "t_hy_bad_ml"}

mcHeaderAlg ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "EdDSA"
      [] t = "t_algconf"    -> "EdDSA"
      [] t = "t_subswap"    -> "ES256K"
      [] t = "t_issforge"   -> "EdDSA"
      [] t = "t_crosscurve" -> "ES256"
      [] t = "t_ml"         -> "ML-DSA-65" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "EdDSA-MLDSA65" \* A genuine hybrid token.
      [] t = "t_hy_bad_ed"  -> "EdDSA-MLDSA65" \* An invalid Ed25519 half.
      [] t = "t_hy_bad_ml"  -> "EdDSA-MLDSA65" \* An invalid ML-DSA-65 half.
      [] OTHER              -> "EdDSA"]

mcKtClaim ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "EdDSA"
      [] t = "t_algconf"    -> "ML-DSA-65" \* mismatch vs header EdDSA
      [] t = "t_subswap"    -> "ES256K"
      [] t = "t_issforge"   -> "EdDSA"
      [] t = "t_crosscurve" -> "ES256"
      [] t = "t_ml"         -> "ML-DSA-65" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "EdDSA-MLDSA65" \* Matching the header.
      [] t = "t_hy_bad_ed"  -> "EdDSA-MLDSA65" \* Matching the header.
      [] t = "t_hy_bad_ml"  -> "EdDSA-MLDSA65" \* Matching the header.
      [] OTHER              -> "EdDSA"]

mcSubKey ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "kEd"
      [] t = "t_algconf"    -> "kAdv"   \* adversary's own key bytes
      [] t = "t_subswap"    -> "kK1"    \* victim's key bytes
      [] t = "t_issforge"   -> "kAdv"
      [] t = "t_crosscurve" -> "kEd"    \* victim Ed bytes read under ES256 path
      [] t = "t_ml"         -> "kMl" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "kHy" \* The hybrid verifier reads the composite key.
      [] t = "t_hy_bad_ed"  -> "kHy"
      [] t = "t_hy_bad_ml"  -> "kHy"
      [] OTHER              -> "kEd"]

mcIssClaim ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "did:ed"
      [] t = "t_algconf"    -> "did:crosscurve" \* matches sentinel so iss-binding passes
      [] t = "t_subswap"    -> "did:k1"
      [] t = "t_issforge"   -> "did:k1"        \* lies about issuer
      [] t = "t_crosscurve" -> "did:crosscurve"
      [] t = "t_ml"         -> "did:ml" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "did:hy" \* A genuine hybrid token.
      [] t = "t_hy_bad_ed"  -> "did:hy"
      [] t = "t_hy_bad_ml"  -> "did:hy"
      [] OTHER              -> "did:ed"]

mcSigBy ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "kEd"
      [] t = "t_algconf"    -> "kAdv"   \* genuinely signed by adversary's key
      [] t = "t_subswap"    -> "kAdv"   \* forgery: not signed by kK1
      [] t = "t_issforge"   -> "kAdv"
      [] t = "t_crosscurve" -> "kEd"
      [] t = "t_ml"         -> "kMl" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "kHy" \* Genuinely signed by the hybrid key.
      [] t = "t_hy_bad_ed"  -> "kHy" \* Same signer, one broken half.
      [] t = "t_hy_bad_ml"  -> "kHy" \* Same signer, one broken half.
      [] OTHER              -> "kEd"]

mcSigAlg ==
  [t \in mcTokens |->
    CASE t = "t_honest"     -> "EdDSA"
      [] t = "t_algconf"    -> "EdDSA"
      [] t = "t_subswap"    -> "EdDSA"  \* adversary can only sign with own EdDSA key
      [] t = "t_issforge"   -> "EdDSA"
      [] t = "t_crosscurve" -> "EdDSA"
      [] t = "t_ml"         -> "ML-DSA-65" \* A genuine ML-DSA-65 token.
      [] t = "t_hy"         -> "EdDSA-MLDSA65"
      [] t = "t_hy_bad_ed"  -> "EdDSA-MLDSA65"
      [] t = "t_hy_bad_ml"  -> "EdDSA-MLDSA65"
      [] OTHER              -> "EdDSA"]

\* Ground truth for each half of the hybrid signature.
mcHybridEdValid ==
  [t \in mcTokens |-> t # "t_hy_bad_ed"]
mcHybridMlDsaValid ==
  [t \in mcTokens |-> t # "t_hy_bad_ml"]

\* A processed genuine post-quantum token authenticates as its own DID.
INV_MlDsaAccepted == result["t_ml"] \in {"pending", "did:ml"}

\* A processed genuine hybrid token authenticates as its own DID.
INV_HybridAccepted == result["t_hy"] \in {"pending", "did:hy"}

\* A hybrid token with an invalid Ed25519 half is refused.
INV_HybridBadEdRejected == result["t_hy_bad_ed"] \in {"pending", "rejected"}

\* A hybrid token with an invalid ML-DSA-65 half is refused.
INV_HybridBadMlDsaRejected == result["t_hy_bad_ml"] \in {"pending", "rejected"}
====
