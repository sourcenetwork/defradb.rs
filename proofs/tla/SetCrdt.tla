---- MODULE SetCrdt ----
\* The story, in plain words.
\*
\* A set field holds elements of one scalar type. Peers add or remove
\* elements without coordinating. Each operation gets a priority (its block's
\* height) and an operation ID (a digest of the block). Every element keeps the
\* operation that currently wins for it: the higher priority, or on a tie the
\* higher ID. A removal is a winning value that says "not present", so a later
\* add can put the element back and a stale add cannot make it reappear.
\*
\* What must never happen:
\*   * two peers with the same operations read different sets;
\*   * an operation on one element changes another element;
\*   * the losing operation of a same-element race decides the value;
\*   * deleting the removal record lets an older add reappear.
\*
\* Code this models (defradb.rs):
\*   crates/building-blocks/crdt/src/field/set.rs SetField::write_data,
\*     SetField::effect, SetField::merge, SetField::materialize
\*   crates/building-blocks/crdt/src/field/tagged.rs local_write, land,
\*     fold_history
\*   crates/database/db/src/merge/merge_handler/field_tagged.rs
\*     merge_field_tagged
\*   crates/database/db/src/write/autocommit/helpers.rs
\*     prepare_tagged_writes
\*
\* Correspondence table (model -> Rust):
\*   Write        SetField::write_data and local_write: a local write carries
\*                the add/remove operation and a nonce, and prepares its operand
\*   Deliver      merge_field_tagged: a received block lands its operand once
\*   Priority     FieldDelta::priority, the block's height
\*   Id           SetField::op_id, the derived operation ID
\*   PresentFlags SetWinner::present; false is a removal tombstone
\*   Replace      SetField::operation for FieldOp::Set: a full replacement
\*                adds the named elements not visible and removes the visible
\*                elements it omits, against the writer's own state
\*   Apply        SetField::effect: only named elements change, and the
\*                per-element winner is max by (priority, id)
\*   Visible      SetField::materialize: the present elements
\*
\* Each knob is a guard of the design. A RED configuration removes one guard
\* and names the invariant it breaks.

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
  Peers,          \* the peers that write or receive operations
  Elements,       \* the small universe of set elements
  MaxOps,         \* how many operations may be written in all
  ComparePriority,\* TRUE: a higher priority wins an element
  CompareId,      \* TRUE: an equal-priority race is won by the higher ID
  KeepTombstone,  \* TRUE: a winning removal remains as a not-present winner
  PerElement,     \* TRUE: an operation changes only the element it names
  ReplaceRemoves  \* TRUE: a replacement removes the visible elements it omits

ASSUME Peers # {}
ASSUME Elements # {}
ASSUME MaxOps > 0
ASSUME ComparePriority \in BOOLEAN
ASSUME CompareId \in BOOLEAN
ASSUME KeepTombstone \in BOOLEAN
ASSUME PerElement \in BOOLEAN
ASSUME ReplaceRemoves \in BOOLEAN

VARIABLES
  ops,    \* op id -> its author, element, present flag, priority and id
  nops,   \* how many operation IDs may still be used
  known,  \* peer -> the operation IDs it has applied
  state,  \* peer -> element -> the winning stamp
  replaced \* peer -> the set its last step replaced the field with, or {"none"}

vars == <<ops, nops, known, state, replaced>>

\* The marker for a peer whose last step was not a replacement.
NoReplace == {"none"}

\* A stamp for an element that has never had an operation.
Absent == [priority |-> 0, id |-> 0, present |-> FALSE]

\* Whether stamp a wins against stamp b.
Wins(a, b) ==
  IF ~ComparePriority
    THEN TRUE
    ELSE IF a.priority > b.priority
      THEN TRUE
      ELSE IF a.priority < b.priority
        THEN FALSE
        ELSE IF ~CompareId THEN TRUE ELSE a.id > b.id

\* Pick the winning stamp for one element.
Pick(a, b) == IF Wins(a, b) THEN a ELSE b

\* The stamp an operation carries.
StampOf(operation) ==
  [priority |-> operation.priority,
   id       |-> operation.id,
   present  |-> operation.present]

\* Apply one operation to one peer's element stamps.
ApplyOp(peerState, operation) ==
  LET incoming  == StampOf(operation)
      old       == peerState[operation.element]
      winner    == Pick(incoming, old)
      kept      == IF KeepTombstone \/ winner.present THEN winner ELSE Absent
  IN  IF PerElement
        THEN [peerState EXCEPT ![operation.element] = kept]
        ELSE [e \in Elements |->
                IF e = operation.element THEN kept ELSE Absent]

\* Apply an existing operation to one peer.
Apply(peer, opId) == [state EXCEPT ![peer] = ApplyOp(state[peer], ops[opId])]

\* An operation about to be written by a peer.
NewOperation(peer, element, present) ==
  LET id == nops + 1
  IN [author   |-> peer,
      element  |-> element,
      present  |-> present,
      priority |-> Cardinality(known[peer]) + 1,
      id       |-> id]

