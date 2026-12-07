---- MODULE RequestAuth ----
\* The story, in plain words.
\*
\* A caller sends a node a request, with a bearer token in it or without one.
\* The request can come in through four doors (surfaces): the HTTP API, the
\* P2P management channel, Postgres-wire login, and the C bindings (FFI).
\* The same token is shown at every door, so we can compare what each door
\* does with it.
\*
\* Who acts:
\*   * a request arriving at a door (Arrive);
\*   * the door deciding who the request acts as (Authenticate): HTTP asks
\*     the one shared decision, `authenticate`; P2P is handed a bare token,
\*     with no scheme, and checks it with the same `verify_bearer`, so a
\*     P2P request with no token is refused, never anonymous; a
\*     Postgres-wire login is anonymous without a user and otherwise checks
\*     its password token with the same `verify_bearer`, so it answers as
\*     `authenticate` does; FFI trusts its host and only builds the
\*     request's context from the token it was handed;
\*   * the door handing an admitted request to the database (Dispatch), which
\*     checks once more that the caller's authorization has not run out (the
\*     query runner for HTTP and FFI, `ensure_live` for the P2P management
\*     channel, after its node ACP check);
\*   * a logged-in Postgres-wire session running statements: each is first
\*     admitted by a check that the login token has not expired (Admit);
\*     once it has, the statement does not run and the session ends with a
\*     FATAL error, closing the connection. An admitted statement then waits
\*     (a collection lookup, a busy worker) and is dispatched (Run) with the
\*     session's caller and the token's exp, which the query runner checks
\*     once more;
\*   * the clock, which ticks forward (Tick).
\*
\* What must never happen:
\*   1. two doors giving a different answer for the same token, audience and
\*      time, or a door answering otherwise than its shared decision -
\*      INV_OneDecision, INV_SameAnswer;
\*   2. a request with no token acting as anyone (the node, or the identity
\*      `defradb start --identity` was given) - INV_AnonymousIsNoOne;
\*   3. a token accepted that does not name the door's audience -
\*      INV_AudienceNamed;
\*   4. a token accepted that fails a check, or one refused that passes them
\*      all - INV_AcceptIffAllPass;
\*   5. a request dispatched after its authorization ran out -
\*      INV_NoDispatchExpired;
\*   6. a refused request writing anything - INV_RefusedWritesNothing;
\*   7. a refusal naming any reason but the first failing check, in the
\*      contract's order - INV_ReasonOrder;
\*   8. FFI and HTTP building different contexts for one caller -
\*      INV_SharedContext;
\*   9. a Postgres-wire statement running at or after its session's login
\*      token expired - INV_PgNoStatementAfterExp; a statement made at or
\*      after it admitted instead of ending the session - INV_PgClosesAtExp;
\*      or a closed session running anything more - PROP_PgClosedRunsNothing.
\*
\* Each guard has a RED configuration that removes it:
\*   * NoFallback: a request without a token acts as no one (Red_NodeFallback);
\*   * CheckAudience: the audience is checked (Red_SkipAudience);
\*   * DispatchRecheck: dispatch checks the expiry (Red_NoDispatchExpiry);
\*   * SharedFunction: P2P checks with the shared `verify_bearer`, not its
\*     own copy, which forgets `nbf` (Red_SurfaceCopyDiverges);
\*   * KeepOrder: the signature is checked before the times (Red_ReasonOrder);
\*   * DispatchOnlyAdmitted: only an admitted request runs (Red_RefusedRuns);
\*   * FfiSharedContext: FFI builds its context with the shared
\*     `request_context`, expiry included (Red_FfiOwnContext);
\*   * PgStatementCheck: every Postgres-wire statement checks the session's
\*     expiry first (Red_PgNoStatementCheck);
\*   * PgCarriesExp: a Postgres-wire statement carries the session's expiry
\*     to dispatch (Red_PgNoCarriedExp);
\*   * KeyGate: only HTTP accepts a verify-only key, every other door running
\*     `verify_bearer_signing_key_only` (Red_KeyGateEverywhere).
\*
\* What is abstracted: a token is its checks' outcomes (well-formed key
\* type, subject a public key, genuine signature bound to its issuer), its
\* `nbf`, `exp` and `aud`; every token is minted by one signer, "alice". Time
\* is whole ticks and the clock skew is one tick. A token that is not a JWT
\* at all is refused as an invalid token by the signature check here (the
\* Lean model `proofs/lean/RequestAuth.lean` orders it first). A Postgres-wire
\* login also compares the token's DID with its user name: every token here
\* is alice's and so is the user name, so that check always passes and is
\* left out. For PG, a header with no token stands for connecting without a
\* user (an anonymous session), and another scheme for a password that is no
\* JWT. A delegation a node's document ACP recognises skips
\* `verify_bearer`; it is left out too.
\*
\* Rust: crates/building-blocks/identity/src/auth/authenticate.rs bearer_of, authenticate;
\* crates/building-blocks/identity/src/auth/verify.rs verify_bearer;
\* crates/building-blocks/identity/src/auth/caller.rs request_context, Caller::context;
\* crates/building-blocks/identity/src/auth/rejection.rs Rejection;
\* crates/surfaces/http/src/auth_middleware.rs auth_middleware, authenticate_application;
\* crates/surfaces/p2p-adapter/src/manage/auth.rs verify_actor_token, ensure_live;
\* crates/surfaces/p2p-adapter/src/manage/serve.rs authorize_and_apply, build_manage_query_reply;
\* crates/database/pinc/src/transport.rs PincTransport::get_peer_identity;
\* crates/entry-points/ffi/src/target.rs Caller::context;
\* crates/database/pg-compat/src/handler/auth.rs DIDAuthHandler::on_startup, ensure_session_live, session_caller;
\* crates/database/pg-compat/src/handler/execute.rs execute_sql;
\* crates/database/pg-compat/src/handler/mod.rs DefraQueryHandler::execute_graphql;
\* crates/engine/query/src/runner/turn.rs QueryRunner::drive;
\* crates/foundation/defra-core/src/request_context.rs RequestContext::authorization_valid_now.
EXTENDS Naturals, FiniteSets

