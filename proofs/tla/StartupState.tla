---- MODULE StartupState ----
\* The story, in plain words.
\*
\* A client of a deployment's home starts a light client and has to establish
\* its first authenticated revision ("initial state"). The home is often quiet:
\* with no traffic it finalizes no new block, so the header stream carries
\* nothing to wait for. The client therefore races two ways to the first
\* state: the stream's wait for height 1 under the startup deadline
\* (`AcpLightClient::wait_for_height`), and a local witness challenge to the
\* home (`HeaderChain::refresh_local_home`) that authenticates the head the
\* home already finalized. The race ends at whichever completes first; the
\* stream owns the deadline.
\*
\* The challenge can be missed: a busy home answers that its evidence is not
\* ready (JSON-RPC -32002), so the attempt fails without authenticating
\* anything. A missed challenge is not an answer; the client asks again after
\* a pause. The pause doubles after every miss, up to a cap, and each pause is
\* drawn at random between half the current one and all of it, so readers of
\* one home that were turned away together do not come back together.
\*
\* The bug this fixes: the client asked once, and on a missed challenge it
\* gave up and waited for the stream-only deadline. A quiet home sends no
\* header, so the startup failed after the full deadline although a second
\* challenge moments later would have succeeded.
\*
\* What must never happen:
\*   * a startup fails although the home answers the challenge within its
\*     bounded number of misses before the stream's deadline (INV_HealthyStarts);
\*   * a startup fails before the stream's deadline (INV_FailsOnlyAtDeadline);
\*   * a retry pause grows without the cap, so the last challenge lands after
\*     the deadline (the Red_Uncapped configuration).
\*
\* Code it models (defradb.rs):
\*   crates/engine/vera/src/vera_rs/provider/verified.rs initial_state,
\*       initial_state_with, Startup, STARTUP_PAUSE_CAP, BUSY_PAUSE, JITTER
\*   crates/building-blocks/inputs/src/retry.rs Jitter::pause (a pause drawn
\*       between half of BUSY_PAUSE and all of it)
\*   crates/engine/vera/src/vera_rs/provider.rs VeraRsProvider::connect (the
\*       startup race runs only for a followed home schedule)
\*   vera-light-client:src/header_sync.rs HeaderChain::wait_for_height,
\*       HeaderChain::refresh_local_home
\*
\* Correspondence table (model -> Rust):
\*   Challenge         initial_state_with starts the witness: calls
\*                     `refresh_local_home()` before its gate
\*   Refuse            `refresh_local_home` returns Err: the witness logs and
\*                     sleeps `JITTER.pause(pause)` when Retry is TRUE
\*   Accept            the same call returns Ok: the select returns Ok(())
\*   Sleep, full       the witness sleeps the drawn pause and doubles the next
\*                     full pause, capped at STARTUP_PAUSE_CAP (`pause * 2`
\*                     `.min(Duration::from_secs(2))`); Jitter::pause draws in
\*                     [full - full/2, full]
\*   StreamState       `wait_for_height(1, deadline)` succeeds first: the
\*                     stream future owns the startup deadline
\*   Timeout           `wait_for_height(1, deadline)` returns the timeout: the
\*                     select takes the Left (stream) result as a Config error
\*   Retry             the `while let Err(error)` loop around the challenge;
\*                     FALSE models asking once and then waiting on the stream
\*   Capped            the `.min(Duration::from_secs(2))` cap on the backoff
\*   Misses            how many challenges the home refuses before it answers
\*                     (e.g. a holder that refuses the first challenge with
\*                     -32002, then answers); keeps the model finite and
\*                     forces a healthy home to accept the next challenge
\*   Base, Cap         BUSY_PAUSE and STARTUP_PAUSE_CAP in model steps; the
\*                     model uses small numbers for the same ratios
\*   Patience          the startup deadline (`tuning.receipt_timeout`)
\*   StreamDelivers    whether the header stream brings the first header on
\*                     its own; FALSE for a quiet home
EXTENDS Naturals
\* RED configurations break one guard: no retry, or no cap on the backoff.
CONSTANTS Retry, Capped, StreamDelivers, Misses, Base, Cap, Patience
\* The startup's phase, time since it began, misses so far, challenges asked,
\* the full backoff for the next pause, and the pause last drawn.
VARIABLES pc, clock, misses, challenges, full, pause
\* Every variable for stuttering steps.
vars == <<pc, clock, misses, challenges, full, pause>>
\* The full pause the backoff allows next: doubled, and capped when Capped.
NextFull(f) == IF Capped THEN (IF 2 * f < Cap THEN 2 * f ELSE Cap) ELSE 2 * f
\* The pauses the jitter can draw from a full pause `f`: half to all of it.
PauseRange(f) == (f - f \div 2) .. f
\* At the start: racing, no time spent, no challenge asked, backoff at its base.
Init == /\ pc = "idle" /\ clock = 0 /\ misses = 0 /\ challenges = 0
        /\ full = Base /\ pause = 0
