------------------------ MODULE PendingDagBytes ------------------------
\* Two senders keep work at a receiver. A push, an update and deferred
\* gossip each need room for their resulting record. Evidence stays on disk
\* until discarded. No admission may spend the same space twice.
\* Rust: crates/database/p2p/src/sync/pending_store/store.rs register,
\* quarantine, drop_evidence, sweep; bytes.rs ByteChanges::publish;
\* crates/database/p2p/src/message/pushlog.rs bounded_identifier.
EXTENDS Naturals
CONSTANT Bug                         \* A RED run disables one protection.
VARIABLES live, evidence, charged, sound
vars == <<live, evidence, charged, sound>>   \* All state at a commit boundary.
Roots == 1..3                         \* The first two belong to one source.
Peer(m, r) == IF r = 3 THEN m[3] ELSE m[1] + m[2]  \* One sender's bill.
Total(m) == m[1] + m[2] + m[3]        \* The bill across senders.
Bill(l, e) == [r \in Roots |-> l[r] + e[r]]   \* Count both claims on one root.
Empty == [r \in Roots |-> 0]           \* Nothing stored yet.
Init == /\ live = Empty /\ evidence = Empty   \* No live roots or evidence.
        /\ charged = Empty /\ sound = TRUE    \* No bytes owed or bad decisions.
\* A write may keep or reduce an old bill above a newly lowered ceiling.
Fits(before, after, limit) == after <= limit \/ after <= before
\* A validated transaction sees all earlier commits, including retirements.
Register(r, size, width) ==
  LET next == [live EXCEPT ![r] = size]      \* The full replacement, not a delta.
      actual == Bill(live, evidence)         \* What is on disk before the write.
      final == Bill(next, evidence)          \* What would remain after it.
      debit == IF Bug = "NoCredit" THEN size ELSE size - live[r]  \* Net growth.
      allowed == /\ (Bug = "Width" \/ width <= 2)  \* Small stand-in for 4096.
                 /\ (Bug = "Peer" \/ Peer(charged, r) + debit <= 3)
                 /\ (Bug = "Total" \/ Total(charged) + debit <= 4)
      expected == /\ width <= 2              \* Each identifier must fit.
                  /\ Fits(Peer(actual, r), Peer(final, r), 3)  \* Peer bound.
                  /\ Fits(Total(actual), Total(final), 4)     \* Global bound.
  IN /\ size >= live[r]                      \* Adds and same-root extensions.
     /\ live' = IF allowed THEN next ELSE live    \* A refusal changes no rows.
     /\ UNCHANGED evidence                   \* A re-push does not erase evidence.
     /\ charged' = IF allowed THEN final ELSE charged  \* Publish only on commit.
     /\ sound' = (sound /\ (allowed <=> expected))   \* Remember any wrong decision.
\* A terminal merge retires its live record; a rejection keeps its evidence.
Finish(r, retained) ==
  /\ live[r] > 0                             \* One obligation completes.
  /\ live' = [live EXCEPT ![r] = 0]          \* Not eligible for retries.
  /\ evidence' = IF retained THEN [evidence EXCEPT ![r] = 1] ELSE evidence
  /\ charged' = IF Bug = "Release" THEN live' ELSE Bill(live', evidence')
  /\ UNCHANGED sound                         \* No admission decision here.
\* Retention removes only evidence, not a later paid re-push.
Expire(r) ==
  /\ evidence' = [evidence EXCEPT ![r] = 0]  \* Expiry, deletion or eviction.
  /\ charged' = Bill(live, evidence')         \* Give back just these bytes.
  /\ UNCHANGED <<live, sound>>               \* Live work is untouched.
\* Rebuild both balances after restart from the rows that survived.
Sweep == /\ charged' = Bill(live, evidence) /\ UNCHANGED <<live, evidence, sound>>
Next ==
  \/ Sweep                                    \* A new view can be installed.
  \/ \E r \in Roots :                         \* Any caller may commit next.
       \/ \E size \in 1..3, width \in 2..3 : Register(r, size, width)
       \/ \E retained \in BOOLEAN : Finish(r, retained)
       \/ Expire(r)                           \* A retention pass may also run.
Spec == Init /\ [][Next]_vars                \* Include pauses between commits.
\* Promise: every retained byte remains charged, even beside a re-push.
INV_Charged == charged = Bill(live, evidence)
\* Promise: each admission agrees with the exact new balances and field limit.
INV_Admission == sound
=============================================================================
