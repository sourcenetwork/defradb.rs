--------------------------- MODULE GenesisReceiver ---------------------------
\* The story. A C host starts a node with `genesis_readers`, so a replicated
\* document whose genesis names this node's DID grants that DID the initial
\* reader. The host may change the node's identity while the node runs
\* (`defra_node_set_identity`), from one DID to another or to none at all, and
\* may make two such calls at once from two threads: nothing orders them.
\* Meanwhile replicated documents arrive and are merged: each merge attempt
\* reads the DID a genesis must name (the receiver), and commits the grant if
\* its genesis names that DID. A merge may conflict and run again.
\*
\* What must never happen: once every call has returned, the receiver differs
\* from the identity the host sees; a merge that read the receiver with no call
\* in flight grants an identity the node no longer has, misses the one it has,
\* or grants a cleared identity; a merge grants a DID other than the one it
\* read; a retry decides with a receiver read before it ran again.
\*
\* The code keeps one value: the database reads the receiver from the host's
\* own identity record (`IdentityReceiver` in
\* `crates/entry-points/ffi/src/state/identity.rs`, installed by
\* `DB::follow_genesis_receiver` and read by `DB::genesis_receiver` in
\* `crates/database/db/src/database/mod.rs`, called from `receiver_did` in
\* `crates/database/db/src/merge/merge_handler/composite_fields.rs`), and
\* `defra_node_set_identity` in `crates/entry-points/ffi/src/acp/identity.rs`
\* swaps that record in one step. So a call is one step here. The "twostores"
\* bug models the earlier design, a separate receiver stored before the swap.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* The DIDs a host may give the node, and "nobody" for a cleared identity.
DIDs == {"a", "b"}
\* Every value the identity or the receiver can hold.
Holders == DIDs \cup {"nobody"}
\* Two host threads that may each be inside defra_node_set_identity.
Calls == {"c1", "c2"}
\* Two replicated documents: one whose genesis names "a", one naming "b".
Docs == {"toA", "toB"}
\* The DID each document's immutable addressed field names.
Address(d) == IF d = "toA" THEN "a" ELSE "b"

\* identity: the node's identity record, what defra_node_identity reports.
\* receiver: the DID a merge reads. In the code it is the same record; the
\*   model keeps it apart so the RED configurations can split them.
\* call: where each host thread is: "out" of the call, or "half" way through
\*   (only the "twostores" bug has a half-way point).
\* target: the identity each thread's call is setting.
\* changes: how many calls started, bounded to keep the model small.
\* phase: where each document's merge is: not started, read, or committed.
\* seen: the receiver each merge attempt read.
\* stable: whether that read happened with no call in flight.
\* expected: the node's identity at that read.
\* granted: whether the merge committed a reader grant for its document.
\* retries: how many times each merge ran again, bounded.
VARIABLES identity, receiver, call, target, changes, phase, seen, stable, expected, granted, retries

\* Every variable, for stuttering steps.
vars == <<identity, receiver, call, target, changes, phase, seen, stable, expected, granted, retries>>

\* The variables the host's calls change.
hostVars == <<identity, receiver, call, target, changes>>
\* The variables the merges change.
mergeVars == <<phase, seen, stable, expected, granted, retries>>

\* The node starts as "a", and the receiver reads "a". No call, no merge ran.
Init == /\ identity = "a" /\ receiver = "a" /\ changes = 0
        \* Both host threads are outside any call.
        /\ call = [c \in Calls |-> "out"] /\ target = [c \in Calls |-> "a"]
        \* No merge has started.
        /\ phase = [d \in Docs |-> "idle"]
        \* Nothing was read yet.
        /\ seen = [d \in Docs |-> "nobody"]
        \* Nothing was read yet, so no read is marked stable.
        /\ stable = [d \in Docs |-> FALSE]
        \* Nothing was read yet.
        /\ expected = [d \in Docs |-> "nobody"]
        \* Nothing was granted yet.
        /\ granted = [d \in Docs |-> FALSE]
        \* No merge ran again yet.
        /\ retries = [d \in Docs |-> 0]

\* Whether some host thread is inside a call.
Busy == \E c \in Calls : call[c] # "out"

