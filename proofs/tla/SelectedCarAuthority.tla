---------------------- MODULE SelectedCarAuthority ----------------------
\* The story. A node that sends a peer a head hint first commits a grant:
\* this peer may fetch the blocks under this root (a scope). The grant is
\* written in a native transaction before the hint goes out, so a cache loss,
\* time offline or a removed subscription cannot take it away; only a
\* revocation of that scope can, though no production path calls one.
\* The root's document is under a policy, so a grant alone does not serve the
\* blocks: each time the peer fetches, the node also asks whether the peer
\* holds `share` on the document in this node's log now. A grant made while
\* the peer held share outlives a revocation of that share, and serves
\* nothing until the share comes back; the grant itself is kept.
\*
\* Who acts: the sender (grants, hints, revocations), the node's memory (its
\* cache can be lost), time (the peer stays offline), an operator (removing a
\* subscription), and the policy's log (share granted and taken away).
\*
\* What must never happen:
\*   - a root hinted to a peer that still holds share cannot be served
\*     (INV_Recovery);
\*   - a scope nobody granted is served (INV_Scope);
\*   - a revoked scope is served (INV_Revoked);
\*   - a root is served to a peer that holds no share on its document
\*     (INV_ShareGates).
\*
\* Rust: crates/engine/storage/src/stores/peerstore/selected_car.rs (the
\* durable grant and revoke_selected_car_root); crates/database/db/src/merge/
\* push_docs.rs (grant_selected_car_root before the hint);
\* crates/database/p2p/src/sync/coordinator/event_handler/car.rs
\* filter_car_response_blocks, has_restart_safe_root_authority and
\* root_still_sent (the share gate on every rooted fetch).
EXTENDS Naturals
\* Each negative control removes one safety requirement; "none" is the design.
CONSTANT Bug
\* Each number stands for a distinct peer/root pair.
Scopes == {1, 2}
\* The variables: the durable grants, the in-memory cache, what was hinted,
\* what was revoked, whether the subscription is there, whether the peer
\* waited offline, and the scopes whose peer holds no share on the document.
VARIABLES durable, cache, sent, revoked, subscribed, waited, unshared
\* Every variable, for stuttering steps.
vars == <<durable, cache, sent, revoked, subscribed, waited, unshared>>
\* No scope starts granted; the peer holds share on every document.
Init == /\ durable = {} /\ cache = {} /\ sent = {} /\ revoked = {}          \* nothing granted, hinted or revoked
        /\ subscribed = TRUE /\ waited = FALSE /\ unshared = {}            \* subscribed, online, sharing
\* A grant is a committed native transaction, independent of subscriptions.
\* The durability mutant keeps it in the cache only.
Grant(s) == /\ durable' = IF Bug = "durability" THEN durable ELSE durable \cup {s} \* the grant is stored
            /\ cache' = IF Bug = "durability" THEN cache \cup {s} ELSE cache          \* or only cached
            /\ revoked' = revoked \ {s}                                               \* a new grant lifts a revocation
            /\ UNCHANGED <<sent, subscribed, waited, unshared>>
\* A head hint cannot precede its committed serving authority (the send mutant lets it).
Send(s) == /\ (Bug = "send" \/ s \in durable \/ (Bug = "durability" /\ s \in cache)) \* the grant is there
           /\ sent' = sent \cup {s}                                                   \* the hint goes out
           /\ UNCHANGED <<durable, cache, revoked, subscribed, waited, unshared>>
\* A restart or memory pressure loses the cache, never the durable grants.
LoseCache == /\ cache' = {} /\ UNCHANGED <<durable, sent, revoked, subscribed, waited, unshared>>
\* The peer stays offline past any cache deadline (the expiry mutant drops grants then).
Wait == /\ ~waited /\ waited' = TRUE                                         \* once
        /\ durable' = IF Bug = "expiry" THEN {} ELSE durable                 \* grants stay
        /\ UNCHANGED <<cache, sent, revoked, subscribed, unshared>>
\* Removing the collection subscription leaves explicit grants alone (the
\* subscription mutant drops them).
Unsubscribe == /\ subscribed /\ subscribed' = FALSE                          \* the subscription goes
               /\ durable' = IF Bug = "subscription" THEN {} ELSE durable    \* grants stay
               /\ UNCHANGED <<cache, sent, revoked, waited, unshared>>
\* A revocation deletes only the named scope, in native commit order (the
\* revoke mutant forgets to delete it).
Revoke(s) == /\ revoked' = revoked \cup {s}                                   \* s is revoked
             /\ durable' = IF Bug = "revoke" THEN durable ELSE durable \ {s}  \* its grant goes
             /\ cache' = cache \ {s}                                          \* and its cached copy
             /\ UNCHANGED <<sent, subscribed, waited, unshared>>
\* The policy's log takes share on scope s's document from its peer, or gives
\* it back. The grant is not touched either way.
FlipShare(s) == /\ unshared' = IF s \in unshared THEN unshared \ {s} ELSE unshared \cup {s} \* share flips
                /\ UNCHANGED <<durable, cache, sent, revoked, subscribed, waited>>
\* The grant covers a fetch of scope s: the exact scope (the scope mutant
\* lets any grant cover any scope).
Granted(s) == IF Bug = "scope" THEN durable # {} ELSE s \in durable
\* The node serves a fetch of scope s: granted, and its peer holds share now
\* (root_still_sent; the share mutant does not ask).
Allows(s) == Granted(s) /\ (Bug = "share" \/ s \notin unshared)
\* Promise: a hinted root whose peer still holds share stays servable unless revoked.
INV_Recovery == \A s \in sent \ (revoked \cup unshared) : Allows(s)
\* Promise: a scope nobody granted is never served.
INV_Scope == \A s \in Scopes \ durable : ~Allows(s)
\* Promise: a revoked scope is never served.
INV_Revoked == \A s \in revoked : ~Allows(s)
\* Promise: a scope whose peer holds no share is never served.
INV_ShareGates == \A s \in unshared : ~Allows(s)
\* Any step: grants, hints, revocations and share changes overlap in any order.
Next == (\E s \in Scopes : Grant(s) \/ Send(s) \/ Revoke(s) \/ FlipShare(s)) \/ LoseCache \/ Wait \/ Unsubscribe
=============================================================================
