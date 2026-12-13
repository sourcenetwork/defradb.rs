---- MODULE SetCrdt ----
\* The story, in plain words.
\*
\* A set field holds elements of one scalar type. Peers add or remove
\* elements without coordinating. Each operation gets a priority (its block's
\* height) and an operation ID (a digest of the block). Every element keeps the
\* operation that currently wins for it: the higher priority, then on a tie an
\* add over a remove, then the higher ID. The kind ranks above the ID because
\* the ID is a digest, so its order over two payloads is arbitrary; without the
\* kind rank a same-element add/remove race settles on a coin flip. A removal is
\* a winning value that says "not present", so a later add can put the element
\* back and a stale add cannot make it reappear.
\*
\* What must never happen:
\*   * two peers with the same operations read different sets;
\*   * an operation on one element changes another element;
\*   * the losing operation of a same-element race decides the value;
\*   * a remove beats an add of the same element at the same priority;
\*   * deleting the removal record lets an older add reappear.
\*   * a replacement loses an element it names to an older remove.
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
\*   PresentFlags SetWinner::present; false is a removal tombstone, and it is
\*                the operation kind the winner order ranks above the ID
\*   Replace      SetField::operation for FieldOp::Set: a full replacement
\*                is one operation that adds every element it names, present
\*                ones too, and removes the visible elements it omits, against
\*                the writer's own state
\*   Apply        SetField::effect: only named elements change, and the
\*                per-element winner is max by (priority, present, id)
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
  CompareKind,     \* TRUE: at equal priority an add beats a remove
  CompareId,      \* TRUE: an equal-priority, same-kind race is won by the
                  \* higher ID
  KeepTombstone,  \* TRUE: a winning removal remains as a not-present winner
  PerElement,     \* TRUE: an operation changes only the elements it names
  ReplaceRemoves, \* TRUE: a replacement removes the visible elements it omits
  ReplaceStamps   \* TRUE: a replacement adds every element it names, visible
                  \* ones too; FALSE adds only the ones not visible

ASSUME Peers # {}
ASSUME Elements # {}
ASSUME MaxOps > 0
ASSUME ComparePriority \in BOOLEAN
ASSUME CompareKind \in BOOLEAN
ASSUME CompareId \in BOOLEAN
ASSUME KeepTombstone \in BOOLEAN
ASSUME PerElement \in BOOLEAN
ASSUME ReplaceRemoves \in BOOLEAN
ASSUME ReplaceStamps \in BOOLEAN

VARIABLES
  ops,     \* op id -> its author, element changes, priority and id
  nops,    \* how many operation IDs have been used
  known,   \* peer -> the operation IDs it has applied
  state,   \* peer -> element -> the winning stamp
  replaced,\* peer -> the set its last step replaced the field with, or {"none"}
  replacements \* every replacement written: its target, priority, id and add stamp

vars == <<ops, nops, known, state, replaced, replacements>>

\* The marker for a peer whose last step was not a replacement.
NoReplace == {"none"}

\* A stamp for an element that has never had an operation.
Absent == [priority |-> 0, id |-> 0, present |-> FALSE]

\* Whether stamp a wins against stamp b: the higher priority, then an add over
\* a remove, then the higher ID.
Wins(a, b) ==
  IF ~ComparePriority
    THEN TRUE
    ELSE IF a.priority > b.priority
      THEN TRUE
      ELSE IF a.priority < b.priority
        THEN FALSE
        \* An add (present) beats a remove when the kinds differ.
        ELSE IF CompareKind /\ a.present # b.present
          THEN a.present
        ELSE IF ~CompareId THEN TRUE ELSE a.id > b.id

\* Pick the winning stamp for one element.
Pick(a, b) == IF Wins(a, b) THEN a ELSE b

\* The elements an operation names.
Named(operation) == {c[1] : c \in operation.changes}

\* The stamp an operation carries for an element it names.
StampOf(operation, e) ==
  [priority |-> operation.priority,
   id       |-> operation.id,
   present  |-> (CHOOSE c \in operation.changes : c[1] = e)[2]]

\* Apply one operation to one peer's element stamps.
ApplyOp(peerState, operation) ==
  [e \in Elements |->
     IF e \in Named(operation)
       THEN LET winner == Pick(StampOf(operation, e), peerState[e])
            IN IF KeepTombstone \/ winner.present THEN winner ELSE Absent
       ELSE IF PerElement THEN peerState[e] ELSE Absent]

\* Apply an existing operation to one peer.
Apply(peer, opId) == [state EXCEPT ![peer] = ApplyOp(state[peer], ops[opId])]

\* The priority of a peer's next block: above every operation it has, as a
\* block's height is above its parents'.
NextPriority(peer) ==
  1 + (IF known[peer] = {} THEN 0
       ELSE CHOOSE p \in {ops[i].priority : i \in known[peer]} :
              \A i \in known[peer] : ops[i].priority <= p)

