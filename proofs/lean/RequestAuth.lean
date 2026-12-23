/-!
# RequestAuth — one decision for every bearer token

The story. A caller sends a node a request through one of its doors: the
HTTP API, the P2P management channel, a peer's answer to the identity
challenge, Postgres-wire login, or the C bindings (FFI). The request may
carry a bearer token: a JWT the caller's key signed, naming the node it is
meant for in its `aud` claim. The HTTP API hands the request's
`Authorization` header to the one shared `authenticate`, which reads the
token out of the header (`bearer_of`), checks it (`verify_bearer`) and
builds the request's context (`request_context`). The P2P doors (the
management channel, the identity challenge) are handed a bare token, with
no scheme around it, and check it with the same `verify_bearer`: one
handed no token refuses it, there is no anonymous P2P caller. FFI trusts
its host and checks nothing, but builds its context with the same
`request_context`. A Postgres-wire login checks its password token with
the same `verify_bearer`, logs in only as the user name that is the
token's DID, and keeps the token's `exp` for its session; every statement
first checks the session has not outlived it.

What must never happen:
* a request with no token acting as anyone: not the node, not the identity
  `defradb start --identity` was given; on a P2P door, being let in at all;
* a token accepted that fails a check, or refused that passes them all;
* a refusal naming a reason other than the first failing check;
* an accepted request acting as anyone but the token's signer, or past the
  token's `exp`;
* a door that lists the token's audience refusing it for its audience;
* a door other than HTTP accepting a verify-only key (`BLS_AUG_V1`), which
  `verify_bearer_signing_key_only` refuses everywhere else;
* FFI and HTTP building different contexts for the same caller, or FFI
  claiming an expiry a token its host handed it does not carry;
* a Postgres-wire login acting as anyone but the user name it gave, or a
  statement running at or after its login token's `exp`.

Nothing here is temporal: the doors, the clock and dispatch are the TLA+
model `proofs/tla/RequestAuth.tla`.

Rust anchors: `crates/building-blocks/identity/src/auth/authenticate.rs`
`bearer_of`, `authenticate`, `Authenticated`, `DelegationCheck`;
`crates/building-blocks/identity/src/auth/verify.rs`
`verify_bearer`;
`crates/building-blocks/identity/src/auth/caller.rs`
`request_context`, `unverified_expiry`, `Caller::context`;
`crates/building-blocks/identity/src/auth/rejection.rs`
`Rejection`;
`crates/surfaces/p2p-adapter/src/manage/auth.rs`
`verify_actor_token`;
`crates/database/pinc/src/transport.rs`
`PincTransport::get_peer_identity`;
`crates/database/pg-compat/src/handler/auth.rs`
`DIDAuthHandler::on_startup`, `ensure_session_live`;
`crates/database/pg-compat/src/handler/execute.rs`
`execute_sql`;
`crates/foundation/defra-core/src/request_context.rs`
`RequestContext::authorization_valid_at`.
-/

namespace RequestAuth

/-! ## 1. Tokens, headers, refusals -/

/-- A token, by what its checks find: whether it is framed as a JWT at all
(three base64url parts, a JSON header and claims), whether its `key_type`
claim is present and a string, whether that string names a supported key
type and its `sub` is a public key of that type, whether its claims hold
every claim `IdentityClaims` requires (`iss`, `exp`, `nbf`, `iat`), whether
its signature verifies and its `iss` is that key's DID; its `nbf` and `exp`
(Unix seconds), the audiences its `aud` names, and the signer's DID (by
number). A `key_type` that is a string naming no key type is `keyType` with
no `subject`: refused as an invalid subject, as `unparsed` in `verify.rs`
and Go refuse it. A token missing a required claim, `iat` say, does not
parse in `from_token` and is refused as an invalid token. `verifyOnly` is a
`BLS_AUG_V1` / `bls12381` key: only the HTTP door's `verify_bearer` accepts
it; every other door is `verify_bearer_signing_key_only` and refuses it
`UnsupportedKeyType` once the signature checks out. -/
structure Token where
  -- the token is framed as a JWT
  parses : Bool
  -- `key_type` is present and a string
  keyType : Bool
  -- `key_type` names a key type and `sub` is a public key of that type
  subject : Bool
  -- every claim `IdentityClaims` requires is there, `iat` among them
  claims : Bool
  -- the signature verifies and `iss` is the key's DID
  signature : Bool
  -- not valid before this second
  nbf : Nat
  -- not valid after this second
  exp : Nat
  -- the audiences `aud` names
  aud : List String
  -- the signer's DID
  did : Nat
  -- its key can only verify (`BLS_AUG_V1`): only the HTTP door accepts it
  verifyOnly : Bool

