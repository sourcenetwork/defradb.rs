--------------------------- MODULE GenesisReceiver ---------------------------
\* The story. A C host starts a node with `genesis_readers`, so a replicated
\* document whose genesis names this node's DID grants that DID the initial
\* reader. The host may change the node's identity while the node runs
\* (`defra_node_set_identity`), from one DID to another or to none at all.
\* Meanwhile replicated documents arrive and are merged: each merge attempt
\* reads the DID a genesis must name (the receiver), and commits the grant if
\* its genesis names that DID. A merge may conflict and run again.
\*
\* What must never happen: once the host's change has completed, a merge that
\* reads the receiver still grants the DID the node no longer has, or misses
\* the DID it has now; a cleared identity is still granted; a merge grants a
\* DID other than the one it read; a retry decides with a receiver read
\* before it ran again.
\*
\* The code: `DB::set_genesis_receiver` and `DB::genesis_receiver` in
\* `crates/database/db/src/database/mod.rs`, read by `receiver_did` in
\* `crates/database/db/src/merge/merge_handler/composite_fields.rs`, and set by
\* `defra_node_set_identity` in `crates/entry-points/ffi/src/acp/identity.rs`
\* before it swaps the node's identity.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* The DIDs a host may give the node, and "nobody" for a cleared identity.
DIDs == {"a", "b"}
\* Every value the identity or the receiver can hold.
Holders == DIDs \cup {"nobody"}
\* Two replicated documents: one whose genesis names "a", one naming "b".
Docs == {"toA", "toB"}
\* The DID each document's immutable addressed field names.
Address(d) == IF d = "toA" THEN "a" ELSE "b"

\* identity: the node's identity in the FFI state, what defra_node_identity reports.
\* receiver: the DID the database holds for genesis grants (the Atom).
\* busy: a defra_node_set_identity call has stored the receiver but not yet
\*   swapped the identity; it has not returned to the host.
\* target: the identity that call is setting.
\* changes: how many identity changes happened, bounded to keep the model small.
\* phase: where each document's merge is: not started, read, or committed.
\* seen: the receiver each merge attempt read.
\* stable: whether that read happened with no identity change in flight.
\* expected: the node's identity at that read.
\* granted: whether the merge committed a reader grant for its document.
\* retries: how many times each merge ran again, bounded.
VARIABLES identity, receiver, busy, target, changes, phase, seen, stable, expected, granted, retries

\* Every variable, for stuttering steps.
vars == <<identity, receiver, busy, target, changes, phase, seen, stable, expected, granted, retries>>

\* The node starts as "a"; its projector binds "a" as the receiver. No merge ran.
Init == /\ identity = "a" /\ receiver = "a" /\ changes = 0
        \* No identity change is in flight.
        /\ busy = FALSE /\ target = "a"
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

\* The host starts changing the identity to `to`, and the call first stores the
\* receiver. The "frozen" bug never stores it: the receiver stays at startup's.
Begin(to) == /\ ~busy /\ changes < 2 /\ to # identity
             \* Store the receiver, unless the bug keeps the startup binding.
             /\ receiver' = IF Bug = "frozen" THEN receiver ELSE to
             \* The call has not returned yet; it remembers where it is going.
             /\ busy' = TRUE /\ target' = to
             \* One more change counted.
             /\ changes' = changes + 1
             \* The identity itself and the merges are untouched by this step.
             /\ UNCHANGED <<identity, phase, seen, stable, expected, granted, retries>>

\* The call swaps the node's identity and returns to the host.
Finish == /\ busy
          \* The identity becomes the one the call was given.
          /\ identity' = target
          \* Nothing is in flight any more.
          /\ busy' = FALSE
          \* The receiver and the merges are untouched by this step.
          /\ UNCHANGED <<receiver, target, changes, phase, seen, stable, expected, granted, retries>>

\* A merge attempt of document d reads the receiver, once, in its transaction.
Read(d) == /\ phase[d] = "idle"
           \* The attempt now holds the receiver it read.
           /\ phase' = [phase EXCEPT ![d] = "read"]
           \* Remember what it read.
           /\ seen' = [seen EXCEPT ![d] = receiver]
           \* Note whether the host's change was settled at that moment.
           /\ stable' = [stable EXCEPT ![d] = ~busy]
           \* And which identity the node had then.
           /\ expected' = [expected EXCEPT ![d] = identity]
           \* Nothing else changes when a merge reads.
           /\ UNCHANGED <<identity, receiver, busy, target, changes, granted, retries>>

\* The attempt conflicts and runs again, reading the receiver anew. The
\* "cached" bug keeps the receiver the first attempt read.
Retry(d) == /\ phase[d] = "read" /\ retries[d] < 1
            \* One more run counted for this document.
            /\ retries' = [retries EXCEPT ![d] = retries[d] + 1]
            \* The new run reads the receiver again, unless the bug reuses the old read.
            /\ seen' = IF Bug = "cached" THEN seen ELSE [seen EXCEPT ![d] = receiver]
            \* The new run notes whether a change was in flight now.
            /\ stable' = [stable EXCEPT ![d] = ~busy]
            \* And which identity the node has now.
            /\ expected' = [expected EXCEPT ![d] = identity]
            \* The identity, receiver and grants are untouched by a retry.
            /\ UNCHANGED <<identity, receiver, busy, target, changes, phase, granted>>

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
             /\ UNCHANGED <<identity, receiver, busy, target, changes, seen, stable, expected, retries>>

\* Identity changes and merges interleave in every order.
Next == \/ \E to \in Holders : Begin(to)
        \/ Finish
        \/ \E d \in Docs : Read(d) \/ Retry(d) \/ Commit(d)

\* Steps may also wait.
Spec == Init /\ [][Next]_vars

\* When no change is in flight, the receiver is the node's identity.
INV_ReceiverFollowsIdentity == ~busy => receiver = identity

\* A merge grants only the DID its genesis names, and only if it read that DID.
INV_GrantsWhatItRead == \A d \in Docs : granted[d] => (seen[d] # "nobody" /\ Address(d) = seen[d])

\* A merge whose read happened with no change in flight decides with the
\* node's identity at that read: it grants exactly a genesis naming that
\* identity, never an identity the node no longer has, never a cleared one.
INV_DecidesWithCurrentIdentity ==
    \A d \in Docs : (phase[d] = "done" /\ stable[d]) =>
        (granted[d] <=> (expected[d] # "nobody" /\ Address(d) = expected[d]))
=============================================================================
