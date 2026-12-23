---- MODULE HomeFinality ----
\* The story, in plain words.
\*
\* A host that runs a Vera node keeps, in memory, the list of the home's
\* committees it has checked so far: one committee per epoch, from epoch 0
\* up to the newest one it trusts, plus the term changes the node accepted.
\* That list lives in one shared cell (an Atom): readers take a snapshot,
\* writers build a new list and swap it in whole.
\*
\* Two kinds of writers act at the same time, from different callers:
\*   - an admitter adds the committee of the next epoch
\*     (vera-embedded crates/engine/vera-embedded/src/host/finality.rs
\*     HomeFinality::admit). It reads a snapshot, returns at once when the
\*     snapshot already trusts its epoch, else builds the snapshot plus the
\*     new committee and swaps it in only if the cell still holds the
\*     snapshot it read (compare-and-swap); if not, it starts over;
\*   - a term refresher adds the term changes the node accepted
\*     (HomeFinality::refresh_terms, through Atom::rcu: read, build, swap if
\*     unchanged, else start over).
\*
\* What must never happen:
\*   - a committee the cell trusts is lost, or a term change is lost, because
\*     another writer swapped in a list built from an older snapshot;
\*   - the same epoch's committee is added twice, so the list stops being
\*     epochs 0, 1, 2, ... in order;
\*   - a caller is refused for an epoch the cell already trusts, because
\*     another caller added it first.
\*
\* The model checks those with two writers of each kind. Each guard in the
\* code has a switch here, and a RED configuration turns it off.

EXTENDS Naturals, Sequences, FiniteSets

\* Admitters: the callers that each want one epoch's committee trusted.
CONSTANT Admitters
\* Refreshers: the callers that each bring one accepted term change.
CONSTANT Refreshers
\* The epoch every admitter wants trusted (>= 1): the callers race to the
\* same committee.
CONSTANT Want
\* TRUE: a swap happens only when the cell still holds the read snapshot.
CONSTANT CompareAndSwap
\* TRUE: an admitter whose snapshot already trusts its epoch returns at once.
CONSTANT EpochGuard

\* cell: the shared list. epochs is the sequence of trusted epochs in the
\* order they were added; terms is the set of term changes held. ver counts
\* swaps, so "the cell still holds my snapshot" is "ver is what I read".
VARIABLES cell, ver, pc, snap, sver

\* All the variables, for UNCHANGED.
vars == <<cell, ver, pc, snap, sver>>

\* Every writer.
Procs == Admitters \cup Refreshers

\* The newest epoch a list trusts: the last one added (epoch 0 to start).
Latest(c) == c.epochs[Len(c.epochs)]

\* Every variable holds a value of the expected shape.
TypeOK ==
  /\ ver \in Nat                                         \* a swap counter
  /\ pc \in [Procs -> {"read", "swap", "done", "failed"}]          \* each writer's step
  /\ \A p \in Procs : sver[p] \in Nat                    \* the version each read

\* At the start the cell trusts epoch 0 only and holds no term change; every
\* writer is about to read.
Init ==
  /\ cell = [epochs |-> <<0>>, terms |-> {}]            \* epoch 0, no terms
  /\ ver = 0                                            \* no swap yet
  /\ pc = [p \in Procs |-> "read"]                      \* all about to read
  /\ snap = [p \in Procs |-> cell]                      \* nothing read yet
  /\ sver = [p \in Procs |-> 0]                         \* nothing read yet

\* An admitter reads a snapshot. With the epoch guard, a snapshot that
\* already trusts its epoch ends it here.
AdmitRead(a) ==
  /\ pc[a] = "read"                                     \* about to read
  /\ snap' = [snap EXCEPT ![a] = cell]                  \* takes the snapshot
  /\ sver' = [sver EXCEPT ![a] = ver]                   \* and its version
  /\ pc' = [pc EXCEPT ![a] =
              IF EpochGuard /\ Latest(cell) >= Want  \* already trusted?
              THEN "done"                               \* then it returns
              ELSE "swap"]                              \* else it builds
  /\ UNCHANGED <<cell, ver>>                            \* reading writes nothing

