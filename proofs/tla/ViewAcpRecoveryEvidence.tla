---- MODULE ViewAcpRecoveryEvidence ----
\* A durable intent names a provider call. Its actor can also own an object
\* registered by a twin, so that observation never proves who registered it.
\* A verified ownership result and exact cleanup authority are both needed.
\* A lost cleanup reply keeps its claim until an attributable outcome.
\* Planned Rust seam: txn/mod.rs OwedAcpRegistration and
\* txn/registry/views.rs DB::claim_view_acp_cleanup and startup claim recovery.
\* Provider seam: acp::DocumentACP::command_authority and acp::OwedJournal.
CONSTANT Guard
\* Guard names the rule a RED removes.
VARIABLES phase, proof, authority, claimed, owned, submitted
\* proof is attributable evidence; authority authorizes this cleanup command.
\* owned is the provider truth: the request, not a twin, created the object.
vars == <<phase, proof, authority, claimed, owned, submitted>>
\* The registration intent exists before provider side effects.
Init ==
  /\ phase = "intent" /\ proof = FALSE /\ authority = FALSE /\ claimed = FALSE
  /\ owned = FALSE /\ submitted = FALSE
\* The lost reply may have applied our call, or the twin may own the object.
LoseRegistrationReply ==
  /\ phase = "intent" /\ phase' = "awaiting evidence" /\ owned' \in BOOLEAN
  /\ UNCHANGED <<proof, authority, claimed, submitted>>
\* Only evidence tied to this intent can identify our own registration.
Observe ==
  /\ phase = "awaiting evidence" /\ (owned \/ Guard = "evidence")
  /\ proof' = TRUE /\ phase' = "awaiting authority"
  /\ UNCHANGED <<authority, claimed, owned, submitted>>
\* Credentials may be absent or revoked; fresh valid authority enables a retry.
Authorize ==
  /\ phase \in {"awaiting authority", "claimed"} /\ ~authority /\ authority' = TRUE
  /\ UNCHANGED <<phase, proof, claimed, owned, submitted>>
\* Authority may expire after it was acquired, even after the claim landed.
Revoke ==
  /\ phase \in {"awaiting authority", "claimed"} /\ authority /\ authority' = FALSE
  /\ UNCHANGED <<phase, proof, claimed, owned, submitted>>
\* Claim storage before making the outside call; restart can see this marker.
Claim ==
  /\ phase = "awaiting authority" /\ proof /\ (authority \/ Guard = "authority")
  /\ phase' = "claimed" /\ claimed' = TRUE
  /\ UNCHANGED <<proof, authority, owned, submitted>>
\* Recheck command authority at submission, after the durable claim.
Send ==
  /\ phase = "claimed" /\ claimed /\ (authority \/ Guard = "authority")
  /\ phase' = "in flight" /\ submitted' = TRUE
  /\ UNCHANGED <<proof, authority, owned, claimed>>
\* Restart or an unreadable reply cannot clear an unresolved claim.
LoseCleanupReply ==
  /\ phase = "in flight" /\ phase' = "awaiting cleanup outcome"
  /\ claimed' = IF Guard = "claim" THEN FALSE ELSE claimed
  /\ UNCHANGED <<proof, authority, owned, submitted>>
\* A proved successful cleanup lets the durable claim settle.
ProveApplied ==
  /\ phase \in {"in flight", "awaiting cleanup outcome"} /\ claimed
  /\ phase' = "done" /\ claimed' = FALSE
  /\ UNCHANGED <<proof, authority, owned, submitted>>
\* A proved refusal has no delayed effect. Release the claim, keep ownership
\* evidence, and wait for valid authority before attempting cleanup again.
ProveNotApplied ==
  /\ phase \in {"in flight", "awaiting cleanup outcome"} /\ claimed
  /\ phase' = "awaiting authority" /\ claimed' = FALSE
  /\ authority' = FALSE /\ submitted' = FALSE
  /\ UNCHANGED <<proof, owned>>
\* Without provider evidence or authority the request may stay parked.
Next == LoseRegistrationReply \/ Observe \/ Authorize \/ Revoke \/ Claim \/ Send \/ LoseCleanupReply \/ ProveApplied \/ ProveNotApplied
Spec == Init /\ [][Next]_vars
\* A twin's object is never submitted for cleanup as if it were ours.
INV_OnlyAttributedCleanup == submitted => owned
\* Registration credentials alone cannot authorize cleanup.
INV_ExactAuthority == submitted => authority
\* Restart must not expose an object to a twin while its archive may land.
INV_InFlightRetainsClaim == (phase \in {"in flight", "awaiting cleanup outcome"}) => claimed
====
