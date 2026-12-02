---- MODULE ReconcileOvertakenRoot ----
\* The story, in plain words.
\*
\* A node reads ACP facts from Vera through a light client that keeps a cache
\* of verified proofs (such as the policy record) keyed by state root, alongside
\* a header chain holding the newest authenticated head (term, height, root)
\* and the newest certified term.
\*
\* Some proofs come from direct proof RPCs that do not update the header chain
\* on their own. When a direct proof returns a different state root than the
\* cached policy proof, the observation is overtaken and will be asked again.
\* Before asking again, the provider reconciles the cache so that:
\*   1. A proof from an earlier voided term (found_term < certified_term) never
\*      evicts cache entries valid at the newer term's head.
\*   2. A proof from a newer term (term > head.term, or term > 0 while the head
\*      was just voided to None by a takeover) evicts stale cache entries even
\*      when its height is at or below the old term's height, because a new
\*      term restarts above its cut.
\*   3. A lagging proof in the same or unknown term (found_height <=
\*      expected_height) never evicts cache entries valid at the current head
\*      (or anything when there is no head).
\*   4. A strictly newer proof whose height the header chain has already
\*      reached or passed (head.height >= found_height) evicts against the
\*      fresher head root rather than the older proof root, so cache entries
\*      already valid at the head survive.
\*   5. Otherwise, when a strictly newer proof arrives ahead of the header
\*      chain, stale cache entries at the older root are evicted against the
\*      proof's root so the next retry fetches a live proof instead of hitting
\*      the stale cache again.
\*
\* What must never happen:
\*   * a voided-term proof evicting a cache entry valid at the current head;
\*   * a newer-term proof (with a live head or a voided head) leaving a stale
\*     cache entry behind;
\*   * a lagging same-or-unknown-term proof evicting a valid head cache entry
\*     (or evicting anything when there is no head);
\*   * a proof behind an already caught-up header chain evicting a cache entry
\*     valid at the fresher head;
\*   * a strictly newer proof ahead of the header chain leaving a stale cache
\*     entry behind.
\*
\* Rust anchors: `reconcile_overtaken_root`, `RootCacheSync`, `ObservedHead` in
\* crates/engine/vera/src/vera_rs/provider/verified.rs; `at_policy_root_synced`
\* in crates/engine/vera/src/vera_rs/provider/exact_relationship.rs;
\* `group_member` in crates/engine/vera/src/vera_rs/provider/assignments.rs.
EXTENDS Naturals

CONSTANTS
    GuardVoidedTerm,         \* TRUE: a proof from term < certified_term preserves head cache
    GuardNewerTerm,          \* TRUE: a proof with term > head.term evicts stale cache
    GuardVoidedHeadNewerTerm,\* TRUE: with head = None, a proof with term > 0 evicts stale cache
    GuardLaggingHeight,      \* TRUE: a proof with found_height <= expected_height preserves cache
    GuardCaughtUpHead,       \* TRUE: when head.height >= found_height, evict against head root
    GuardEvictOvertaken      \* TRUE: a strictly newer proof ahead of head evicts stale cache

VARIABLES
    hasHead,        \* TRUE when HeaderChain holds an authenticated head (Some(head))
    headTerm,       \* the head's consensus term (0 when hasHead is FALSE)
    headHeight,     \* the head's block height (0 when hasHead is FALSE)
    headRoot,       \* the head's module_state_root (0 when hasHead is FALSE)
    certifiedTerm,  \* the newest term certified by HeaderChain::term_certificate
    expectedHeight, \* the height of the earlier or cached proof that disagreed
    foundRoot,      \* the module_state_root of the disagreeing direct proof
    foundHeight,    \* the block height of the disagreeing direct proof
    hasFoundTerm,   \* TRUE when the disagreeing proof carries a known term (Some(term))
    foundTerm,      \* the proof's consensus term (0 when hasFoundTerm is FALSE)
    cacheRoot,      \* the module_state_root of a cached entry in AcpCache
    cachePresent,   \* TRUE while that cached entry remains in AcpCache
    reconciled      \* TRUE once reconcile_overtaken_root has run