/-- A request's `Authorization` header: none; the `Bearer` (or `bearer`)
scheme with a token, or with nothing after it; or another scheme. -/
inductive Header where
  -- no header
  | absent
  -- `Bearer ` or `bearer `, then a token or only blanks
  | bearer (lowercase : Bool) (token : Option Token)
  -- any other scheme, such as `Basic`
  | otherScheme

/-- Why a token is refused (`Rejection`), with Go's words in `message`. -/
inductive Rejection where
  -- `invalid auth token`
  | invalidToken
  -- `auth token has expired`
  | expired
  -- `auth token is not yet valid`
  | notYetValid
  -- `auth token is missing the audience claim`
  | missingAudience
  -- `auth token audience does not match the request host`
  | audienceMismatch
  -- `auth token is missing or has an invalid key type claim`
  | missingKeyType
  -- `auth token subject is not a valid public key`
  | invalidSubject
  -- a verify-only key on a door other than HTTP
  | unsupportedKeyType
  -- a delegation its verifier refused, with its reason
  | delegation (reason : String)
  deriving DecidableEq

/-- The words each refusal is answered with. -/
def Rejection.message : Rejection → String
  -- not a JWT, forged, or another scheme
  | .invalidToken => "invalid auth token"
  -- `exp` more than the skew in the past
  | .expired => "auth token has expired"
  -- `nbf` more than the skew in the future
  | .notYetValid => "auth token is not yet valid"
  -- no `aud`, or an empty one
  | .missingAudience => "auth token is missing the audience claim"
  -- `aud` names none of the door's audiences
  | .audienceMismatch => "auth token audience does not match the request host"
  -- `key_type` missing, or not a string
  | .missingKeyType => "auth token is missing or has an invalid key type claim"
  -- `key_type` names no key type, or `sub` is no key of that type
  | .invalidSubject => "auth token subject is not a valid public key"
  -- a verify-only key outside HTTP
  | .unsupportedKeyType => "Bls12381 is not supported for identity operations"
  -- the delegation verifier's own words
  | .delegation reason => "Token verification failed: " ++ reason

/-- The clock skew two clocks may differ by: 60 seconds. -/
def skew : Nat := 60

/-- A caller a token proved, and when that proof runs out (`Caller`). -/
structure Caller where
  -- the signer's DID
  did : Nat
  -- the token's `exp`
  expiresAt : Nat
  deriving DecidableEq

/-- Whether a token's audiences `aud` name one of a door's `auds`. -/
def namesOneOf (aud auds : List String) : Bool :=
  -- some audience of the token is in the door's list
  aud.any (fun a => auds.contains a)

/-! ## 2. The checks, as the contract lists them -/

/-- Each check with the refusal it gives, in the contract's order: a JWT,
a key type, a subject of that type, the claims a token needs, signature and
issuer, `nbf`, `exp`, an audience, one of the door's audiences. -/
def checks (t : Token) (auds : List String) (now : Nat) : List (Bool × Rejection) :=
  -- each pair: does the check pass, and the refusal when it does not
  [ (t.parses, .invalidToken),
    (t.keyType, .missingKeyType),
    (t.subject, .invalidSubject),
    (t.claims, .invalidToken),
    (t.signature, .invalidToken),
    (decide (t.nbf ≤ now + skew), .notYetValid),
    (decide (now ≤ t.exp + skew), .expired),
    (!t.aud.isEmpty, .missingAudience),
    (namesOneOf t.aud auds, .audienceMismatch) ]

/-- The refusal of the first check that fails, or none when all pass. -/
def firstFailing : List (Bool × Rejection) → Option Rejection
  -- no checks left: none failed
  | [] => none
  -- a check: its refusal when it fails, else look further
  | (ok, r) :: rest => if ok then firstFailing rest else some r

/-! ## 3. The code -/

/-- `verify_bearer`: one check after another, as the Rust runs them; the
first that fails refuses, and a token that passes them all proves its
signer until its `exp`. -/
def verifyBearer (t : Token) (auds : List String) (now : Nat) : Except Rejection Caller :=
  -- not a JWT
  if !t.parses then .error .invalidToken
  -- no `key_type`, or not a string
  else if !t.keyType then .error .missingKeyType
  -- no such key type, or the subject is no key of that type
  else if !t.subject then .error .invalidSubject
  -- a claim `IdentityClaims` requires is missing, `iat` say
  else if !t.claims then .error .invalidToken
  -- forged, or the issuer is not the key's DID
  else if !t.signature then .error .invalidToken
  -- used too early
  else if now + skew < t.nbf then .error .notYetValid
  -- used too late
  else if t.exp + skew < now then .error .expired
  -- no audience
  else if t.aud.isEmpty then .error .missingAudience
  -- none of the door's audiences
  else if !(namesOneOf t.aud auds) then .error .audienceMismatch
  -- every check passed: the signer, until `exp`
  else .ok ⟨t.did, t.exp⟩

