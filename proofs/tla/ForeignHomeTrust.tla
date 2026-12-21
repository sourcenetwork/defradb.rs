---- MODULE ForeignHomeTrust ----
\* The story, in plain words.
\*
\* A node decides some policies against another deployment's home. It is
\* given the home's trust root: the home's genesis and the commitment of its
\* committee of epoch 0. The node checks that root when the policy is added
\* (crates/engine/vera/src/foreign.rs ForeignPolicies::add_with_transport,
\* crates/engine/vera/src/vera_rs/foreign_home_trust.rs
\* ForeignHomeTrust::schedule). From the root it keeps a schedule of
\* committees: epoch 0's first, then each later epoch's, admitted from the
\* home's committee evidence only when the committee before it certified it
\* (vera-light-client FollowedSchedule::refresh_through, used by
\* crates/engine/vera/src/vera_rs/provider/foreign.rs ForeignProvider::connect).
\* A read of the home is answered at a block of some epoch. The block counts
\* only when the schedule holds that epoch's committee; a block of an epoch
\* the home has not proven yet is "away", retried later, never a refusal
\* (crates/engine/vera/src/vera_rs/provider/lineage.rs unproven).
\*
\* The home is not trusted: it may serve evidence for a committee nobody
\* certified (forged), or none at all.
\*
\* What must never happen:
\*   - a policy is routed to a home whose trust root does not verify;
\*   - a forged committee enters the schedule;
\*   - an answer is taken from a block only a forged committee checked;
\*   - a block of an epoch not yet proven is turned into a refusal.

EXTENDS Naturals, Sequences

\* The last epoch the home reaches in a run.
CONSTANT MaxEpoch
\* TRUE: the trust root is checked when the policy is added.
CONSTANT ChecksRoot
\* TRUE: a committee is admitted only when its predecessor certified it.
CONSTANT RequiresCertified
\* TRUE: a block of an epoch not yet proven is "away", not "no".
CONSTANT UnprovenIsAway

\* rootOk: whether the trust root the node was given verifies (either way).
\* routed: whether the node routes the policy to the home.
\* refused: whether the add was refused.
\* schedule: the committees held, by epoch from 0: "genuine" or "forged".
\* answer: the last answer a read gave: "none" before any read, "yes" from
\*   a block a genuine committee checked, "forged" from one a forged
\*   committee checked, "away" for an unproven epoch, "no" for a refusal.
VARIABLES rootOk, routed, refused, schedule, answer

\* All the variables, for UNCHANGED.
vars == <<rootOk, routed, refused, schedule, answer>>

\* The newest epoch the schedule holds.
Latest == Len(schedule) - 1

\* Every variable holds a value of the expected shape.
TypeOK ==
  /\ rootOk \in BOOLEAN                                \* given either way
  /\ routed \in BOOLEAN                                \* routed or not
  /\ refused \in BOOLEAN                               \* refused or not
  /\ \A i \in 1..Len(schedule) :                       \* each committee is
       schedule[i] \in {"genuine", "forged"}           \*   one of the two
  /\ answer \in {"none", "yes", "forged", "away", "no"} \* the last answer

\* At the start the node holds epoch 0's committee from the root; it has
\* not routed the policy, nor read anything. The root may or may not verify.
Init ==
  /\ rootOk \in BOOLEAN                                \* either kind of root
  /\ routed = FALSE                                    \* not routed yet
  /\ refused = FALSE                                   \* nothing refused yet
  /\ schedule = <<"genuine">>                          \* epoch 0 from the root
  /\ answer = "none"                                   \* no read yet

\* The policy is added. With ChecksRoot a root that does not verify is
\* refused and nothing is routed; without, it is routed anyway.
Add ==
  /\ ~routed /\ ~refused                               \* once
  /\ IF ChecksRoot /\ ~rootOk                          \* a bad root, checked?
     THEN /\ refused' = TRUE                           \* refused
          /\ UNCHANGED routed                          \* and nothing routed
     ELSE /\ routed' = TRUE                            \* routed
          /\ UNCHANGED refused                         \* and nothing refused
  /\ UNCHANGED <<rootOk, schedule, answer>>

\* The home serves evidence for the next epoch's committee, genuine
\* (certified by the newest committee held) or forged. With
\* RequiresCertified only genuine evidence is admitted.
Admit ==
  /\ Latest < MaxEpoch                                 \* epochs left to reach
  /\ \E ev \in {"genuine", "forged"} :                 \* what the home serves
       IF RequiresCertified /\ ev = "forged"           \* uncertified, checked?
       THEN UNCHANGED schedule                         \* refused: no change
       ELSE schedule' = Append(schedule, ev)           \* admitted
  /\ UNCHANGED <<rootOk, routed, refused, answer>>

\* A read of the routed policy is answered at a block of epoch e. A held
\* committee checks it; a genuine one gives a real answer ("yes" here
\* stands for whatever the home decided). An epoch not yet held is away,
\* or, without UnprovenIsAway, a refusal.
Read ==
  /\ routed                                            \* only a routed policy
  /\ \E e \in 0..MaxEpoch :                            \* the block's epoch
       answer' =
         IF e <= Latest                                \* its committee held?
         THEN IF schedule[e + 1] = "genuine" /\ rootOk \* checked by a real one
              THEN "yes"                               \*   a real answer
              ELSE "forged"                            \*   a forged answer
         ELSE IF UnprovenIsAway THEN "away" ELSE "no"  \* not yet proven
  /\ UNCHANGED <<rootOk, routed, refused, schedule>>

\* Any step.
Next == Add \/ Admit \/ Read

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A policy is routed only to a home whose trust root verifies.
INV_RoutedOnlyVerifiedRoot == routed => rootOk

\* The schedule holds no forged committee.
INV_NoForgedCommittee == \A i \in 1..Len(schedule) : schedule[i] = "genuine"

\* No answer is taken from a block a forged committee or a bad root checked.
INV_NoForgedAnswer == answer # "forged"

\* A block of an epoch not yet proven is never a refusal.
INV_UnprovenNeverRefused == answer # "no"
====