\* The stream brings the first header before the deadline: startup ends.
StreamState == /\ StreamDelivers /\ clock < Patience
               /\ pc \in {"idle", "inflight", "paused"}
               /\ pc' = "done"
               /\ UNCHANGED <<clock, misses, challenges, full, pause>>
\* The witness asks the home for a challenge, while the deadline has not passed.
Challenge == /\ pc = "idle" /\ clock < Patience
             /\ pc' = "inflight" /\ challenges' = challenges + 1
             /\ UNCHANGED <<clock, misses, full, pause>>
\* The home refuses the challenge (evidence not ready yet, -32002), costing one
\* step. With Retry the client sleeps a drawn pause and challenges again; without
\* Retry it gives up challenging and leaves the deadline to the stream.
Reject == /\ pc = "inflight" /\ misses < Misses
          /\ misses' = misses + 1
          /\ IF Retry
             THEN /\ \E drawn \in PauseRange(full) :
                      /\ pc' = "paused"
                      /\ pause' = drawn
                      /\ full' = NextFull(full)
                      /\ UNCHANGED <<clock, challenges>>
             ELSE /\ pc' = "waiting"
                  /\ UNCHANGED <<clock, full, pause, challenges>>
\* The home has refused its bounded number of challenges and now answers:
\* the startup ends through the local witness, one step later.
Accept == /\ pc = "inflight" /\ misses = Misses /\ clock < Patience
          /\ pc' = "done" /\ clock' = clock + 1
          /\ UNCHANGED <<misses, challenges, full, pause>>
\* The drawn pause elapses: time moves by it and the witness challenges again.
Sleep == /\ pc = "paused"
         /\ pc' = "idle" /\ clock' = clock + pause
         /\ UNCHANGED <<misses, challenges, full, pause>>
\* A client that gave up challenging waits on the stream while time passes.
Wait == /\ pc = "waiting" /\ clock < Patience
        /\ clock' = clock + 1
        /\ UNCHANGED <<pc, misses, challenges, full, pause>>
\* The startup deadline passes before the stream or the witness produced a
\* state: the startup fails with the stream's timeout.
Timeout == /\ pc \in {"idle", "inflight", "paused", "waiting"} /\ clock >= Patience
           /\ pc' = "failed"
           /\ UNCHANGED <<clock, misses, challenges, full, pause>>
\* A finished startup stutters.
Done == /\ pc \in {"done", "failed"}
        /\ UNCHANGED vars
\* Every step of the startup race.
Next == StreamState \/ Challenge \/ Reject \/ Accept \/ Sleep \/ Wait \/ Timeout \/ Done
\* Every possible order and every draw of the jitter.
Spec == Init /\ [][Next]_vars
\* The model's values stay in their kinds.
TypeOK == /\ pc \in {"idle", "inflight", "paused", "waiting", "done", "failed"}
          /\ clock \in Nat /\ misses \in 0..Misses /\ challenges \in Nat
          /\ full \in Nat /\ pause \in Nat
\* A healthy home answers within its misses before the deadline: the startup
\* succeeds, by the stream or the witness.
INV_HealthyStarts == pc # "failed"
\* Structural check: only Timeout enters failed. A failure is the stream's deadline expiry, never an earlier give-up.
INV_FailsOnlyAtDeadline == pc = "failed" => clock >= Patience
====