/-- Whether a token carries a verify-only key (`BLS_AUG_V1`): its key type,
subject, claims and signature are all good, and the key can only verify.
`from_token` parses such a token, so the door learns its key type; only the
HTTP door, `verify_bearer`, then accepts it. -/
def verifyOnlyKey (t : Token) : Bool :=
  -- a real token whose key only verifies
  t.parses && t.keyType && t.subject && t.claims && t.signature && t.verifyOnly

/-- `verify_bearer_signing_key_only`, which every door but HTTP runs: a
verify-only key is refused `UnsupportedKeyType` once the token parses,
before its lifetime or audience is read, as the shared `verify` refuses it;
any other token is checked exactly as `verify_bearer` checks it. -/
def verifyBearerSigningKeyOnly (t : Token) (auds : List String) (now : Nat) :
    Except Rejection Caller :=
  -- the one difference from HTTP
  if verifyOnlyKey t then .error .unsupportedKeyType
  -- otherwise the shared check
  else verifyBearer t auds now

/-- `bearer_of`: no header, or the bearer scheme with nothing after it, is
no token; another scheme is an invalid token. -/
def bearerOf : Header → Except Rejection (Option Token)
  -- no header: no token
  | .absent => .ok none
  -- the bearer scheme, either case: its token, or none
  | .bearer _ token => .ok token
  -- any other scheme: refused
  | .otherScheme => .error .invalidToken

/-- A request's context: who it acts as, the bearer it presents for that
caller, and the second its authorization runs out at (`RequestContext`). -/
structure Context where
  -- the acting identity, none for anonymous
  identity : Option Nat
  -- the bearer token presented for it, by its signer's DID
  bearer : Option Nat
  -- when dispatch stops, none for never
  expiresAt : Option Nat
  deriving DecidableEq

/-- `request_context`: the one step that turns a caller into a context; a
bearer is kept only for a named identity. -/
def requestContext (did : Option Nat) (bearer : Option Nat) (expiresAt : Option Nat) :
    Context :=
  -- the identity, its bearer only when it names someone, and the expiry
  { identity := did, bearer := did.bind (fun _ => bearer), expiresAt := expiresAt }

/-- `Caller::context`: a caller's context presenting the token it came with. -/
def Caller.context (c : Caller) (bearer : Nat) : Context :=
  -- through the shared step
  requestContext (some c.did) (some bearer) (some c.expiresAt)

/-- `Authenticated`: who a request acts as, and its context. -/
structure Authenticated where
  -- none for anonymous
  caller : Option Caller
  -- the context it acts in
  context : Context

/-- `DelegationCheck`: a delegation's own verifier: none for a token that is
no delegation, else its caller or its refusal. -/
abbrev DelegationCheck := Token → Option (Except String Caller)

/-- `authenticate`: no token is anonymous; a delegation the verifier knows
acts as its caller; any other token is checked by `verifyBearer`. -/
def authenticate (h : Header) (auds : List String) (now : Nat)
    (delegation : Option DelegationCheck) : Except Rejection Authenticated :=
  -- read the token out of the header
  match bearerOf h with
  -- another scheme: refused
  | .error r => .error r
  -- no token: anonymous, acting as no one
  | .ok none => .ok ⟨none, requestContext none none none⟩
  -- a token
  | .ok (some t) =>
    -- does the delegation verifier recognise it
    match delegation.bind (fun check => check t) with
    -- a delegation it accepts: its caller
    | some (.ok c) => .ok ⟨some c, c.context t.did⟩
    -- a delegation it refuses: refused with its reason
    | some (.error reason) => .error (.delegation reason)
    -- no delegation: checked as a bearer token
    | none =>
      match verifyBearer t auds now with
      -- refused
      | .error r => .error r
      -- accepted: its signer, with the token presented
      | .ok c => .ok ⟨some c, c.context t.did⟩

/-- What a node is configured with: its own identity, and the identity
`defradb start --identity` was given. Neither reaches `authenticate`. -/
structure NodeConfig where
  -- the node's own identity
  nodeIdentity : Option Nat
  -- `defradb start --identity`
  startIdentity : Option Nat