\* An admitter's evidence certifies the committee of its own epoch, under
\* the committee of the epoch before. It verifies against its snapshot: when
\* the snapshot's newest epoch is the one before, it builds the snapshot plus
\* that committee and swaps it in; otherwise the verification fails and the
\* admitter returns a refusal.
AdmitSwap(a) ==
  /\ pc[a] = "swap"                                     \* has read
  /\ IF Latest(snap[a]) + 1 # Want                   \* evidence does not fit?
     THEN /\ pc' = [pc EXCEPT ![a] = "failed"]          \* it refuses
          /\ UNCHANGED <<cell, ver>>                    \* and writes nothing
     ELSE LET next == [snap[a] EXCEPT !.epochs =         \* snapshot plus one
                         Append(@, Want)]
          IN IF ~CompareAndSwap \/ ver = sver[a]        \* cell unchanged?
             THEN /\ cell' = next                       \* swap it in
                  /\ ver' = ver + 1                     \* one more swap
                  /\ pc' = [pc EXCEPT ![a] = "done"]    \* and it is done
             ELSE /\ pc' = [pc EXCEPT ![a] = "read"]    \* changed: start over
                  /\ UNCHANGED <<cell, ver>>            \* and write nothing
  /\ UNCHANGED <<snap, sver>>                           \* the snapshot stays

\* A refresher reads a snapshot.
RefreshRead(r) ==
  /\ pc[r] = "read"                                     \* about to read
  /\ snap' = [snap EXCEPT ![r] = cell]                  \* takes the snapshot
  /\ sver' = [sver EXCEPT ![r] = ver]                   \* and its version
  /\ pc' = [pc EXCEPT ![r] = "swap"]                    \* then builds
  /\ UNCHANGED <<cell, ver>>                            \* reading writes nothing

\* A refresher swaps in its snapshot with its term change held.
RefreshSwap(r) ==
  /\ pc[r] = "swap"                                     \* has built
  /\ LET next == [snap[r] EXCEPT !.terms = @ \cup {r}]  \* snapshot plus term
     IN IF ~CompareAndSwap \/ ver = sver[r]             \* cell unchanged?
        THEN /\ cell' = next                            \* swap it in
             /\ ver' = ver + 1                          \* one more swap
             /\ pc' = [pc EXCEPT ![r] = "done"]         \* and it is done
        ELSE /\ pc' = [pc EXCEPT ![r] = "read"]         \* changed: start over
             /\ UNCHANGED <<cell, ver>>                 \* and write nothing
  /\ UNCHANGED <<snap, sver>>                           \* the snapshot stays

\* Any writer takes its next step.
Next ==
  \/ \E a \in Admitters : AdmitRead(a) \/ AdmitSwap(a)  \* an admitter steps
  \/ \E r \in Refreshers : RefreshRead(r) \/ RefreshSwap(r) \* a refresher steps

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* The trusted epochs are 0, 1, 2, ... in order, each once.
INV_Contiguous == \A i \in 1..Len(cell.epochs) : cell.epochs[i] = i - 1

\* A committee once trusted stays trusted: every admitter that returned left
\* its epoch in the cell, whatever swapped after.
INV_NoLostEpoch == \A a \in Admitters : pc[a] = "done" => Latest(cell) >= Want

\* An admitter refuses only when its epoch is not trusted: a caller that
\* raced another to the same committee is not told the committee failed.
INV_NoSpuriousRefusal ==
  \A a \in Admitters : pc[a] = "failed" => Latest(cell) < Want

\* A term change once held stays held: every refresher that returned left
\* its change in the cell, whatever swapped after.
INV_NoLostTerm == \A r \in Refreshers : pc[r] = "done" => r \in cell.terms
====