\* All state variables bundled for stuttering steps.
vars == <<hasHead, headTerm, headHeight, headRoot, certifiedTerm,
          expectedHeight, foundRoot, foundHeight, hasFoundTerm, foundTerm,
          cacheRoot, cachePresent, reconciled>>

\* Bounded domains large enough to cover every ordering of terms, heights, and roots.
\* Three terms (0..2) cover voided term > 0 under certified_term = 2 with a voided head.
Terms == 0..2
\* Three heights cover lagging (<, =), strictly newer (>), and caught-up head (>=).
Heights == 0..2
\* Three roots cover stale cached root, disagreeing proof root, and caught-up head root.
Roots == 0..2

\* Every variable holds a value of the expected kind.
TypeOK ==
    /\ hasHead \in BOOLEAN                  \* head is present or voided
    /\ headTerm \in Terms                   \* head term is a small term number
    /\ headHeight \in Heights               \* head height is a small height
    /\ headRoot \in Roots                   \* head root is a root identifier
    /\ certifiedTerm \in Terms              \* certified term is a small term number
    /\ expectedHeight \in Heights           \* expected height is a small height
    /\ foundRoot \in Roots                  \* found proof root is a root identifier
    /\ foundHeight \in Heights              \* found proof height is a small height
    /\ hasFoundTerm \in BOOLEAN             \* whether the proof carries a known term
    /\ foundTerm \in Terms                  \* found proof term is a small term number
    /\ cacheRoot \in Roots                  \* cached entry root is a root identifier
    /\ cachePresent \in BOOLEAN             \* whether the cached entry is still present
    /\ reconciled \in BOOLEAN               \* whether reconciliation has run

\* Start in any valid light-client state before reconciliation runs, with one
\* cached entry present at `cacheRoot`. HeaderChain only ever adopts a head
\* whose term does not exceed `certifiedTerm`.
Init ==
    /\ certifiedTerm \in Terms                                \* any certified term
    /\ hasHead \in BOOLEAN                                    \* head may be present or voided
    /\ IF hasHead
       THEN /\ headTerm \in 0..certifiedTerm                  \* a live head is within certifiedTerm
            /\ headHeight \in Heights                         \* at any height
            /\ headRoot \in Roots                             \* and any state root
       ELSE /\ headTerm = 0 /\ headHeight = 0 /\ headRoot = 0 \* canonical placeholder when None
    /\ expectedHeight \in Heights                             \* any expected policy height
    /\ foundRoot \in Roots                                    \* any disagreeing proof root
    /\ foundHeight \in Heights                                \* any disagreeing proof height
    /\ hasFoundTerm \in BOOLEAN                               \* proof term may be known or unknown
    /\ IF hasFoundTerm
       THEN foundTerm \in Terms                               \* any known consensus term
       ELSE foundTerm = 0                                     \* canonical placeholder when None
    /\ cacheRoot \in Roots                                    \* any cached entry root
    /\ cachePresent = TRUE                                    \* the cached entry starts present
    /\ reconciled = FALSE                                     \* reconciliation has not run yet

\* Whether the proof carries a term strictly older than the certified term.
IsVoidedTerm ==
    hasFoundTerm /\ foundTerm < certifiedTerm

\* Whether the proof carries a term strictly newer than the live head's term.
IsNewerThanHeadTerm ==
    hasHead /\ hasFoundTerm /\ foundTerm > headTerm

\* Whether the head is voided (None) and the proof carries a term above 0.
IsVoidedHeadNewerTerm ==
    ~hasHead /\ hasFoundTerm /\ foundTerm > 0

\* Whether the proof's height is not strictly newer than the expected height.
IsLaggingHeight ==
    foundHeight <= expectedHeight

\* Whether the header chain already holds a head at or above the proof's height.
IsCaughtUpHead ==
    hasHead /\ headHeight >= foundHeight

\* Models `AcpCache::invalidate_stale(keepRoot)`: keeps the cached entry only
\* when its root equals `keepRoot`.
KeepOnly(keepRoot) ==
    cachePresent' = (cacheRoot = keepRoot)

\* Models leaving `AcpCache` untouched when no head root is available to retain.
LeaveCache ==
    cachePresent' = cachePresent

\* Models preserving entries valid at the current head: evict against
\* `head.module_state_root` if a head exists, otherwise leave the cache alone.
PreserveHead ==
    IF hasHead THEN KeepOnly(headRoot) ELSE LeaveCache