/-- The doors that check a token on its own. A Postgres-wire login also
compares the token's signer with the user name it logs in as: it is
`pgLogin` (section 5), whose token check is the same `verifyBearer`
(`pg_login_refuses_as_verify`, `pg_login_is_the_users`). -/
inductive Surface where
  -- `auth_middleware`
  | http
  -- `verify_actor_token`
  | p2pManage
  -- `get_peer_identity`
  | pincChallenge

/-- `verify_actor_token`, `get_peer_identity`: a P2P door is handed a bare
token, with no scheme around it, and checks it with `verifyBearer` alone,
no delegation and no anonymous caller. Here the header stands for what
the door is handed: a bearer header's token, or (any other header) no JWT
at all, such as an empty token, which `verify_bearer` refuses as an
invalid token. -/
def verifyHanded (h : Header) (auds : List String) (now : Nat) :
    Except Rejection Authenticated :=
  match h with
  -- a token: checked as a bearer token, by a door that takes no verify-only key
  | .bearer _ (some t) =>
    match verifyBearerSigningKeyOnly t auds now with
    -- refused
    | .error r => .error r
    -- accepted: its signer, with the token presented
    | .ok c => .ok ⟨some c, c.context t.did⟩
  -- no token, or no JWT: refused
  | _ => .error .invalidToken

/-- What door `s` on node `n` decides for header `h`: the HTTP API asks the
one `authenticate` (and so `verify_bearer`, the one door that accepts a
verify-only key); the P2P doors check the token they are handed with
`verifyBearerSigningKeyOnly`, the same checks without that acceptance; each
with the audiences it answers to. -/
def serve (_n : NodeConfig) (s : Surface) (h : Header) (auds : List String) (now : Nat)
    (delegation : Option DelegationCheck) : Except Rejection Authenticated :=
  match s with
  -- the shared decision on a header
  | .http => authenticate h auds now delegation
  -- the shared check on a bare token
  | .p2pManage | .pincChallenge => verifyHanded h auds now

/-- A verify-only key is refused at every door but the HTTP API, with
`UnsupportedKeyType`: the P2P doors are handed the token and run
`verifyBearerSigningKeyOnly`, which refuses it before its lifetime or
audience is read. -/
theorem verify_only_refused_outside_http (n : NodeConfig) (s : Surface) (t : Token)
    (auds : List String) (now : Nat) (d : Option DelegationCheck)
    (hs : s = .p2pManage ∨ s = .pincChallenge) (hk : verifyOnlyKey t = true) :
    serve n s (.bearer false (some t)) auds now d = .error .unsupportedKeyType := by
  -- either P2P door runs the signing-key-only check
  rcases hs with rfl | rfl <;>
    -- which refuses a verify-only key first
    simp [serve, verifyHanded, verifyBearerSigningKeyOnly, hk]

/-- The HTTP door never names `UnsupportedKeyType`: `verify_bearer` has no
such check, so it is the one door a verify-only key can pass. With
`verify_only_refused_outside_http` this is the whole rule: a verify-only
token passes only at the HTTP door. -/
theorem verify_only_accepted_only_by_http (t : Token) (auds : List String) (now : Nat) :
    verifyBearer t auds now ≠ .error .unsupportedKeyType := by
  -- the decision has no branch for the key gate: no branch yields it
  intro h
  unfold verifyBearer at h
  repeat' (split at h)
  all_goals simp_all

/-- Without a verify-only key, a P2P door's check is the shared one: the
signing-key-only gate only ever refuses a verify-only token. -/
theorem signing_key_only_agrees (t : Token) (auds : List String) (now : Nat)
    (h : verifyOnlyKey t = false) :
    verifyBearerSigningKeyOnly t auds now = verifyBearer t auds now := by
  -- the gate is skipped
  simp [verifyBearerSigningKeyOnly, h]

/-! ## 4. The laws -/

/-- The code is the contract: `verifyBearer` refuses with the first failing
check, and accepts the signer until `exp` when none fails. -/
theorem verify_is_first_failing (t : Token) (auds : List String) (now : Nat) :
    verifyBearer t auds now =
      match firstFailing (checks t auds now) with
      | some r => .error r
      | none => .ok ⟨t.did, t.exp⟩ := by
  -- split on every check in turn; both sides compute alike
  unfold verifyBearer checks
  -- the two time checks, each in both of its spellings
  by_cases hn : t.nbf ≤ now + skew <;> by_cases he : now ≤ t.exp + skew <;>
    -- the code asks `now + skew < nbf` and `exp + skew < now`
    simp only [hn, he, Nat.not_lt.mpr, Nat.lt_of_not_le, Nat.not_lt, not_false_eq_true,
      not_true_eq_false, decide_true, decide_false, ite_true, ite_false] <;>
    -- each remaining check: pass or fail
    cases t.parses <;> cases t.keyType <;> cases t.subject <;> cases t.claims <;>
    cases t.signature <;>
    -- the audience checks
    by_cases ha : t.aud.isEmpty = true <;>
    by_cases hm : namesOneOf t.aud auds = true <;>
    simp_all [firstFailing, Nat.not_lt]

