---- MODULE ViewAcpPreparation ----
\* A twin AddView checks an external ACP registration before committing its
\* view. Another failed request can claim that object, remove it and leave
\* a cleanup marker. The twin must check the provider again if that marker
\* changed. Separately, waiting must not forget an object this request
\* registered: a later failure still has to undo that registration.
\* Rust: txn/view_acp.rs DbTxn::prepare_view_collection_registrations and
\* txn/registry/views.rs DbTransactionRegistry::add_view_collections.
EXTENDS Naturals
\* Naturals supplies the bounded cleanup steps and marker values.
CONSTANTS CheckMarker, KeepOwned, CleanupRemoves, InitialMarker, FreshGeneration
\* These switches protect a terminal request and keep commit and undo outside a live claim.
CONSTANTS CheckClaim, CheckCommit, CheckUndo
\* InitialMarker may survive an earlier process; FreshGeneration prevents reuse.
\* CheckMarker validates the prepared input's marker; KeepOwned retains
\* cleanup ownership across waits. CleanupRemoves chooses an active cleanup
\* or a stale claim that was left without removing the object.
VARIABLES phase, cleanup, provider, prepared, owned, requested
\* phase is the twin's next step; cleanup is 0=absent, 1=claimed,
\* 2=provider removal finished, 3=marker settled. The remaining values are
\* the provider's registration, the prepared marker, and request ownership.
\* requested keeps the marker captured before the external call began.
vars == <<phase, cleanup, provider, prepared, owned, requested>>
\* All state that a transition or stutter can touch.
Marker == IF cleanup = 0 THEN InitialMarker ELSE IF cleanup < 3 THEN 1
          ELSE IF FreshGeneration THEN InitialMarker + 3 ELSE InitialMarker
\* Removal does not change the claim key; starting and finishing cleanup do.
Cleaning == cleanup = 1 \/ cleanup = 2
\* A claimed object is unavailable until its marker is settled.
Init ==
  /\ phase = "ready" \* The request has checked the provider once.
  /\ cleanup = 0 \* No cleanup claim existed when it checked.
  /\ provider = TRUE \* The object was registered at that check.
  /\ prepared = InitialMarker \* Its answer belongs to the durable original marker.
  /\ requested = InitialMarker \* The first provider request used that marker.
  /\ owned = ~CleanupRemoves \* In the stale-claim case this request registered it.
Claim ==
  /\ cleanup = 0 /\ (CheckClaim => phase \notin {"committed", "failed"}) \* A committed definition prevents cleanup's validated claim.
  /\ cleanup' = 1 \* The claim key changes before the provider call.
  /\ UNCHANGED <<phase, provider, prepared, owned, requested>> \* Claiming registers and removes nothing.
Remove ==
  /\ cleanup = 1 \* The claim is held before removal.
  /\ cleanup' = 2 \* The provider call has finished.
  /\ provider' = IF CleanupRemoves THEN FALSE ELSE provider \* A stale claim removed nothing.
  /\ UNCHANGED <<phase, prepared, owned, requested>> \* A caller's cached answer remains stale.
Finish ==
  /\ cleanup = 2 \* The provider call precedes marker settlement.
  /\ cleanup' = 3 \* The durable finished marker differs from the old claim.
  /\ UNCHANGED <<phase, provider, prepared, owned, requested>> \* Finishing cannot restore a removed object.
Wait ==
  /\ phase = "ready" /\ Cleaning /\ (CheckMarker => prepared = Marker) \* Staging sees a live claim after matching the prepared input.
  /\ phase' = "waiting" \* Autocommit waits outside its attempt.
  /\ owned' = IF KeepOwned THEN owned ELSE FALSE \* RED forgets this request's earlier registration.
  /\ UNCHANGED <<cleanup, provider, prepared, requested>> \* Waiting has no provider effect.
Wake ==
  /\ phase = "waiting" /\ ~Cleaning \* The claim has settled.
  /\ phase' = "input" \* The next attempt obtains a fresh provider answer.
  /\ UNCHANGED <<cleanup, provider, prepared, owned, requested>> \* Ownership is not a cache entry to clear.
Stale ==
  /\ phase = "ready" /\ CheckMarker /\ prepared /= Marker \* Any changed marker invalidates the old answer before staging.
  /\ phase' = "input" \* Request an answer at the marker this attempt saw.
  /\ UNCHANGED <<cleanup, provider, prepared, owned, requested>> \* Invalidating an answer forgets no owned object.
RequestInput ==
  /\ phase = "input" \* An attempt reads the marker before requesting provider work.
  /\ requested' = Marker /\ phase' = "calling" \* That request carries its exact marker.
  /\ UNCHANGED <<cleanup, provider, prepared, owned>> \* Capturing an input request calls no provider.
Recheck ==
  /\ phase = "calling" \* Provider work runs only after releasing the attempt.
  /\ phase' = "ready" /\ prepared' = requested \* A later answer retains the request's marker, not the current one.
  /\ owned' = (owned \/ ~provider) \* A skipped registration does not erase earlier ownership.
  /\ provider' = TRUE \* A missing object is registered again.
  /\ UNCHANGED <<cleanup, requested>> \* Provider work cannot finish another cleanup or restamp its answer.
Commit ==
  /\ phase = "ready" /\ (CheckCommit => ~Cleaning) \* No claim may be crossed at commit.
  /\ (CheckMarker => prepared = Marker) \* Regolith validates the marker read used by this attempt.
  /\ phase' = "committed" \* The view now depends on the provider object.
  /\ UNCHANGED <<cleanup, provider, prepared, owned, requested>> \* Committing does not call the provider.
Fail ==
  /\ phase = "ready" /\ (CheckUndo => ~Cleaning) \* Cleanup of this request follows any older claim.
  /\ phase' = "failed" \* The request gives up without defining a view.
  /\ provider' = IF owned THEN FALSE ELSE provider \* Undo only this request's registrations.
  /\ UNCHANGED <<cleanup, prepared, owned, requested>> \* Failure changes no input marker.
Next == Claim \/ Remove \/ Finish \/ Wait \/ Wake \/ Stale \/ RequestInput \/ Recheck \/ Commit \/ Fail \/ UNCHANGED vars
\* One cleanup or request step, or a terminal request remaining terminal.
Spec == Init /\ [][Next]_vars
\* Begin with a checked registration and interleave only these steps.
INV_CommittedObjectExists == phase = "committed" => provider
\* A committed view never relies on an object removed after its provider check.
INV_OwnRegistrationIsUndone == phase = "failed" /\ ~CleanupRemoves => ~provider
\* A request that registered an object still undoes it after waiting and failing.
\* An owned object is not undone while another cleanup holds the claim.
INV_OwnUndoWaitsForClaim == (phase = "failed" /\ owned) => ~Cleaning
====