\* A peer writes an add or remove and applies it to itself.
Write(peer, element, present) ==
  /\ nops < MaxOps
  /\ LET operation == NewOperation(peer, element, present)
         id == operation.id
     IN /\ ops' = Append(ops, operation)
        /\ nops' = id
        /\ known' = [known EXCEPT ![peer] = known[peer] \cup {id}]
        /\ state' = [state EXCEPT ![peer] = ApplyOp(state[peer], operation)]
        /\ replaced' = [replaced EXCEPT ![peer] = NoReplace]

\* The elements a peer reads as present.
VisibleAt(peerState) == {e \in Elements : peerState[e].present}

\* Apply a sequence of operations to one peer's stamps, first to last.
RECURSIVE ApplyAll(_, _)
ApplyAll(peerState, sequence) ==
  IF sequence = <<>> THEN peerState
  ELSE ApplyAll(ApplyOp(peerState, Head(sequence)), Tail(sequence))

\* The element changes a replacement with `target` makes on a peer's state:
\* add each named element not visible, and remove each visible element it
\* omits (the RED drops the removals).
Changes(peerState, target) ==
  {<<e, TRUE>> : e \in target \ VisibleAt(peerState)} \cup
  (IF ReplaceRemoves
     THEN {<<e, FALSE>> : e \in VisibleAt(peerState) \ target}
     ELSE {})

\* Lists a finite set of element changes in some order.
RECURSIVE AsSeq(_)
AsSeq(set) ==
  IF set = {} THEN <<>>
  ELSE LET c == CHOOSE x \in set : TRUE IN <<c>> \o AsSeq(set \ {c})

\* A peer replaces the whole set with `target`: one block, so every change
\* takes the block's priority; each gets its own ID, which only ever breaks a
\* tie on its own element.
Replace(peer, target) ==
  LET changes  == AsSeq(Changes(state[peer], target))
      count    == Len(changes)
      priority == Cardinality(known[peer]) + 1
      newOps   == [i \in 1..count |->
                     [author   |-> peer,
                      element  |-> changes[i][1],
                      present  |-> changes[i][2],
                      priority |-> priority,
                      id       |-> nops + i]]
  IN /\ count > 0
     /\ nops + count <= MaxOps
     /\ ops' = ops \o newOps
     /\ nops' = nops + count
     /\ known' = [known EXCEPT ![peer] = known[peer] \cup {nops + i : i \in 1..count}]
     /\ state' = [state EXCEPT ![peer] = ApplyAll(state[peer], newOps)]
     /\ replaced' = [replaced EXCEPT ![peer] = target]

\* A peer receives an operation once.
Deliver(peer, id) ==
  /\ id \in DOMAIN ops
  /\ id \notin known[peer]
  /\ UNCHANGED <<ops, nops>>
  /\ known' = [known EXCEPT ![peer] = known[peer] \cup {id}]
  /\ state' = Apply(peer, id)
  /\ replaced' = [replaced EXCEPT ![peer] = NoReplace]

Init ==
  /\ ops = <<>>
  /\ nops = 0
  /\ known = [peer \in Peers |-> {}]
  /\ state = [peer \in Peers |-> [element \in Elements |-> Absent]]
  /\ replaced = [peer \in Peers |-> NoReplace]

Next ==
  \/ \E peer \in Peers, element \in Elements, present \in BOOLEAN :
       Write(peer, element, present)
  \/ \E peer \in Peers, id \in DOMAIN ops : Deliver(peer, id)
  \/ \E peer \in Peers, target \in SUBSET Elements : Replace(peer, target)

Spec == Init /\ [][Next]_vars

\* The operations a peer has applied and that name e.
OpsFor(peer, e) ==
  {ops[opId] : opId \in {knownOp \in known[peer] : ops[knownOp].element = e}}

\* The operation the design says should win for e at peer.
Best(peer, e) ==
  LET candidates == OpsFor(peer, e)
  IN IF candidates = {}
       THEN Absent
       ELSE CHOOSE operation \in candidates :
              \A other \in candidates :
                IF operation.priority > other.priority
                  THEN TRUE
                  ELSE IF operation.priority < other.priority
                    THEN FALSE
                    ELSE operation.id >= other.id

\* Everything has the declared type.
TypeOK ==
  /\ nops \in 0..MaxOps
  /\ DOMAIN ops = 1..nops
  /\ known \in [Peers -> SUBSET (1..MaxOps)]
  /\ state \in [Peers -> [Elements -> [priority : Nat, id : Nat, present : BOOLEAN]]]

\* Every element a peer reads is the winner among the operations it has.
INV_PerElement ==
  \A peer \in Peers, e \in Elements :
    state[peer][e].present = Best(peer, e).present

\* Peers with the same operations read the same state.
INV_Converge ==
  \A p, q \in Peers : known[p] = known[q] => state[p] = state[q]

\* An operation on one element does not decide a different element's presence
\* beyond that element's own winner.
INV_DisjointKept ==
  \A peer \in Peers, e \in Elements :
    Best(peer, e).present => state[peer][e].present

\* Right after a replacement, the replacing peer reads exactly the set it
\* asked for.
INV_ReplaceReadsTarget ==
  \A peer \in Peers :
    replaced[peer] # NoReplace => VisibleAt(state[peer]) = replaced[peer]

\* A removal wins only when its stamp is the element's highest.
INV_RemovalWins ==
  \A peer \in Peers, e \in Elements :
    state[peer][e].present = FALSE =>
      Best(peer, e).present = FALSE

=============================================================================