/-- The reason is the first failing check: a refusal is exactly the first
check, in the contract's order, that the token fails. -/
theorem reason_is_first_failing (t : Token) (auds : List String) (now : Nat)
    (r : Rejection) :
    verifyBearer t auds now = .error r ↔ firstFailing (checks t auds now) = some r := by
  -- rewrite the code as the contract
  rw [verify_is_first_failing]
  -- either a check fails or none does
  cases firstFailing (checks t auds now) <;> simp

/-- No check fails exactly when every check passes. -/
theorem firstFailing_none_iff (l : List (Bool × Rejection)) :
    firstFailing l = none ↔ ∀ c ∈ l, c.1 = true := by
  -- by the list
  induction l with
  -- nothing to check
  | nil => simp [firstFailing]
  -- a check, then the rest
  | cons c rest ih =>
    -- pass or fail
    obtain ⟨ok, r⟩ := c
    cases ok <;> simp [firstFailing, ih]

/-- Accept iff all checks pass: a token is accepted exactly when it passes
every check, and then it proves its signer until its `exp`. -/
theorem accept_iff_all_pass (t : Token) (auds : List String) (now : Nat) :
    (∃ c, verifyBearer t auds now = .ok c) ↔ ∀ c ∈ checks t auds now, c.1 = true := by
  -- the code is the contract, and none failing is all passing
  rw [verify_is_first_failing, ← firstFailing_none_iff]
  -- either a check fails or none does
  cases firstFailing (checks t auds now) <;> simp

/-- An accepted token acts as its signer until its `exp`. -/
theorem accepted_is_signer (t : Token) (auds : List String) (now : Nat) (c : Caller)
    (h : verifyBearer t auds now = .ok c) : c = ⟨t.did, t.exp⟩ := by
  -- the code is the contract
  rw [verify_is_first_failing] at h
  -- only the accepting branch answers ok
  cases hf : firstFailing (checks t auds now) <;> simp_all

/-- Its context acts as the token's DID, presents the token, and runs out at
the token's `exp`. -/
theorem accepted_context (h : Header) (t : Token) (auds : List String) (now : Nat)
    (a : Authenticated) (hb : bearerOf h = .ok (some t))
    (ha : authenticate h auds now none = .ok a) :
    a.context = ⟨some t.did, some t.did, some t.exp⟩ := by
  -- the header holds token t, and no delegation is asked
  unfold authenticate at ha
  rw [hb] at ha
  -- the verifier accepted it as its signer
  cases hv : verifyBearer t auds now with
  -- refused: no context
  | error r => simp [hv] at ha
  -- accepted: the signer's context
  | ok c =>
    -- the caller is the signer until exp
    have := accepted_is_signer t auds now c hv
    -- so the context is the signer's
    subst this
    simp [hv] at ha
    rw [← ha]
    rfl

/-- The reason is deterministic: the same token, audiences and second give
the same answer on every door, whatever node it is. -/
theorem one_decision (n₁ n₂ : NodeConfig) (s₁ s₂ : Surface) (lower : Bool) (t : Token)
    (auds : List String) (now : Nat)
    (hnot : verifyOnlyKey t = false ∨ s₁ = s₂) :
    serve n₁ s₁ (.bearer lower (some t)) auds now none =
      serve n₂ s₂ (.bearer lower (some t)) auds now none := by
  -- the only per-door rule is the verify-only key; `hnot` rules it out
  rcases hnot with hkey | rfl
  -- no verify-only key: every door is the same check
  · cases s₁ <;> cases s₂ <;>
      simp [serve, verifyHanded, authenticate, bearerOf,
        signing_key_only_agrees t auds now hkey]
  -- the same door twice: the same answer
  · simp [serve]