CONSTANTS
  NoFallback,           \* TRUE: a request with no token acts as no one
  CheckAudience,        \* TRUE: the shared decision checks the audience
  DispatchRecheck,      \* TRUE: dispatch refuses an expired authorization
  SharedFunction,       \* TRUE: P2P asks the shared decision, not a copy
  KeepOrder,            \* TRUE: the signature is checked before the times
  DispatchOnlyAdmitted, \* TRUE: only an admitted request is dispatched
  FfiSharedContext,     \* TRUE: FFI builds its context with request_context
  PgStatementCheck,     \* TRUE: a pg statement checks the session's expiry
  PgCarriesExp,         \* TRUE: a pg statement carries the expiry to dispatch
  KeyGate              \* TRUE: only HTTP accepts a verify-only (BLS) key

\* The last tick the clock reaches.
MaxTime == 2
\* How far apart two clocks may be and still agree: one tick.
Skew == 1
\* The ticks.
Times == 0..MaxTime
\* The mark of a context with no expiry (an anonymous one).
NoExp == 99
\* The most statements a Postgres-wire session runs here.
MaxRuns == 2

\* The doors a request comes in by.
Surfaces == {"HTTP", "P2P", "PG", "FFI"}
\* The doors that check a token themselves, with the shared decision.
Verifiers == {"HTTP", "P2P", "PG"}
\* The doors whose admitted request is dispatched once (all but PG, whose
\* session runs statements instead).
Dispatchers == Surfaces \ {"PG"}
\* The audiences each verifying door answers to: the HTTP request's Host,
\* the P2P node's peer ID and the Postgres server's configured audience all
\* name "A" here, so the doors' answers can be compared; "B" is another
\* node. (HTTP's extra allowed-origin hosts are the Lean model's
\* `any_listed_audience_accepts`.)
AudOf == [s \in Verifiers |-> {"A"}]

\* The refusal reasons, in the contract's order of checks.
Reasons == {"MissingKeyType", "InvalidSubject", "InvalidToken", "NotYetValid",
            "Expired", "MissingAudience", "AudienceMismatch", "UnsupportedKeyType"}
\* Every answer a door can give: anonymous, accepted, FFI's trusted, a refusal.
Outcomes == {"anon", "accept", "trusted"} \cup Reasons