\* Thread c calls defra_node_set_identity with `to`. Correctly, the call swaps
\* the one record, so the identity and the receiver change together and the
\* call returns. The "frozen" bug never moves the receiver off its startup
\* value. The "twostores" bug stores the receiver now and swaps the identity
\* in a later step, leaving the call half done.
Set(c, to) == /\ call[c] = "out" /\ changes < 3
              \* One more call counted.
              /\ changes' = changes + 1
              \* Remember what this call sets.
              /\ target' = [target EXCEPT ![c] = to]
              \* The receiver moves to `to`, unless the bug froze it.
              /\ receiver' = IF Bug = "frozen" THEN receiver ELSE to
              \* With one record the identity moves in the same step.
              /\ identity' = IF Bug = "twostores" THEN identity ELSE to
              \* Only the two-store bug leaves the call half done.
              /\ call' = [call EXCEPT ![c] = IF Bug = "twostores" THEN "half" ELSE "out"]
              \* A call does not touch the merges.
              /\ UNCHANGED mergeVars

\* The "twostores" bug's second step: thread c swaps the identity it set and
\* returns. Another thread's call may have run in between.
Swap(c) == /\ call[c] = "half"
           \* The identity becomes this call's target.
           /\ identity' = target[c]
           \* This thread is out of the call.
           /\ call' = [call EXCEPT ![c] = "out"]
           \* The receiver, targets and count are untouched by this step.
           /\ UNCHANGED <<receiver, target, changes>>
           \* A call does not touch the merges.
           /\ UNCHANGED mergeVars

\* A merge attempt of document d reads the receiver, once, in its transaction.
Read(d) == /\ phase[d] = "idle"
           \* The attempt now holds the receiver it read.
           /\ phase' = [phase EXCEPT ![d] = "read"]
           \* Remember what it read.
           /\ seen' = [seen EXCEPT ![d] = receiver]
           \* Note whether every call had returned at that moment.
           /\ stable' = [stable EXCEPT ![d] = ~Busy]
           \* And which identity the node had then.
           /\ expected' = [expected EXCEPT ![d] = identity]
           \* Nothing else changes when a merge reads.
           /\ UNCHANGED <<granted, retries>>
           \* A merge does not touch the host's record.
           /\ UNCHANGED hostVars

\* The attempt conflicts and runs again, reading the receiver anew. The
\* "cached" bug keeps the receiver the first attempt read.
Retry(d) == /\ phase[d] = "read" /\ retries[d] < 1
            \* One more run counted for this document.
            /\ retries' = [retries EXCEPT ![d] = retries[d] + 1]
            \* The new run reads the receiver again, unless the bug reuses the old read.
            /\ seen' = IF Bug = "cached" THEN seen ELSE [seen EXCEPT ![d] = receiver]
            \* The new run notes whether every call had returned now.
            /\ stable' = [stable EXCEPT ![d] = ~Busy]
            \* And which identity the node has now.
            /\ expected' = [expected EXCEPT ![d] = identity]
            \* The phase and grants are untouched by a retry.
            /\ UNCHANGED <<phase, granted>>
            \* A merge does not touch the host's record.
            /\ UNCHANGED hostVars

\* The attempt commits: it grants the reader when the genesis names the DID it
\* read. A cleared receiver names nobody, so it never matches. The "wrongdid"
\* bug grants without comparing.
Commit(d) == /\ phase[d] = "read"
             \* The merge is done.
             /\ phase' = [phase EXCEPT ![d] = "done"]
             \* Grant exactly when the address equals the receiver read.
             /\ granted' = [granted EXCEPT ![d] =
                              Bug = "wrongdid" \/ (seen[d] # "nobody" /\ Address(d) = seen[d])]
             \* Nothing else changes when a merge commits.
             /\ UNCHANGED <<seen, stable, expected, retries>>
             \* A merge does not touch the host's record.
             /\ UNCHANGED hostVars

\* Host calls and merges interleave in every order.
Next == \/ \E c \in Calls, to \in Holders : Set(c, to)
        \/ \E c \in Calls : Swap(c)
        \/ \E d \in Docs : Read(d) \/ Retry(d) \/ Commit(d)

\* Steps may also wait.
Spec == Init /\ [][Next]_vars

\* Once every call has returned, the receiver is the identity the host sees.
INV_ReceiverFollowsIdentity == ~Busy => receiver = identity

\* A merge grants only the DID its genesis names, and only if it read that DID.
INV_GrantsWhatItRead == \A d \in Docs : granted[d] => (seen[d] # "nobody" /\ Address(d) = seen[d])

\* A merge whose read happened with no call in flight decides with the node's
\* identity at that read: it grants exactly a genesis naming that identity,
\* never an identity the node no longer has, never a cleared one.
INV_DecidesWithCurrentIdentity ==
    \A d \in Docs : (phase[d] = "done" /\ stable[d]) =>
        (granted[d] <=> (expected[d] # "nobody" /\ Address(d) = expected[d]))
=============================================================================
