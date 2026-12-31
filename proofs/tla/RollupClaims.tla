------------------------- MODULE RollupClaims -------------------------
\* Rust: crates/database/db/src/collection/ops/purge.rs purge_rows
\* Rust: crates/database/db/src/collection/ops/truncate/all.rs truncate_chunk_in, note_created_during_truncate
\* Rust: crates/database/db/src/collection/series.rs release_series, claim_series
\* The source changes label. Removing its old summary A lets the next
\* refresh publish B. If another document already won this key, the
\* purge must not displace it; another view is never part of this delete.
EXTENDS Naturals                                             \* small owner identities
CONSTANT Mode                                                 \* break one guard per negative run
VARIABLES path, prior, owner, secondView, phase, admitted     \* initial key, current claims and results
vars == <<path,prior,owner,secondView,phase,admitted>>         \* one complete transaction trace
Init == /\ path \in {"purge","chunk","arrival"}              \* direct purge, snapshot or late creation
        /\ prior \in {"A","other","empty"} /\ owner = prior  \* compare the captured ID with the stored claim
        /\ secondView = "A" /\ phase = "remove" /\ admitted = FALSE \* even identical IDs are scoped by root
Remove == /\ phase = "remove" /\ phase' = "refresh"           \* read A's series before dropping its blob
          /\ owner' = IF Mode # path /\ (owner = "A" \/ Mode = "Blind") \* each removal path must compare
                       THEN "empty" ELSE owner               \* a stale row cannot free another claim
          /\ secondView' = IF Mode = "Root" THEN "empty" ELSE secondView \* only the selected view changes
          /\ UNCHANGED <<path,prior,admitted>>                \* retain the original owner as witness
Refresh == /\ phase = "refresh" /\ phase' = "compete"        \* a new label changes the genesis ID
           /\ admitted' = (owner = "empty" /\ Mode # "Blocked") \* B wins exactly an available series
           /\ owner' = IF admitted' THEN "B" ELSE owner       \* a refusal leaves the live winner alone
           /\ UNCHANGED <<path,prior,secondView>>             \* no cross-view effect
Compete == /\ phase = "compete" /\ Mode # "Stop"             \* another refresh proposes C
           /\ owner' = IF Mode = "Steal" \/ owner = "empty" THEN "C" ELSE owner \* claim only vacant keys
           /\ phase' = "done" /\ UNCHANGED <<path,prior,secondView,admitted>> \* record the final winner
Next == Remove \/ Refresh \/ Compete                            \* commit order for this series
INV_Claim == /\ secondView = "A"                              \* a different root retains its owner
             /\ (phase = "refresh" => owner = IF prior = "A" THEN "empty" ELSE prior) \* release iff owned
             /\ (phase \in {"compete","done"} =>               \* the third writer cannot displace the second
                   /\ admitted = (prior # "other")             \* never accept two live owners
                   /\ owner = IF prior = "other" THEN "other" ELSE "B") \* right winner after replacement
             /\ (phase = "done" \/ ENABLED Next)                \* every case must finish
Spec == Init /\ [][Next]_vars \* A completed competition may stay at rest.
================================================================================