\* Every token: whether its key_type claim is present and a string; whether
\* that names a supported key type and its subject is a public key of it (a
\* key_type naming no type is refused as an invalid subject, as the code
\* and Go refuse it); its signature genuine and bound to its issuer; its
\* nbf, its exp, the audiences it names, whether its exp is readable
\* (`expReadable`, FFI's `unverified_expiry`: a token not framed as a JWT
\* has no claim to read), and whether its key can only verify (a
\* `BLS_AUG_V1` / `bls12381` token, which only HTTP's `verify_bearer`
\* accepts; every other door is `verify_bearer_signing_key_only` and
\* refuses it `UnsupportedKeyType`).
Tokens == [kt : BOOLEAN, sub : BOOLEAN, sig : BOOLEAN,
           nbf : {0, 2}, exp : {0, 2}, aud : SUBSET {"A", "B"},
           expReadable : {TRUE, FALSE}, verifyOnly : {TRUE, FALSE}]

\* What a request's Authorization header holds: nothing; `Bearer ` with
\* nothing after it; another scheme (`Basic`); or `Bearer <token>`.
Headers == {[kind |-> "absent"], [kind |-> "emptyBearer"], [kind |-> "basic"]}
             \cup {[kind |-> "bearer", tok |-> t] : t \in Tokens}

\* Who a context acts as: no one, the token's signer, or the node.
Ids == {"none", "alice", "node"}
\* A request's context: who it acts as, whether it carries the bearer, and
\* the tick its authorization runs out at (NoExp for never).
Contexts == [id : Ids, bearer : BOOLEAN, exp : {0, 2, NoExp}]