/-- An absent token is anonymous on the header door: no header, or a bearer
scheme with nothing after it, acts as no one, whatever identity the node
or `defradb start --identity` has. (A Postgres-wire login without a user
is anonymous too: `anonymous_session_always_live`.) -/
theorem absent_token_is_anonymous (n : NodeConfig) (h : Header)
    (auds : List String) (now : Nat) (d : Option DelegationCheck)
    (hno : h = .absent ∨ ∃ lower, h = .bearer lower none) :
    ∃ a, serve n .http h auds now d = .ok a ∧ a.caller = none ∧
      a.context = ⟨none, none, none⟩ := by
  -- either no header or an empty bearer
  rcases hno with rfl | ⟨lower, rfl⟩ <;>
    -- both read no token, and are anonymous
    exact ⟨_, rfl, rfl, rfl⟩

/-- A P2P door handed no token lets no one in: it refuses it as an
invalid token, whatever identity the node has. -/
theorem handed_no_token_is_refused (n : NodeConfig) (s : Surface) (h : Header)
    (auds : List String) (now : Nat) (d : Option DelegationCheck)
    (hs : s = .p2pManage ∨ s = .pincChallenge)
    (hno : h = .absent ∨ ∃ lower, h = .bearer lower none) :
    serve n s h auds now d = .error .invalidToken := by
  -- either door, either no header or an empty token
  rcases hs with rfl | rfl <;> rcases hno with rfl | ⟨lower, rfl⟩ <;> rfl

/-- Any listed audience accepts: a token that passes every other check is
accepted by a door whose audience list holds one of its audiences, however
many other hosts (allowed origins) the list holds. -/
theorem any_listed_audience_accepts (t : Token) (auds : List String) (now : Nat)
    (a : String) (hp : t.parses = true) (hk : t.keyType = true)
    (hs : t.subject = true) (hc : t.claims = true) (hg : t.signature = true)
    (hn : t.nbf ≤ now + skew)
    (he : now ≤ t.exp + skew) (hta : a ∈ t.aud) (hda : a ∈ auds) :
    verifyBearer t auds now = .ok ⟨t.did, t.exp⟩ := by
  -- the token's audience list is not empty
  have hne : t.aud.isEmpty = false := by
    cases hl : t.aud with
    | nil => simp [hl] at hta
    | cons _ _ => rfl
  -- and one of its audiences is the door's
  have hany : namesOneOf t.aud auds = true :=
    List.any_eq_true.mpr ⟨a, hta, by simpa using hda⟩
  -- so every check passes
  simp [verifyBearer, hp, hk, hs, hc, hg, Nat.not_lt.mpr hn, Nat.not_lt.mpr he, hne, hany]

/-- FFI's context (`unverified_expiry`): a trusted host's token, with the
expiry read from its `exp` claim, unchecked. `readable` is whether the
token carries an `exp` the reader finds: `unverified_expiry` answers
`None` for a token that is not framed as a JWT, or whose `exp` is missing
or not a number, and the context then has no expiry. The token is checked
by the provider it is presented to, which is why FFI needs none here. -/
def unverifiedExpiry (t : Token) (readable : Bool) : Option Nat :=
  -- the claim as it stands, when there is one to read
  if readable then some t.exp else none

/-- FFI's context for a caller its host handed a token: built by the
shared `request_context`. -/
def ffiContext (did : Nat) (t : Token) (readable : Bool) : Context :=
  -- the shared step, with the token's expiry when it has a readable one
  requestContext (some did) (some t.did) (unverifiedExpiry t readable)

/-- One context: FFI and HTTP build equal contexts for an equal caller,
bearer and expiry, because both go through `request_context`. -/
theorem ffi_and_http_contexts_agree (h : Header) (t : Token) (auds : List String)
    (now : Nat) (a : Authenticated) (hb : bearerOf h = .ok (some t))
    (ha : authenticate h auds now none = .ok a) :
    a.context = ffiContext t.did t true := by
  -- HTTP accepted it, so `from_token` read its `exp`: FFI reads the same one
  rw [accepted_context h t auds now a hb ha]
  simp [ffiContext, unverifiedExpiry, requestContext]

/-- Whether a context may still be dispatched at second `now`
(`RequestContext::authorization_valid_at`). -/
def validAt (c : Context) (now : Nat) : Bool :=
  -- no expiry, or before it
  match c.expiresAt with
  | none => true
  | some e => decide (now < e)

/-- From its `exp` on, a request is never dispatched, whether its context
came from HTTP or FFI and its token has a readable expiry. -/
theorem expired_never_dispatches (t : Token) (now : Nat) (hl : t.exp ≤ now) :
    validAt (ffiContext t.did t true) now = false := by
  -- the context runs out at exp, which has passed
  simp [validAt, ffiContext, requestContext, unverifiedExpiry, Nat.not_lt.mpr hl]

