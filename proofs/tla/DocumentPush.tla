---- MODULE DocumentPush ----
\* The story. Someone asks a node to send documents to one peer. Either they
\* name the documents themselves (an explicit selection), or the node replays
\* every document to a replicator it has installed. One call picks its owner
\* once, at the start: an explicit selection owns its own acknowledgements
\* whatever subscriptions exist; a replay needs an installed replicator. Each
\* document is prepared (a replay registers its retry marker), asked about
\* `share`, given its serving grant, sent, and then acknowledged or refused by
\* the peer. The call ends with one result.
\*
\* The documents are under a policy. Before a document is granted or sent the
\* node asks whether the peer holds `share` on it in this node's log. A
\* document it does not hold share on is withheld: nothing is granted or sent,
\* and a replay's marker for it is cleared, so a replay owes it nothing. An
\* explicit selection that named it cannot succeed: it asked for that
\* document, and the peer did not get it. Its error then names every such
\* document with the share refusal ("document <id> is not served to <peer>:
\* it does not hold share on it here"), and names no other document that way.
\*
\* Who acts: the caller (its call), an operator (removing the replicator, or
\* reclaiming the replicator's grants), writers (changing the heads), and the
\* peer (acknowledging or refusing what it was sent).
\*
\* What must never happen:
\*   - an explicit call is owned by a subscription (INV_SelectedAdmitted);
\*   - a document outside the selection is prepared (INV_SelectionScoped);
\*   - a selected document is sent before its grant is durable (INV_GrantRequired);
\*   - a replay keeps working after its replicator was removed (INV_ReplayFence);
\*   - an explicit selection leaves a retry marker (INV_SelectedHasNoMarker);
\*   - a result of "acknowledged" that the acknowledgements do not back
\*     (INV_CompletionTruth, INV_RetainedHeads);
\*   - a retained retry with no marker or no replicator (INV_RetryOwned);
\*   - a document is sent to a peer that holds no share on it
\*     (INV_SentOnlyWithShare);
\*   - an explicit selection succeeds though the peer holds no share on one of
\*     its documents (INV_SelectedNeedsShare);
\*   - a failed selection's error gives a withheld document another reason
\*     than the share refusal, or gives that reason to a document the peer
\*     holds share on (INV_RefusalNamed).
\*
\* Rust: crates/database/db/src/merge/push_docs.rs push_existing_docs_owned
\* (PushOwnership::{Selected, Replicator}; the marker before the share check;
\* SendCheck::allows, whose NotShared branch records a selection's share
\* reason in `failures`; grant_selected_car_root; the pending set of a
\* selection and its "selected document push incomplete" error, which gives
\* each pending document its recorded reason), push_docs/selected.rs
\* send, push_docs/stop.rs; crates/database/db/src/merge/push_docs_share.rs
\* SendCheck::allows; crates/database/db/src/merge/push_docs_replay.rs
\* persist_owned_replay_failures.
EXTENDS Naturals, FiniteSets

\* Each Check* constant is one guard; FALSE removes it (a RED).
CONSTANTS
  AllowSelected,         \* an explicit call may be owned by its selection at all
  CheckExplicitOwner,    \* an explicit call is owned by its selection even with a subscription present
  CheckSelection,        \* only selected documents are prepared
  CheckGrant,            \* a document is sent only under its grant
  CheckFence,            \* a replay prepares nothing once its replicator is removed
  CheckMarkerOwner,      \* only a replay registers retry markers
  CheckAcknowledgements, \* "acknowledged" needs every owed document acknowledged and the heads stable
  CheckRetained,         \* an acknowledged call records the accepted heads for an installed peer
  CheckShare,            \* a document is granted and sent only if the peer holds share on it
  ExcuseSelected,        \* TRUE: the mutant counts a withheld selected document as done
  NameRefusal            \* a selection records the share reason for a withheld document (FALSE: the old code)

\* The variables, each state the code holds for one call.
VARIABLES
  explicit,         \* the caller named the documents
  initiallyPresent, \* the replicator was installed when the call started
  present,          \* the replicator is installed now
  owner,            \* who owns the call: "new" before it chose, then "selected", "replicator" or "refused"
  durable,          \* selected documents whose serving grant is committed (grant_selected_car_root)
  grants,           \* documents the replicator's own serving grants cover
  prepared,         \* documents the call has prepared
  withheld,         \* documents the share gate refused
  sent,             \* documents sent to the peer
  acknowledged,     \* sent documents the peer acknowledged
  refused,          \* sent documents the peer refused
  markers,          \* retry markers the call registered
  stable,           \* the heads have not changed during the call
  result,           \* the call's outcome: "pending" until it finishes
  retained,         \* heads recorded as the installed peer's acknowledged heads
  crossedFence,     \* a replay prepared a document after its replicator was removed
  unshared,         \* documents the peer holds no share on in this node's log
  shareNamed        \* documents a failed selection's error names with the share refusal

\* Every variable, for stuttering steps.
vars == <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld, sent,
          acknowledged, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* Two documents stand for all of them.
Docs == {1, 2}
\* What the call must deliver: the one named document of a selection, or every document.
Wanted == IF explicit THEN {1} ELSE Docs
\* The call has an owner and has not finished.
Active == owner \in {"selected", "replicator"} /\ result = "pending"
\* The share gate refuses document d.
Withholds(d) == CheckShare /\ d \in unshared
\* The withheld documents the call need not deliver: a replay owes nothing for
\* them; a selection asked for them, so it is excused none (unless the mutant).
Excused == IF owner = "replicator" \/ ExcuseSelected THEN withheld ELSE {}

\* At the start: any kind of call, a replicator installed or not, any grants
\* and any share, and nothing done yet.
Init == /\ explicit \in BOOLEAN /\ present \in BOOLEAN                      \* the call and the replicator
        /\ initiallyPresent = present /\ owner = "new"                     \* remembered; no owner yet
        /\ durable = {} /\ grants \in SUBSET Docs                          \* no selected grant; any replicator grants
        /\ prepared = {} /\ withheld = {} /\ sent = {}                     \* nothing prepared, withheld or sent
        /\ acknowledged = {} /\ refused = {}                               \* no replies
        /\ markers = {} /\ retained = {} /\ stable = TRUE                  \* no markers, nothing recorded, heads still
        /\ result = "pending" /\ crossedFence = FALSE                      \* no result; the fence held
        /\ unshared \in SUBSET Docs                                        \* the peer lacks share on any of them
        /\ shareNamed = {}                                                 \* no error yet

\* The call picks its owner once. An explicit call is the selection's; the
\* ownership mutant lets an installed subscription take it.
Choose == /\ owner = "new"                                                  \* not chosen yet
          /\ owner' = IF explicit /\ AllowSelected /\ (CheckExplicitOwner \/ ~present)
                       THEN "selected" ELSE IF present THEN "replicator" ELSE "refused" \* who owns it
          /\ UNCHANGED <<explicit, initiallyPresent, present, durable, grants, prepared, withheld, sent,
                         acknowledged, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* An operator removes the replicator during the call: its markers and its
\* recorded heads go with it.
Remove == /\ Active /\ present                                              \* a call runs, the replicator is there
          /\ present' = FALSE /\ markers' = {} /\ retained' = {}            \* it is removed with its state
          /\ UNCHANGED <<explicit, initiallyPresent, owner, durable, grants, prepared, withheld, sent,
                         acknowledged, refused, stable, result, crossedFence, unshared, shareNamed>>

\* The call prepares document d. A replay registers d's retry marker first,
\* before it asks share (the marker mutant lets a selection register one too).
Prepare(d) == /\ Active /\ d \in Docs \ prepared                            \* d is not prepared yet
              /\ (~CheckSelection \/ d \in Wanted)                         \* only a wanted document
              /\ (~CheckFence \/ owner = "selected" \/ present)            \* a replay only while installed
              /\ prepared' = prepared \cup {d}                             \* d is prepared
              /\ markers' = IF owner = "replicator" \/ ~CheckMarkerOwner
                             THEN markers \cup {d} ELSE markers            \* a replay's marker
              /\ crossedFence' = (crossedFence \/ (owner = "replicator" /\ ~present)) \* a replay past removal
              /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, withheld, sent,
                             acknowledged, refused, stable, result, retained, unshared, shareNamed>>

\* The share gate refuses prepared document d: nothing is granted or sent, and
\* a replay clears d's marker (complete_retry_scope with no heads).
Withhold(d) == /\ Active /\ d \in prepared \ (durable \cup sent \cup withheld) \* d is prepared, not yet past the gate
               /\ Withholds(d)                                             \* the peer holds no share on it
               /\ withheld' = withheld \cup {d}                            \* d is withheld
               /\ markers' = markers \ {d}                                 \* and owed nothing
               /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, sent,
                              acknowledged, refused, stable, result, retained, crossedFence, unshared, shareNamed>>

\* A selection commits d's serving grant, once the share gate let d through.
Authorize(d) == /\ Active /\ owner = "selected" /\ d \in prepared \ durable \* a prepared selected document
                /\ ~Withholds(d)                                           \* the gate let it through
                /\ durable' = durable \cup {d}                             \* its grant is committed
                /\ UNCHANGED <<explicit, initiallyPresent, present, owner, grants, prepared, withheld, sent,
                               acknowledged, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* An operator reclaims the replicator's grants.
Reclaim == /\ grants # {} /\ grants' = {}                                   \* every replicator grant goes
           /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, prepared, withheld, sent,
                          acknowledged, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* The call sends prepared document d under its grant, once the share gate let it through.
Send(d) == /\ Active /\ d \in prepared \ sent                               \* prepared, not sent yet
           /\ ~Withholds(d)                                                \* the gate let it through
           /\ (~CheckGrant \/ d \in (IF owner = "selected" THEN durable ELSE grants)) \* under its grant
           /\ sent' = sent \cup {d}                                        \* it is sent
           /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld,
                          acknowledged, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* The peer acknowledges sent document d.
Acknowledge(d) == /\ Active /\ d \in sent \ (acknowledged \cup refused)     \* sent, no reply yet
                  /\ acknowledged' = acknowledged \cup {d}                 \* acknowledged
                  /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld,
                                 sent, refused, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* The peer refuses sent document d.
Refuse(d) == /\ Active /\ d \in sent \ (acknowledged \cup refused)          \* sent, no reply yet
            /\ refused' = refused \cup {d}                                 \* refused
            /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld,
                           sent, acknowledged, markers, stable, result, retained, crossedFence, unshared, shareNamed>>

\* A writer changes the heads during the call.
ChangeHeads == /\ Active /\ stable /\ stable' = FALSE                       \* the heads moved
               /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld,
                              sent, acknowledged, refused, markers, result, retained, crossedFence, unshared, shareNamed>>

\* The call ends once every send has a reply. It is acknowledged when every
\* owed document was acknowledged under stable heads (and, for a selection,
\* granted); otherwise a replay with markers left keeps them for its retry,
\* and anything else fails. A failed selection's error gives each withheld
\* document the share refusal as its reason (the mutant, the old code: the
\* fallback reason, which names no refusal).
Finish == /\ Active /\ sent \subseteq (acknowledged \cup refused)           \* every send answered
          /\ LET owed == Wanted \ Excused                                  \* what the call must deliver
                 complete == (owed \subseteq acknowledged) /\ stable       \* all of it, under stable heads
                 accepted == (complete \/ ~CheckAcknowledgements)
                             /\ (~CheckGrant \/ owner # "selected" \/ owed \subseteq durable) \* granted too
             IN /\ result' = IF accepted THEN "acknowledged"
                              ELSE IF owner = "replicator" /\ present /\ markers # {}
                                   THEN "retainedRetry" ELSE "failed"      \* the one result
                /\ markers' = IF accepted THEN {} ELSE markers             \* success clears the markers
                /\ retained' = IF accepted /\ present /\ CheckRetained
                                 THEN retained \cup acknowledged ELSE retained \* and records the heads
                /\ shareNamed' = IF owner = "selected" /\ ~accepted /\ NameRefusal
                                   THEN withheld ELSE {}                    \* the share reasons of its error
          /\ UNCHANGED <<explicit, initiallyPresent, present, owner, durable, grants, prepared, withheld,
                         sent, acknowledged, refused, stable, crossedFence, unshared>>

\* Any one step.
Next == Choose \/ Remove \/ ChangeHeads \/ Finish \/ Reclaim
        \/ (\E d \in Docs : Prepare(d) \/ Withhold(d) \/ Authorize(d) \/ Send(d) \/ Acknowledge(d) \/ Refuse(d))
\* Every behaviour from the start.
Spec == Init /\ [][Next]_vars

\* Every variable keeps its shape.
TypeOK == /\ explicit \in BOOLEAN /\ initiallyPresent \in BOOLEAN /\ present \in BOOLEAN
          /\ owner \in {"new", "refused", "selected", "replicator"}
          /\ durable \subseteq Docs /\ grants \subseteq Docs /\ prepared \subseteq Docs /\ sent \subseteq Docs
          /\ withheld \subseteq prepared /\ unshared \subseteq Docs
          /\ acknowledged \subseteq sent /\ refused \subseteq sent /\ markers \subseteq Docs
          /\ retained \subseteq acknowledged
          /\ stable \in BOOLEAN /\ crossedFence \in BOOLEAN
          /\ result \in {"pending", "acknowledged", "retainedRetry", "failed"}
          /\ shareNamed \subseteq Docs

\* Promise: an explicit call that chose is the selection's.
INV_SelectedAdmitted == (owner # "new" /\ explicit) => owner = "selected"
\* Promise: only wanted documents are prepared.
INV_SelectionScoped == prepared \subseteq Wanted
\* Promise: a selection sends only under a committed grant. No operator
\* revocation happens inside this call; SelectedCarAuthority models it.
INV_GrantRequired == owner = "selected" => sent \subseteq durable
\* Promise: a replay never works past the removal of its replicator.
INV_ReplayFence == ~crossedFence
\* Promise: a selection registers no retry marker.
INV_SelectedHasNoMarker == owner = "selected" => markers = {}
\* Promise: "acknowledged" means every owed document was acknowledged under stable heads.
INV_CompletionTruth == result = "acknowledged" => ((Wanted \ Excused) \subseteq acknowledged /\ stable)
\* Promise: a successful call leaves the installed peer's recorded heads covering what it owed.
INV_RetainedHeads == (result = "acknowledged" /\ present) => (Wanted \ Excused) \subseteq retained
\* Promise: a retained retry belongs to an installed replicator that still has markers.
INV_RetryOwned == result = "retainedRetry" => (owner = "replicator" /\ present /\ markers # {})
\* Promise: no document is sent to a peer that holds no share on it.
INV_SentOnlyWithShare == sent \cap unshared = {}
\* Promise: an explicit selection that names a document the peer holds no
\* share on never succeeds.
INV_SelectedNeedsShare == (owner = "selected" /\ result = "acknowledged") => Wanted \cap unshared = {}
\* Promise: a failed selection's error names each document the share gate
\* withheld with the share refusal, and names no document the peer holds
\* share on that way.
INV_RefusalNamed ==
  /\ (owner = "selected" /\ result = "failed") => withheld \subseteq shareNamed
  /\ shareNamed \subseteq unshared
====
