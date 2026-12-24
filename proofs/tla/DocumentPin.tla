---- MODULE DocumentPin ----
\* The story. A document lives under a policy, and every block written to it
\* carries a pin: the relationship operations its author held when writing
\* it. A node judges each block against its pin, and refuses a block that
\* pins less of the log than one of its parents did (the rule that stops a
\* writer from pinning an older view to escape a revocation).
\*
\* Three kinds of operation are in the log. Plain ones are signed by their
\* own author and every node can hold them. Attested ones were signed by
\* this node for a caller whose key it does not hold: peers refuse them, so
\* only this node ever holds them. Refused ones are held here but refused
\* by this node's rules; a peer may have accepted them.
\*
\* Who acts: the node writing as its own identity (or for a caller whose key
\* it holds), the node writing for a caller it attests, a peer whose blocks
\* arrive, and whoever adds operations to the log.
\*
\* When the node writes a block it picks the pin. It leaves the attested
\* operations out when it can, so the block reaches peers. It must keep them
\* when a parent is attested or pins one, and it must pin every refused
\* operation a parent pins, or its own block pins less than the parent and
\* is refused.
\*
\* What must never happen:
\*   - a writer the node writes for is refused because its block pins less
\*     than a parent (INV_NoLockout: the owner locked out of its document);
\*   - a block with no attested block beneath it pins an attested operation,
\*     so that peers, who never hold that operation, cannot take it
\*     (INV_CleanReplicates);
\*   - a stored block pins less than a parent (INV_PinCovers: the judge's
\*     rule, which this model keeps as it is).
\*
\* Rust: crates/database/db/src/access/relationships/store.rs
\* pinning_heads (the pin a written block carries), writing_heads (the log's
\* heads, passing over refused and, unless kept, attested operations);
\* crates/database/db/src/access/documents/write.rs DB::block_access
\* (updates, deletes, finalize); crates/database/db/src/access/documents/
\* auto_stamp.rs apply, sign_stamps (automatic stamps); the judge is in the
\* acp-rs repository, crate sourcenetwork-acp-log, module document::judge, function
\* judge (Refusal::PinShrinks), unchanged by this model's guards.
\* The pinned view is the causal past of the pin; here the log is flat, so
\* a pin's view is the pin itself, and "pins less" is "is not a superset".
EXTENDS Naturals, FiniteSets

\* The operations, the bound, and one switch per guard; FALSE removes it (a RED).
CONSTANTS
  PlainOps,       \* operations signed by their own author: anyone may hold them
  AttestedOps,    \* operations this node signed for a caller: peers refuse them
  RefusedOps,     \* operations this node holds but refused: a peer may hold them
  PlainCreate,    \* the document's create when its creator signed it itself
  AttestedCreate, \* the document's create when this node signed it for its creator
  MaxBlocks,      \* how many blocks the document may grow to
  FollowParents,  \* guard: keep attested operations when a parent is attested or pins one
  KeepRefused,    \* guard: pin every refused operation a parent pins
  SkipAttested    \* guard: leave attested operations out when nothing asks for them

\* Every operation of the model.
Ops == PlainOps \cup AttestedOps \cup RefusedOps

\* The two possible creates; they are not added later, only at the start.
Creates == {PlainCreate, AttestedCreate}

\* The block identifiers the document may use: 0 is its first block.
Ids == 0 .. (MaxBlocks - 1)

\* The variables: what the node holds of the log and of the document.
VARIABLES
  log,       \* the operations this node holds
  n,         \* how many blocks are written: blocks 0 .. n-1 exist
  parents,   \* parents[b]: the blocks block b was written on
  pin,       \* pin[b]: the operations block b pins
  attested,  \* attested[b]: block b was signed by this node for a caller
  heads,     \* the document's heads: the blocks nothing is written on yet
  lockedOut  \* TRUE once a local write was refused for pinning less than a parent

\* All the variables, for stuttering steps.
vars == <<log, n, parents, pin, attested, heads, lockedOut>>

\* The blocks written so far.
Written == 0 .. (n - 1)

\* Every variable has the shape it should have.
TypeOK ==
  /\ log \subseteq Ops                               \* only known operations are held
  /\ n \in 1 .. MaxBlocks                            \* the first block always exists
  /\ parents \in [Ids -> SUBSET Ids]                 \* parents are blocks
  /\ pin \in [Ids -> SUBSET Ops]                     \* pins are operations
  /\ attested \in [Ids -> BOOLEAN]                   \* each block is attested or not
  /\ heads \subseteq Written                         \* heads are written blocks
  /\ lockedOut \in BOOLEAN                           \* the lockout is a flag

\* The heads writing_heads gives: every held operation the node does not
\* refuse, and the attested ones only when they are kept.
WritingHeads(keepAttested) ==
  IF keepAttested
    THEN log \ RefusedOps                            \* everything but refused operations
    ELSE log \ (RefusedOps \cup AttestedOps)         \* and no attested ones either

\* Whether a block written now on the blocks ps keeps the attested
\* operations: it is itself attested, or (the guard) a parent is attested or
\* pins an attested operation.
KeepAttested(isAttested, ps) ==
  \/ isAttested                                      \* a write for an attested caller
  \/ /\ FollowParents                                \* the guard is in place
     /\ \E p \in ps :                                \* and some parent
          \/ attested[p]                             \* is an attested block
          \/ pin[p] \cap AttestedOps # {}            \* or pins an attested operation

