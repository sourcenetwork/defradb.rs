---- MODULE ReplicatorCollectionScope ----
\* A receiver carries a known collection through to a merge, where the ordinary
\* replicator grant can apply only to that collection. A separate explicit replay
\* authorization keeps its own verdict. Grant context is an input; the model
\* does not establish which transports supply it or whether a document merges.
\* Rust: DagFetchContext::fill_missing_from_block in dag_context.rs keeps the
\* known ID; handle_branchable_sync_reply in event_handler/branchable_sync.rs
\* and handle_two_stream_request in event_handler/pushlog.rs consult the
\* receiver's scoped registry; BlockMetadata::allows_explicit_replay_for
\* in defra-core/src/merge.rs chooses between the two kinds of authorization.
\* Each configuration chooses the real rule or one deliberately broken rule.
CONSTANT Rule
\* Two stable IDs and one distinct newer version suffice to distinguish equality.
Collections == {"A", "B"}
Version == "V2"
Absent == "absent"
\* `accept` and `deny` are the already evaluated explicit replay authorization.
\* `ordinary` means that no such authorization was supplied.
AuthResults == {"accept", "deny", "ordinary"}
\* Pick the inputs once and record one decision; nothing else changes afterward.
VARIABLES known, target, registered, auth, scope, granted
vars == <<known, target, registered, auth, scope, granted>>

\* Version recovery must not replace an ID we already know. Absent metadata
\* can still reach the merge predicate: the model does not require recovery.
Init ==
    /\ known \in Collections \cup {Absent}
    /\ target \in Collections
    /\ registered \in BOOLEAN
    /\ auth \in AuthResults
    /\ scope = IF Rule = "OverwriteKnown" /\ known # Absent THEN Version ELSE known
    /\ granted = IF auth # "ordinary" /\ Rule # "IgnoreAuthorization"
                 \* Use an existing authorization's verdict rather than the ordinary grant.
                 THEN auth = "accept"
                 \* The ordinary decision needs both registration and a matching ID.
                 ELSE (registered \/ Rule = "IgnoreRegistration") /\ (scope = target
                     \/ (Rule = "CrossCollection" /\ scope # Absent)
                     \/ (Rule = "AcceptAbsent" /\ scope = Absent))

\* Stay at the recorded decision so TLC can check every bounded input choice.
Next == UNCHANGED vars
\* An ordinary grant for a known collection allows the exception exactly there.
INV_MatchingScope ==
    (auth = "ordinary" /\ known # Absent) =>
        (granted = (registered /\ known = target))
\* Missing metadata scope never grants the ordinary exception.
INV_AbsentScopeDenies == (auth = "ordinary" /\ known = Absent) => ~granted
\* Version updates do not turn a known collection into a version ID.
INV_StableIdentity == known # Absent => scope = known
\* An existing authorization's decision does not depend on the ordinary grant.
INV_AuthorizationUnchanged == auth # "ordinary" => (granted = (auth = "accept"))
====