\* A peer writes one operation with the given element changes and applies it.
Commit(peer, changes) ==
  LET id == nops + 1
      operation == [author   |-> peer,
                    changes  |-> changes,
                    priority |-> NextPriority(peer),
                    id       |-> id]
  IN /\ ops' = Append(ops, operation)
     /\ nops' = id
     /\ known' = [known EXCEPT ![peer] = known[peer] \cup {id}]
     /\ state' = [state EXCEPT ![peer] = ApplyOp(state[peer], operation)]

\* A peer adds or removes one element.
Write(peer, element, present) ==
  /\ nops < MaxOps
  /\ Commit(peer, {<<element, present>>})
  /\ replaced' = [replaced EXCEPT ![peer] = NoReplace]
  /\ UNCHANGED replacements

\* The elements a peer reads as present.
VisibleAt(peerState) == {e \in Elements : peerState[e].present}

\* The element changes a replacement with `target` makes on a peer's state:
\* add each named element (the RED skips the visible ones), and remove each
\* visible element it omits (the RED drops the removals).
Changes(peerState, target) ==
  {<<e, TRUE>> : e \in (IF ReplaceStamps THEN target
                        ELSE target \ VisibleAt(peerState))} \cup
  (IF ReplaceRemoves
     THEN {<<e, FALSE>> : e \in VisibleAt(peerState) \ target}
     ELSE {})

\* A peer replaces the whole set with `target`: one block, so every change
\* takes the block's priority and operation ID.
Replace(peer, target) ==
  /\ nops < MaxOps
  /\ Commit(peer, Changes(state[peer], target))
  /\ replaced' = [replaced EXCEPT ![peer] = target]
  /\ replacements' = replacements \cup
       {[target   |-> target,
         priority |-> NextPriority(peer),
         id       |-> nops + 1,
         present  |-> TRUE]}

\* A peer receives an operation once.
Deliver(peer, id) ==
  /\ id \in DOMAIN ops
  /\ id \notin known[peer]
  /\ UNCHANGED <<ops, nops, replacements>>
  /\ known' = [known EXCEPT ![peer] = known[peer] \cup {id}]
  /\ state' = Apply(peer, id)
  /\ replaced' = [replaced EXCEPT ![peer] = NoReplace]

Init ==
  /\ ops = <<>>
  /\ nops = 0
  /\ known = [peer \in Peers |-> {}]
  /\ state = [peer \in Peers |-> [element \in Elements |-> Absent]]
  /\ replaced = [peer \in Peers |-> NoReplace]
  /\ replacements = {}

Next ==
  \/ \E peer \in Peers, element \in Elements, present \in BOOLEAN :
       Write(peer, element, present)
  \/ \E peer \in Peers, id \in DOMAIN ops : Deliver(peer, id)
  \/ \E peer \in Peers, target \in SUBSET Elements : Replace(peer, target)

Spec == Init /\ [][Next]_vars

\* The stamps for e of the operations a peer has applied that name e.
StampsFor(peer, e) ==
  {StampOf(ops[i], e) : i \in {k \in known[peer] : e \in Named(ops[k])}}

\* Whether stamp a is later than stamp b: higher priority, then an add over a
\* remove, then higher ID, the order the design keeps a winner by.
Later(a, b) ==
  a.priority > b.priority \/
  (a.priority = b.priority /\
     ((a.present /\ ~b.present) \/
      (a.present = b.present /\ a.id > b.id)))

\* The stamp the design says should win for e at peer.
Best(peer, e) ==
  LET candidates == StampsFor(peer, e)
  IN IF candidates = {}
       THEN Absent
       ELSE CHOOSE stamp \in candidates :
              \A other \in candidates : stamp = other \/ Later(stamp, other)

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

\* A replacement counts as an add of every element it names: wherever it has
\* landed, a named element is absent only when an operation later than the
\* replacement removed it.
INV_ReplaceNamedWins ==
  \A r \in replacements, peer \in Peers :
    r.id \in known[peer] =>
      \A e \in r.target :
        state[peer][e].present \/ Later(state[peer][e], r)

\* Whether the operation carries an add of e.
Adds(operation, e) ==
  (CHOOSE c \in operation.changes : c[1] = e)[2]

\* A removal wins only when its stamp is the element's highest.
INV_RemovalWins ==
  \A peer \in Peers, e \in Elements :
    state[peer][e].present = FALSE =>
      Best(peer, e).present = FALSE

\* An add beats a remove of the same element at the same priority: a removal
\* wins an element only when no add of it shares the removal's priority.
INV_AddWins ==
  \A peer \in Peers, e \in Elements :
    state[peer][e].present = FALSE =>
      \A i \in known[peer] :
        e \in Named(ops[i]) /\ Adds(ops[i], e) = TRUE =>
          ops[i].priority # state[peer][e].priority

=============================================================================