\* The pin pinning_heads gives a block written on ps, by a caller attested
\* or not.
PinFor(isAttested, ps) ==
  (IF SkipAttested
     THEN WritingHeads(KeepAttested(isAttested, ps)) \* the heads, attested ones as decided
     ELSE log \ RefusedOps)                          \* the mutant: always every attested one
  \cup
  (IF KeepRefused
     THEN UNION {pin[p] \cap RefusedOps : p \in ps}  \* every refused operation a parent pins
     ELSE {})                                        \* the mutant: none of them

\* The judge's rule: a block pinning newPin on ps pins less than a parent.
Shrinks(newPin, ps) == \E p \in ps : ~(pin[p] \subseteq newPin)

\* A peer can hold block b: neither b nor any block beneath it is attested,
\* and none of them pins an attested operation.
RECURSIVE Held(_)
Held(b) ==
  /\ ~attested[b]                                    \* b itself is not attested
  /\ pin[b] \cap AttestedOps = {}                    \* b pins nothing a peer refuses
  /\ \A p \in parents[b] : Held(p)                   \* and so for everything beneath

\* Block b or a block beneath it is attested: such a block stays here anyway.
RECURSIVE Tainted(_)
Tainted(b) ==
  \/ attested[b]                                     \* b itself is attested
  \/ \E p \in parents[b] : Tainted(p)                \* or something beneath it is

\* The start: the document's first block, written by its creator, who signed
\* it itself or for whom this node signed it. Its pinned view is its create.
Init ==
  \E first \in BOOLEAN :                             \* was the creator attested?
    /\ log = {IF first THEN AttestedCreate ELSE PlainCreate}  \* the create is held
    /\ n = 1                                         \* one block so far
    /\ parents = [b \in Ids |-> {}]                  \* the first block has no parents
    /\ pin = [b \in Ids |->                          \* only the first block has a pin
                IF b = 0 THEN {IF first THEN AttestedCreate ELSE PlainCreate}  \* its create
                ELSE {}]
    /\ attested = [b \in Ids |-> b = 0 /\ first]     \* attested when its creator was
    /\ heads = {0}                                   \* the first block is the head
    /\ lockedOut = FALSE                             \* nobody is locked out yet

\* Someone adds an operation to the log: a grant, a revocation, another
\* document's create, plain, attested or refused.
AddOp ==
  \E o \in (Ops \ Creates) \ log :                   \* an operation not held yet
    /\ log' = log \cup {o}                           \* is now held
    /\ UNCHANGED <<n, parents, pin, attested, heads, lockedOut>>  \* the document is unchanged

\* The node writes a block on every head (an update, a delete, a stamp), as
\* its own identity (isAttested FALSE) or for a caller it attests (TRUE). A
\* block the judge would refuse is not written, and that writer is locked out.
LocalWrite(isAttested) ==
  /\ n < MaxBlocks                                   \* room for another block
  /\ LET newPin == PinFor(isAttested, heads) IN      \* the pin the node picks
       IF Shrinks(newPin, heads)                     \* the judge refuses it
         THEN /\ lockedOut' = TRUE                   \* the writer is locked out
              /\ UNCHANGED <<log, n, parents, pin, attested, heads>>  \* nothing is written
         ELSE /\ parents' = [parents EXCEPT ![n] = heads]  \* the new block is on the heads
              /\ pin' = [pin EXCEPT ![n] = newPin]   \* with the pin picked
              /\ attested' = [attested EXCEPT ![n] = isAttested]  \* attested or not
              /\ heads' = {n}                        \* it is the one head now
              /\ n' = n + 1                          \* one more block
              /\ UNCHANGED <<log, lockedOut>>        \* the log is unchanged

\* A peer's block arrives, written on blocks the peer holds, pinning only
\* operations a peer can hold (never an attested one) and at least what its
\* parents pin: an honest peer.
PeerWrite ==
  /\ n < MaxBlocks                                   \* room for another block
  /\ \E ps \in SUBSET {b \in Written : Held(b)} :    \* blocks the peer holds
     \E newPin \in SUBSET (log \ AttestedOps) :      \* a pin of operations a peer holds
       /\ ps # {}                                    \* it builds on something
       /\ \A p \in ps : pin[p] \subseteq newPin      \* and never pins less than a parent
       /\ parents' = [parents EXCEPT ![n] = ps]      \* the new block is on ps
       /\ pin' = [pin EXCEPT ![n] = newPin]          \* with its pin
       /\ attested' = [attested EXCEPT ![n] = FALSE] \* a peer's block is never attested here
       /\ heads' = (heads \ ps) \cup {n}             \* it replaces what it builds on
       /\ n' = n + 1                                 \* one more block
       /\ UNCHANGED <<log, lockedOut>>               \* the log is unchanged

\* Every step: an operation added, a local write either way, a peer's block.
Next ==
  \/ AddOp                                           \* the log grows
  \/ LocalWrite(FALSE)                               \* the node writes as itself
  \/ LocalWrite(TRUE)                                \* the node writes for an attested caller
  \/ PeerWrite                                       \* a peer's block arrives

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Nobody the node writes for is refused for pinning less than a parent.
INV_NoLockout == ~lockedOut

\* A block with no attested block beneath it pins no attested operation, so
\* a peer can take it (and its document keeps replicating).
INV_CleanReplicates == \A b \in Written : ~Tainted(b) => Held(b)

\* Every stored block pins at least what each of its parents pins.
INV_PinCovers == \A b \in Written : \A p \in parents[b] : pin[p] \subseteq pin[b]
====