\* Run `reconcile_overtaken_root` once, checking each guard in order.
Reconcile ==
    /\ ~reconciled                                                \* runs once per mismatch
    /\ reconciled' = TRUE                                         \* mark reconciliation done
    /\ IF GuardVoidedTerm /\ IsVoidedTerm                         \* 1. voided earlier term
       THEN PreserveHead                                          \*    never evict newer head cache
       ELSE IF (GuardNewerTerm /\ IsNewerThanHeadTerm)            \* 2a. newer term than live head
               \/ (GuardVoidedHeadNewerTerm /\ IsVoidedHeadNewerTerm) \* 2b. term > 0 on voided head
            THEN KeepOnly(foundRoot)                              \*    evict stale old-term entries
            ELSE IF GuardLaggingHeight /\ IsLaggingHeight         \* 3. lagging height in same term
                 THEN PreserveHead                                \*    preserve fresher head cache
                 ELSE IF GuardCaughtUpHead /\ IsCaughtUpHead      \* 4. header chain already caught up
                      THEN PreserveHead                           \*    preserve fresher head cache
                      ELSE IF GuardEvictOvertaken                 \* 5. overtaken ahead of head
                           THEN KeepOnly(foundRoot)               \*    evict stale cache entries
                           ELSE LeaveCache                        \*    planted bug: no eviction
    /\ UNCHANGED <<hasHead, headTerm, headHeight, headRoot, certifiedTerm, \* header chain stays read-only
                   expectedHeight, foundRoot, foundHeight, hasFoundTerm, foundTerm, cacheRoot>> \* inputs and original cache root stay fixed

\* Once reconciliation ran, nothing further changes.
Done ==
    /\ reconciled      \* reconciliation already completed
    /\ UNCHANGED vars  \* stutter cleanly without deadlock

\* Either reconcile once or stutter afterward.
Next == Reconcile \/ Done

\* Every run starts in a valid initial state and takes Next or stutters.
Spec == Init /\ [][Next]_vars

\* A proof from an earlier voided term never evicts a cache entry valid at the
\* current head, and evicts nothing when there is no head.
INV_VoidedTermPreservesHeadCache ==
    (reconciled /\ IsVoidedTerm) =>
        IF hasHead
        THEN (cacheRoot = headRoot => cachePresent)
        ELSE cachePresent

\* A non-voided proof from a newer term (above head.term, or above 0 while the
\* head is voided) evicts every cached entry whose root disagrees with it, even
\* when the new term's height is at or below the old expected height.
INV_NewerTermEvictsStaleCache ==
    (reconciled /\ ~IsVoidedTerm /\ (IsNewerThanHeadTerm \/ IsVoidedHeadNewerTerm)
        /\ cacheRoot # foundRoot) => ~cachePresent

\* A lagging proof in the same or unknown term (found_height <= expected_height)
\* never evicts a cache entry valid at the current head, and evicts nothing when
\* there is no head.
INV_LaggingProofPreservesCache ==
    (reconciled /\ ~IsVoidedTerm /\ ~IsNewerThanHeadTerm /\ ~IsVoidedHeadNewerTerm
        /\ IsLaggingHeight) =>
        IF hasHead
        THEN (cacheRoot = headRoot => cachePresent)
        ELSE cachePresent

\* When a strictly newer same-or-unknown-term proof arrives after the header
\* chain already reached or passed its height, cache entries valid at the
\* current head are preserved.
INV_CaughtUpHeadPreservesHeadCache ==
    (reconciled /\ ~IsVoidedTerm /\ ~IsNewerThanHeadTerm /\ ~IsLaggingHeight
        /\ IsCaughtUpHead /\ cacheRoot = headRoot) => cachePresent

\* When a non-voided proof strictly ahead of both the expected height and the
\* header chain disagrees with the cached root, the stale cache entry is evicted
\* so the next retry fetches a live proof.
INV_OvertakenEvictsStaleCache ==
    (reconciled /\ ~IsVoidedTerm /\ ~IsLaggingHeight /\ ~IsCaughtUpHead
        /\ cacheRoot # foundRoot) => ~cachePresent
====