VARIABLES
  hdr,        \* the header every door is shown
  now,        \* the clock
  phase,      \* each door's request: idle, arrived, admitted, refused,
              \* dispatched, expired (refused at dispatch), or closed (a
              \* pg session ended by its token's expiry)
  decision,   \* each door's answer, "pending" until it decides
  decidedAt,  \* the tick each door decided at
  ctx,        \* the context each door built
  late,       \* TRUE once a door ran something after its authorization ran out
  pgRuns,     \* how many statements the pg session ran
  pgPending   \* the pg statement waiting for dispatch: "none", or one admitted
              \* while the session was "live", or "late", at or after its exp

\* Every variable, for stuttering steps.
vars == <<hdr, now, phase, decision, decidedAt, ctx, late, pgRuns, pgPending>>

\* The context of a request that has not been decided: no one, no bearer.
Blank == [id |-> "none", bearer |-> FALSE, exp |-> NoExp]

\* The shared `request_context`: acting as `id` (no one for "none"), carrying
\* the bearer only when someone is named, dispatched only before `exp`.
RequestContext(id, bearer, exp) ==
  \* the identity, the bearer only for a named identity, and the expiry
  [id |-> id, bearer |-> (id # "none" /\ bearer), exp |-> exp]

\* Whether a context may still be dispatched at tick `t`
\* (`RequestContext::authorization_valid_at`): no expiry, or before it.
ValidAt(c, t) == c.exp = NoExp \/ t < c.exp

\* --- The contract, written as a list of checks -----------------------------

\* The checks in the contract's order, by number. Check 3 is what
\* `from_token` runs after the key type and subject: the claims
\* `IdentityClaims` requires (`exp` among them, so a token whose `exp` is
\* missing or unreadable fails it) and the signature.
Order == <<"MissingKeyType", "InvalidSubject", "InvalidToken", "UnsupportedKeyType",
           "NotYetValid", "Expired", "MissingAudience", "AudienceMismatch">>

\* Whether check number `i` passes for token `t`, audiences `auds`, at `n`.
\* `verifyOnlyOk` is whether the door accepts a verify-only key (only HTTP).
Passes(i, t, auds, n, verifyOnlyOk) ==
  CASE i = 1 -> t.kt                        \* a key_type string
    [] i = 2 -> t.sub                       \* a known type, subject of it
    [] i = 3 -> t.sig /\ t.expReadable      \* from_token: claims and signature
    [] i = 4 -> ~(KeyGate /\ ~verifyOnlyOk /\ t.verifyOnly) \* the shared key gate
    [] i = 5 -> ~(t.nbf > n + Skew)         \* not used before nbf
    [] i = 6 -> ~(t.exp + Skew < n)         \* not used after exp
    [] i = 7 -> t.aud # {}                  \* an audience is named
    [] OTHER -> t.aud \cap auds # {}        \* one of the door's audiences

\* The contract's answer for a token: the first check that fails names the
\* refusal; a token that passes them all is accepted.
FirstFailing(t, auds, n, verifyOnlyOk) ==
  \* the failing checks
  LET failing == {i \in 1..8 : ~Passes(i, t, auds, n, verifyOnlyOk)}
  \* the smallest one names the reason, none means accepted
  IN IF failing = {} THEN "accept"
     ELSE Order[CHOOSE i \in failing : \A j \in failing : i <= j]

\* --- The code: the shared decision, as the Rust writes it -----------------

\* `verify_bearer`: one check after another, the first failing one refuses.
\* A RED build may reorder the signature after the times, or skip the
\* audience. `verifyOnly` (a `BLS_AUG_V1` key) is accepted only by HTTP; the
\* other doors run `verify_bearer_signing_key_only` and refuse it
\* `UnsupportedKeyType` after the signature check, as the shared gate does.
VerifyBearer(t, auds, n, verifyOnlyOk) ==
  IF ~t.kt THEN "MissingKeyType"                          \* key type first
  ELSE IF ~t.sub THEN "InvalidSubject"                    \* then the subject
  ELSE IF KeepOrder /\ (~t.sig \/ ~t.expReadable) THEN "InvalidToken" \* then the claims and signature
  ELSE IF (KeyGate /\ ~verifyOnlyOk) /\ t.verifyOnly THEN "UnsupportedKeyType" \* a verify-only key elsewhere
  ELSE IF t.nbf > n + Skew THEN "NotYetValid"             \* then nbf
  ELSE IF t.exp + Skew < n THEN "Expired"                 \* then exp
  ELSE IF ~KeepOrder /\ (~t.sig \/ ~t.expReadable) THEN "InvalidToken" \* RED: signature late
  ELSE IF CheckAudience /\ t.aud = {} THEN "MissingAudience"            \* aud named
  ELSE IF CheckAudience /\ t.aud \cap auds = {} THEN "AudienceMismatch" \* aud ours
  ELSE "accept"                                           \* every check passed

\* `authenticate`: no token (no header, or an empty bearer) is anonymous;
\* another scheme is an invalid token; a bearer token is verified.
Authenticate(h, auds, n, verifyOnlyOk) ==
  CASE h.kind \in {"absent", "emptyBearer"} -> "anon"     \* nobody
    [] h.kind = "basic" -> "InvalidToken"                 \* not a bearer
    [] OTHER -> VerifyBearer(h.tok, auds, n, verifyOnlyOk) \* check the token

\* What P2P's `verify_actor_token` answers: the bare token it is handed goes
\* to `verify_bearer`. A header with no bearer token stands for a request
\* handed no JWT (an empty token, or a scheme around it), refused as an
\* invalid token: a P2P door has no anonymous caller.
Handed(h, auds, n) ==
  \* a P2P door is `verify_bearer_signing_key_only`: no verify-only key
  IF h.kind = "bearer" THEN VerifyBearer(h.tok, auds, n, FALSE) \* check the token
  ELSE "InvalidToken"                                     \* no JWT: refused

\* The shared decision door `s` answers with: P2P's on a bare token, the
\* others' on a header.
Shared(s, h, auds, n) ==
  IF s = "P2P" THEN Handed(h, auds, n)                    \* a bare token
  ELSE Authenticate(h, auds, n, s = "HTTP")               \* a header; only HTTP takes a verify-only key

\* The copy a surface kept before the change: it never looked at nbf. Only a
\* RED build has P2P use it.
CopyDecision(h, auds, n) ==
  IF h.kind # "bearer" THEN "InvalidToken"                \* no JWT: refused
  ELSE
       LET t == h.tok IN                                  \* the token
       IF ~t.kt THEN "MissingKeyType"                     \* key type
       ELSE IF ~t.sub THEN "InvalidSubject"               \* subject
       ELSE IF ~t.sig THEN "InvalidToken"                 \* signature
       ELSE IF t.exp + Skew < n THEN "Expired"            \* exp, nbf forgotten
       ELSE IF t.aud = {} THEN "MissingAudience"          \* aud named
       ELSE IF t.aud \cap auds = {} THEN "AudienceMismatch" \* aud ours
       ELSE "accept"                                      \* accepted

\* What verifying door `s` answers now: its shared decision, or P2P's copy
\* in a RED build.
DoorDecision(s) ==
  IF s = "P2P" /\ ~SharedFunction THEN CopyDecision(hdr, AudOf[s], now)
  ELSE Shared(s, hdr, AudOf[s], now)

\* The token FFI is handed: a bearer header's token; any other header hands
\* it none (FFI has no schemes, its host hands it a token or nothing).
FfiHasToken == hdr.kind = "bearer"

\* FFI's `unverified_expiry`: the token's exp when its host-shaped token
\* carries a readable one, no expiry when it does not.
FfiExp ==
  IF hdr.tok.expReadable THEN hdr.tok.exp ELSE NoExp

\* The context a door builds for its answer. A pg statement carries its
\* caller and the login's exp to dispatch, but no bearer.
ContextFor(s, d) ==
  CASE d = "accept" -> RequestContext("alice", s # "PG", hdr.tok.exp)  \* the signer
    [] d = "trusted" ->
       IF FfiSharedContext THEN RequestContext("alice", TRUE, FfiExp) \* shared
       ELSE [id |-> "alice", bearer |-> TRUE, exp |-> NoExp]    \* RED: no expiry
    [] d = "anon" ->
       IF NoFallback THEN RequestContext("none", FALSE, NoExp)  \* no one
       ELSE [id |-> "node", bearer |-> FALSE, exp |-> NoExp]    \* RED: the node
    [] OTHER -> Blank                                           \* refused: none

\* Every variable holds a value of its kind.
TypeOK ==
  /\ hdr \in Headers                                   \* a header
  /\ now \in Times                                     \* a tick
  /\ phase \in [Surfaces -> {"idle", "arrived", "admitted", "refused",
                             "dispatched", "expired", "closed"}] \* a phase per door
  /\ decision \in [Surfaces -> Outcomes \cup {"pending"}] \* an answer per door
  /\ decidedAt \in [Surfaces -> Times]                 \* a tick per door
  /\ ctx \in [Surfaces -> Contexts]                    \* a context per door
  /\ late \in [Surfaces -> BOOLEAN]                    \* a flag per door
  /\ pgRuns \in 0..MaxRuns                             \* statements run
  /\ pgPending \in {"none", "live", "late"}            \* a statement waiting

\* The start: any header, the clock at zero, every door idle.
Init ==
  /\ hdr \in Headers                                   \* any header
  /\ now = 0                                           \* the first tick
  /\ phase = [s \in Surfaces |-> "idle"]               \* nothing arrived
  /\ decision = [s \in Surfaces |-> "pending"]         \* nothing decided
  /\ decidedAt = [s \in Surfaces |-> 0]                \* no tick yet
  /\ ctx = [s \in Surfaces |-> Blank]                  \* no context yet
  /\ late = [s \in Surfaces |-> FALSE]                 \* nothing dispatched
  /\ pgRuns = 0                                        \* no statement yet
  /\ pgPending = "none"                                \* none waiting

\* The request reaches door `s`.
Arrive(s) ==
  /\ phase[s] = "idle"                                 \* not yet there
  /\ phase' = [phase EXCEPT ![s] = "arrived"]          \* now it is
  /\ UNCHANGED <<hdr, now, decision, decidedAt, ctx, late, pgRuns, pgPending>>

\* Door `s` decides who the request acts as, and builds its context.
Authenticate_(s) ==
  /\ phase[s] = "arrived"                              \* it arrived
  /\ LET d == IF s \in Verifiers THEN DoorDecision(s)  \* the shared decision
              ELSE IF FfiHasToken THEN "trusted"       \* FFI trusts its host
              ELSE "anon"                              \* FFI with no token
     IN /\ decision' = [decision EXCEPT ![s] = d]      \* record the answer
        /\ decidedAt' = [decidedAt EXCEPT ![s] = now]  \* and when
        /\ ctx' = [ctx EXCEPT ![s] = ContextFor(s, d)] \* build the context
        /\ phase' = [phase EXCEPT ![s] =               \* admitted or refused
                       IF d \in Reasons THEN "refused" ELSE "admitted"]
  /\ UNCHANGED <<hdr, now, late, pgRuns, pgPending>>

\* Door `s` hands the request to the database, which re-checks the expiry
\* (`QueryRunner::drive`; P2P's `ensure_live`): one past it is refused with
\* `request authorization expired before dispatch`.
Dispatch(s) ==
  /\ s \in Dispatchers                                 \* a door that dispatches
  /\ \/ phase[s] = "admitted"                          \* admitted requests
     \/ ~DispatchOnlyAdmitted /\ phase[s] = "refused"  \* RED: refused ones too
  /\ IF DispatchRecheck /\ ~ValidAt(ctx[s], now)       \* ran out: refuse
     THEN /\ phase' = [phase EXCEPT ![s] = "expired"]  \* refused at dispatch
          /\ UNCHANGED late                            \* nothing ran
     ELSE /\ phase' = [phase EXCEPT ![s] = "dispatched"] \* it runs and writes
          /\ late' = [late EXCEPT ![s] = ~ValidAt(ctx[s], now)] \* ran out?
  /\ UNCHANGED <<hdr, now, decision, decidedAt, ctx, pgRuns, pgPending>>

\* The logged-in Postgres-wire session admits a statement. `execute_sql`
\* first asks `ensure_session_live`: at or after the login token's exp (no
\* skew) the statement does not run, and the FATAL error closes the session.
\* An anonymous session has no exp and never expires.
Admit ==
  /\ phase["PG"] = "admitted"                          \* the session is open
  /\ pgPending = "none"                                \* one statement at a time
  /\ pgRuns < MaxRuns                                  \* bound the model
  /\ IF PgStatementCheck /\ ~ValidAt(ctx["PG"], now)   \* the token ran out
     THEN /\ phase' = [phase EXCEPT !["PG"] = "closed"] \* FATAL: closed
          /\ UNCHANGED pgPending                       \* nothing waits
     ELSE /\ pgPending' = IF ValidAt(ctx["PG"], now)   \* it waits for dispatch,
                          THEN "live" ELSE "late"      \* RED: admitted late
          /\ UNCHANGED phase                           \* the session stays open
  /\ UNCHANGED <<hdr, now, decision, decidedAt, ctx, late, pgRuns>>

\* The admitted statement reaches the database, maybe ticks later. It acts
\* in the context `session_caller` gives it, the session's caller until the
\* token's exp, which the query runner re-checks: one past it is refused with
\* `request authorization expired before dispatch` and runs nothing, the
\* session stays open and its next statement ends it. A RED build carries
\* the caller without the exp.
Run ==
  /\ pgPending # "none"                                \* a statement waits
  /\ LET carried == IF PgCarriesExp THEN ctx["PG"]     \* the session's context
                    ELSE [ctx["PG"] EXCEPT !.exp = NoExp] \* RED: no expiry
     IN IF DispatchRecheck /\ ~ValidAt(carried, now)   \* ran out: refuse
        THEN UNCHANGED <<late, pgRuns>>                \* nothing ran
        ELSE /\ pgRuns' = pgRuns + 1                   \* the statement runs
             /\ late' = [late EXCEPT !["PG"] =         \* after the exp?
                           late["PG"] \/ ~ValidAt(ctx["PG"], now)]
  /\ pgPending' = "none"                               \* it is done
  /\ UNCHANGED <<hdr, now, phase, decision, decidedAt, ctx>>

\* The clock moves on one tick.
Tick ==
  /\ now < MaxTime                                     \* not at the end
  /\ now' = now + 1                                    \* one tick later
  /\ UNCHANGED <<hdr, phase, decision, decidedAt, ctx, late, pgRuns, pgPending>>

\* Any door may take its next step, or the clock may tick.
Next ==
  \/ \E s \in Surfaces : Arrive(s) \/ Authenticate_(s) \/ Dispatch(s)
  \/ Admit
  \/ Run
  \/ Tick

\* Start, then take steps.
Spec == Init /\ [][Next]_vars

\* Whether door `s` has decided.
Decided(s) == decision[s] # "pending"

\* One decision: every verifying door answers what its shared decision
\* answers for its header, audiences and tick.
INV_OneDecision ==
  \A s \in Verifiers :
    Decided(s) => decision[s] = Shared(s, hdr, AudOf[s], decidedAt[s])

\* Same answer: two verifying doors with the same audiences that decided at
\* the same tick gave the same answer for the same token -- except the one
\* per-door rule: HTTP alone accepts a verify-only key (`BLS_AUG_V1`), which
\* `verify_bearer_signing_key_only` refuses everywhere else. So a verify-only
\* token may diverge only when one of the two doors is HTTP.
INV_SameAnswer ==
  \A s1, s2 \in Verifiers :
    (hdr.kind = "bearer" /\ Decided(s1) /\ Decided(s2) /\ AudOf[s1] = AudOf[s2]
       /\ decidedAt[s1] = decidedAt[s2]) =>
      decision[s1] = decision[s2]
      \/ (KeyGate /\ hdr.tok.verifyOnly /\ (s1 = "HTTP" \/ s2 = "HTTP"))

\* A verify-only key is HTTP's alone: every other verifying door runs
\* `verify_bearer_signing_key_only` and answers `UnsupportedKeyType` for it,
\* whatever the token's times and audience.
INV_VerifyOnlyIsHttpOnly ==
  \A s \in Verifiers :
    \* only a token `from_token` parses can be said to be verify-only
    Decided(s) /\ hdr.kind = "bearer" /\ hdr.tok.verifyOnly
      /\ hdr.tok.kt /\ hdr.tok.sub /\ hdr.tok.sig /\ hdr.tok.expReadable
      /\ s # "HTTP"
      => decision[s] = "UnsupportedKeyType"

\* A request with no token acts as no one on every door: not the node, not a
\* configured identity.
INV_AnonymousIsNoOne ==
  \A s \in Surfaces : decision[s] = "anon" => ctx[s] = Blank

\* An accepted token names one of the door's audiences.
INV_AudienceNamed ==
  \A s \in Verifiers :
    decision[s] = "accept" => hdr.tok.aud \cap AudOf[s] # {}

\* A token is accepted exactly when it passes every check, and then the
\* request acts as its signer until its exp.
INV_AcceptIffAllPass ==
  \A s \in Verifiers : Decided(s) /\ hdr.kind = "bearer" =>
    /\ (decision[s] = "accept"
          <=> FirstFailing(hdr.tok, AudOf[s], decidedAt[s], s = "HTTP") = "accept")
    /\ decision[s] = "accept" =>
         ctx[s] = [id |-> "alice", bearer |-> (s # "PG"), exp |-> hdr.tok.exp]

\* Nothing is dispatched after its authorization ran out.
INV_NoDispatchExpired ==
  \A s \in Dispatchers : ~late[s]

\* A refused request never runs, so it writes nothing; a refused pg login
\* runs no statement.
INV_RefusedWritesNothing ==
  /\ \A s \in Dispatchers : phase[s] = "dispatched" => decision[s] \notin Reasons
  /\ phase["PG"] = "refused" => pgRuns = 0

\* No Postgres-wire statement runs at or after the session token's exp.
INV_PgNoStatementAfterExp ==
  ~late["PG"]

\* A statement made at or after the session's login token expired is not
\* admitted: it ends the session with a FATAL error.
INV_PgClosesAtExp ==
  pgPending # "late"

\* A closed Postgres-wire session stays closed and runs nothing more.
PROP_PgClosedRunsNothing ==
  [][phase["PG"] = "closed" =>
       (phase'["PG"] = "closed" /\ pgRuns' = pgRuns)]_vars

\* A refusal names the first check that fails, in the contract's order.
INV_ReasonOrder ==
  \A s \in Verifiers : decision[s] \in Reasons /\ hdr.kind = "bearer" =>
    decision[s] = FirstFailing(hdr.tok, AudOf[s], decidedAt[s], s = "HTTP")

\* FFI and HTTP build the same context for the same caller, bearer and exp:
\* a token that carries a readable exp bounds both, and one whose host handed
\* it without a readable exp bounds neither. (A token with no readable exp
\* cannot pass `authenticate` -- `IdentityClaims` requires `exp` -- so HTTP
\* never accepts one; both contexts then carry no expiry.) -/
INV_SharedContext ==
  (decision["HTTP"] = "accept" /\ decision["FFI"] = "trusted")
    => ctx["HTTP"] = ctx["FFI"]
====