/-- A token whose `exp` cannot be read gives FFI's context no expiry, so no
second bounds its dispatch: FFI does not check the token, the provider it is
presented to does. -/
theorem unreadable_expiry_does_not_bound_dispatch (did : Nat) (t : Token) :
    ffiContext did t false = requestContext (some did) (some t.did) none := by
  -- no claim to read, so no expiry
  simp [ffiContext, unverifiedExpiry]

/-! ## 5. Postgres-wire sessions live as long as their login token -/

/-- A Postgres-wire session: who it acts as, and the login token's `exp`
stored in its metadata (`IDENTITY_EXPIRES_KEY`); none for anonymous. -/
structure PgSession where
  -- the DID it logged in as, none for anonymous
  did : Option Nat
  -- the login token's exp, none for anonymous
  expiresAt : Option Nat
  deriving DecidableEq

/-- Why a login is refused: its token, or a token signed by someone other
than the user name it logs in as. -/
inductive LoginRefusal where
  -- the token failed a check
  | token (r : Rejection)
  -- the token's DID is not the user name
  | wrongUser
  deriving DecidableEq

/-- `DIDAuthHandler::on_startup`: without a user the session is anonymous;
with one, its password token is checked by `verify_bearer` against the
server's audience (within the clock skew), must be the user's, and its
`exp` is stored. -/
def pgLogin (user : Option Nat) (password : Token) (audience : String) (now : Nat) :
    Except LoginRefusal PgSession :=
  -- look at the user name
  match user with
  -- no user: anonymous, no exp
  | none => .ok ⟨none, none⟩
  -- a DID user: check its token
  | some u =>
    match verifyBearer password [audience] now with
    -- refused
    | .error r => .error (.token r)
    -- accepted: it must be the user's own
    | .ok c => if c.did = u then .ok ⟨some c.did, some c.expiresAt⟩ else .error .wrongUser

/-- `ensure_session_live`: a statement runs only before the session's `exp`
(no skew); at or after it the statement is refused with `auth token has
expired`, and the session ends. An anonymous session never expires. -/
def ensureSessionLive (s : PgSession) (now : Nat) : Except Rejection Unit :=
  -- look at the stored exp
  match s.expiresAt with
  -- anonymous: always live
  | none => .ok ()
  -- a token's exp: live strictly before it
  | some e => if now < e then .ok () else .error .expired

/-- A statement is admitted exactly when the session is anonymous or the
clock is still before its token's `exp`. -/
theorem statement_admitted_iff (s : PgSession) (now : Nat) :
    ensureSessionLive s now = .ok () ↔
      s.expiresAt = none ∨ ∃ e, s.expiresAt = some e ∧ now < e := by
  -- look at the stored exp
  unfold ensureSessionLive
  cases s.expiresAt with
  -- anonymous: admitted, and it is anonymous
  | none => simp
  -- a token's exp: admitted exactly before it
  | some e => by_cases h : now < e <;> simp [h]

/-- A refused statement is refused as an expired token. -/
theorem statement_refusal_is_expired (s : PgSession) (now : Nat) (r : Rejection)
    (h : ensureSessionLive s now = .error r) : r = .expired := by
  -- look at the stored exp
  unfold ensureSessionLive at h
  -- anonymous: never refused; a token's exp: only the expired refusal
  cases hs : s.expiresAt <;> simp only [hs] at h
  -- anonymous: ok is not an error
  · cases h
  -- a token's exp: live or expired
  · next e => by_cases hl : now < e <;> simp_all

/-- An accepted login stores its token's `exp`. -/
theorem login_stores_token_exp (u : Nat) (t : Token) (aud : String) (now : Nat)
    (s : PgSession) (h : pgLogin (some u) t aud now = .ok s) :
    s.expiresAt = some t.exp := by
  -- the verifier accepted it as its signer until exp
  unfold pgLogin at h
  cases hv : verifyBearer t [aud] now with
  -- refused: no session
  | error r => simp [hv] at h
  -- accepted: the caller is the signer until exp
  | ok c =>
    have := accepted_is_signer t [aud] now c hv
    subst this
    -- the user check passed, so the session holds the exp
    by_cases hu : t.did = u <;> simp_all
    rw [← h]

/-- One decision at Postgres-wire login too: a password token
`verifyBearer` refuses is refused for its reason, whatever the user name. -/
theorem pg_login_refuses_as_verify (u : Nat) (t : Token) (aud : String) (now : Nat)
    (r : Rejection) (h : verifyBearer t [aud] now = .error r) :
    pgLogin (some u) t aud now = .error (.token r) := by
  -- the token check refuses before the user name is looked at
  simp [pgLogin, h]

