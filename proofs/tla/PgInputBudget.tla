---- MODULE PgInputBudget ----
\* The listener admits clients while it has room. One representative client
\* reads until its packet is ready. Even a following packet may arrive with it.
\* crates/database/pg-compat/src/lib.rs: PgServer::run counts connection tasks.
\* crates/database/pg-compat/src/wire/connection.rs: check_frame_length and
\* Connection::next check the header before granting another read.
EXTENDS Naturals  \* Bytes and connection counts are nonnegative.
CONSTANT Fault  \* Choose a guard to remove for a negative run.
VARIABLES slots, used, size, tag, stage  \* Live clients, buffered bytes, length, kind and phase.
vars == <<slots, used, size, tag, stage>>  \* Keep the whole listener state together.
Cap == 8  \* A small stand-in for the byte allowance.
Init == /\ slots = 1 /\ used = 0  \* One client has connected but sent nothing.
        /\ size \in 5..10 /\ tag \in 0..1  \* Untyped or typed, below or above the limit.
        /\ stage = "read"  \* Collect header and payload.
Accept == /\ (slots < 2 \/ (Fault = "Slots" /\ slots = 2))  \* Model capacity two, then one more attempt.
          /\ slots' = slots + 1  \* Reserve one task.
          /\ UNCHANGED <<used, size, tag, stage>>  \* Existing clients are unaffected.
Release == /\ slots > 1 /\ slots' = slots - 1  \* Reap another completed task.
           /\ UNCHANGED <<used, size, tag, stage>>  \* Leave the representative client alone.
Read == /\ stage = "read" /\ UNCHANGED <<slots, size, tag>>  \* Same frame throughout.
        /\ IF used >= 4 + tag /\ size + (IF Fault = "Tag" THEN 0 ELSE tag) > Cap  \* Refuse by header alone.
           THEN /\ stage' = "refuse" /\ UNCHANGED used  \* No read after refusal.
           ELSE IF used >= size + tag  \* A complete message takes priority over another read.
                THEN /\ stage' = "decode" /\ UNCHANGED used  \* An exact fit succeeds.
                ELSE /\ used' \in (used+1)..(used+3)  \* Model different read sizes.
                     /\ (Fault = "Read" \/ used' <= Cap)  \* Shorten the last read.
                     /\ UNCHANGED stage  \* Check again after the read.
Spec == Init /\ [][Accept \/ Release \/ Read]_vars  \* Clients come and go during the read.
\* Each slot and input stays bounded and no oversized frame waits past its header.
INV_Budget == /\ slots <= 2 /\ used <= Cap  \* Bound both resources.
              /\ (stage = "decode" => size + tag <= Cap)  \* Never pass an oversized frame.
              /\ (stage = "refuse" => size + tag > Cap)  \* Never reject an exact fit.
              /\ (stage = "read" /\ used >= 4 + tag /\ size + tag > Cap => ENABLED (Read /\ stage' = "refuse"))  \* Decide immediately.
====