/-- A token `verifyBearer` accepts logs in only as its signer: as the user
name that is its DID, until its `exp`; any other user name is refused, so a
valid token for one DID never logs in as another. -/
theorem pg_login_is_the_users (u : Nat) (t : Token) (aud : String) (now : Nat)
    (c : Caller) (h : verifyBearer t [aud] now = .ok c) :
    pgLogin (some u) t aud now =
      if t.did = u then .ok ⟨some t.did, some t.exp⟩ else .error .wrongUser := by
  -- the verifier accepted the signer until exp
  have := accepted_is_signer t [aud] now c h
  subst this
  -- so the login compares the signer with the user name
  simp [pgLogin, h]

/-- A login accepted inside the clock skew, at or after its token's `exp`,
is refused at its very first statement. -/
theorem skew_login_refused_at_first_statement (u : Nat) (t : Token) (aud : String)
    (now : Nat) (s : PgSession) (h : pgLogin (some u) t aud now = .ok s)
    (hl : t.exp ≤ now) : ensureSessionLive s now = .error .expired := by
  -- the session runs out at the token's exp, which has come
  simp [ensureSessionLive, login_stores_token_exp u t aud now s h, Nat.not_lt.mpr hl]

/-- A token that expired 30 seconds ago, inside the 60-second skew. -/
def skewToken : Token := ⟨true, true, true, true, true, 0, 100, ["a"], 7, false⟩

/-- Witness: such a login is accepted at second 130, and its first
statement at second 130 is refused as expired. -/
theorem skew_login_witness :
    pgLogin (some 7) skewToken "a" 130 = .ok ⟨some 7, some 100⟩ ∧
      ensureSessionLive ⟨some 7, some 100⟩ 130 = .error .expired := by
  -- both sides compute to concrete values
  exact ⟨rfl, rfl⟩

/-- An anonymous session never expires. -/
theorem anonymous_session_always_live (t : Token) (aud : String) (login now : Nat) :
    ∃ s, pgLogin none t aud login = .ok s ∧ ensureSessionLive s now = .ok () :=
  -- no user: no exp, so every statement is live
  ⟨⟨none, none⟩, rfl, rfl⟩

/-! ## 6. The bug this replaces -/

/-- Before: `defradb start`'s runner filled in the identity it was given
for a request that named none (`resolve_identity`). -/
def oldServeIdentity (n : NodeConfig) (a : Authenticated) : Option Nat :=
  -- the caller, else the configured identity
  a.context.identity <|> n.startIdentity

/-- RED witness: on a node started with `--identity` 7, an anonymous request
acted as 7; it now acts as no one. -/
theorem old_anonymous_acted_as_start_identity :
    oldServeIdentity ⟨none, some 7⟩ ⟨none, requestContext none none none⟩ = some 7 ∧
      (requestContext none none none).identity = none := by
  -- both sides compute to concrete values
  exact ⟨rfl, rfl⟩

/-- RED variant: the checks with the signature after the times, as a
reordered copy would run them. -/
def verifyLateSignature (t : Token) (auds : List String) (now : Nat) :
    Except Rejection Caller :=
  -- the times first
  if now + skew < t.nbf then .error .notYetValid
  else if t.exp + skew < now then .error .expired
  -- then the contract's checks
  else verifyBearer t auds now

/-- A forged token (its signature does not verify) that expired long ago. -/
def forgedExpired : Token := ⟨true, true, true, true, false, 0, 0, ["a"], 1, false⟩

/-- RED witness: a forged token that has expired is refused as expired by
the reordered copy, but as an invalid token by the contract. -/
theorem late_signature_names_the_wrong_reason :
    verifyLateSignature forgedExpired ["a"] 100 = .error .expired ∧
      firstFailing (checks forgedExpired ["a"] 100) = some .invalidToken := by
  -- both sides compute to concrete values
  exact ⟨rfl, rfl⟩

/-- A token signed and framed as any other, live and for this audience,
that lacks only its `iat` claim. -/
def missingIat : Token := ⟨true, true, true, false, true, 0, 100, ["a"], 7, false⟩

/-- Witness: a token without `iat` is refused as an invalid token, as
`from_token` fails to read its claims, however its other checks go. -/
theorem missing_iat_is_invalid :
    verifyBearer missingIat ["a"] 50 = .error .invalidToken := by
  -- the claims check fails before the times and the audience
  rfl

end RequestAuth
