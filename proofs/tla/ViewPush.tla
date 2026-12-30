---- MODULE ViewPush ----
\* THE STORY. A pusher node keeps one group of a view and writes a new
\* version of it now and then: a group header plus the view items its output
\* count names. At each version's commit it pushes the version as a ViewPush
\* (direct to replicators and broadcast on view/v1/{collection_id}). A
\* version whose items fit the inline budget travels whole; a larger one
\* travels as its header only (deferred = TRUE).
\*
\* The receiver admits a version (compares it with the group's heads and
\* writes the head key) only once the header and every item its output count
\* names are local. An inline push brings them together and is admitted at
\* once. A deferred push is staged: the header is stored with a d/vt/ marker
\* beside it and not admitted, and the receiver fetches the items by position
\* from the pusher with ViewGroupRequest, one page at a time, recording each
\* stored item under the marker (d/vt/[view]/[header CID]/[output index]).
\*
\* A version is compared with the group's heads by walking its history, so
\* the receiver needs the headers between them. A whole push whose history is
\* local is admitted at once. One whose history is missing is staged with all
\* of its items, and the receiver asks the pusher and then its other peers
\* for the headers in the background; once they came, or every peer was
\* asked, it is admitted. So no push waits for a peer before it is answered.
\*
\* The receiver answers a push "taken" only when the version is saved:
\* admitted or staged. Saving can fail (the store fails, or a policy lands
\* after the push was judged): then the push gets no such answer, because a
\* sender that hears "taken" never sends that version again.
\*
\* The pusher answers a group fetch from its position keys, which hold its
\* CURRENT head of the group, and names that head's header. If the pusher
\* has moved on (it now serves another version), the answer's items are not
\* the pushed version's. The receiver then stages the served version instead,
\* fetches that one, and drops the pushed version: its pusher has answered
\* that it no longer serves it, and here no other peer does (ViewPull has
\* several). Nothing is dropped by a clock.
\*
\* A version can be invalid at the pusher: one of its items is not what the
\* format allows. The receiver checks every block before storing it. A whole
\* push with an invalid block is refused, and nothing of it is stored; an
\* invalid page means the pusher cannot supply the version, so it is dropped.
\*
\* The view can stop being eligible for sync on the pusher (a policy added
\* to a source collection): from then on it sends no push and answers a group
\* fetch with a reply saying it does not serve the group (header null). The
\* receiver treats that as the pusher not serving the version, and, as no
\* other peer serves it here, drops it.
\*
\* Pushes can be lost (a broadcast is fire-and-forget); a fetch page can fail
\* and is retried at the edge, which here is simply a page step not taken yet.
\*
\* WHAT MUST NEVER HAPPEN.
\*   - a version is admitted without all of its own items local, in
\*     particular from another version's items (INV_OwnItems);
\*   - an item of a version not admitted is stored without being recorded
\*     under its own version's marker, so reclaim could never find it
\*     (INV_ItemsAccounted);
\*   - a stored header is neither admitted nor staged (INV_HeaderStaged);
\*   - an invalid item is stored (INV_OnlyValid);
\*   - a push is answered "taken" and its version was not saved
\*     (INV_TakenIsSaved);
\*   - a version whose history is missing is admitted before the peers were
\*     asked for it (INV_HistoryAsked);
\*   - a pusher on which the view is not eligible for sync pushes a version
\*     (PushOnlyEligible).
\* WHAT MUST HAPPEN. Once a version is staged it is eventually admitted or
\* dropped, never staged for good (PROP_StagedResolves), as long as fetch
\* pages eventually get through (fairness: eventual connectivity).
\*
\* RUST CORRESPONDENCE. The push is
\* crates/database/p2p/src/message/view_push.rs ViewPush, built by
\* ViewPush::of_version (inline within VIEW_PUSH_INLINE_BUDGET, else its
\* header alone) and following PushLogRequest in
\* crates/database/p2p/src/message/pushlog.rs. Commit is a build page's
\* commit in crates/database/db/src/view/paged.rs fill_groups, whose commit
\* callback hands the versions it wrote to crates/database/db/src/view/push.rs
\* DB::queue_view_versions and on to
\* crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::send,
\* which checks the view is still eligible (DB::view_versions_send, Leave's
\* send check: an ineligible view sends nothing), then pushes to
\* replicators and broadcasts on the view's topic. Arrive is
\* crates/surfaces/p2p-adapter/src/view_push/receiver.rs
\* ViewPushReceiver::receive, judged by DB::view_push_arrival, with every
\* block checked before anything is stored by
\* crates/database/views/src/sync/pushed.rs check_pushed, and taken by
\* crates/surfaces/p2p-adapter/src/view_push/intake.rs PushIntake::take: an
\* inline version goes to crates/database/db/src/view/staging.rs
\* DB::take_pushed_version, which admits it when its history is local, by
\* crates/database/views/src/sync/admit.rs admit_versions, which also deletes
\* any marker it had and its records (unstage), and otherwise stages it with its items; a
\* deferred one is staged by crates/database/views/src/sync/staging.rs
\* stage_version (the d/vt/ marker, keys/view/staging.rs ViewStagingKey).
\* Page is PushIntake::round: the ViewGroupRequest of
\* crates/surfaces/p2p-adapter/src/view_push/group.rs fetch_page, answered
\* by crates/database/views/src/sync/group_page.rs group_page, each page
\* checked by check_staged_page, stored and recorded by record_staged_items
\* under a validated read of the marker; its moved-on answer is
\* PushIntake::take_served, its not-served and invalid answers end in
\* begin_drop and drop_page (ViewStagedDrop). Admit is PushIntake::fetch_step,
\* which admits only a version that Staged::is_whole, all items recorded,
\* through admit_staged. History is
\* PushIntake::ancestors, which asks the pusher first and then every other
\* connected peer. ArriveUnsaved is ViewPushReceiver::receive ending without
\* a "taken" answer when PushIntake::take saved nothing.

\* Integers for positions and counts, FiniteSets for set sizes.
EXTENDS Integers, FiniteSets

\* How many versions the pusher writes at most (versions are 1..MaxV, in order).
CONSTANTS MaxV
\* The inline budget, in items: a version with more items is deferred.
CONSTANTS Budget
\* The bug switches. GREEN sets each to its correct value; each RED breaks one.
\* MovedOn: what a fetch does when the pusher serves another version:
\*   "Take"   (the design) stage the served version and fetch it instead;
\*   "Borrow" (RED) record the served version's items as the pushed one's;
\*   "Retry"  (RED) keep asking for the pushed version forever.
CONSTANTS MovedOn
\* AdmitWhenLocal: admission checks that every item its count names is local.
CONSTANTS AdmitWhenLocal
\* RecordPages: each fetched item is recorded under its version's marker.
CONSTANTS RecordPages
\* BadVs: the versions that are invalid at the pusher (one item is invalid).
CONSTANTS BadVs
\* OnBad: what the receiver does with an invalid item: "Drop" (the design)
\* refuses it and gives the version up; "Retry" (RED) refuses it and asks for
\* it again; "Store" (RED) does not check, and stores it.
CONSTANTS OnBad
\* DropMovedOn: a version its pusher no longer serves is dropped (RED: kept).
CONSTANTS DropMovedOn
\* OnIneligible: how a pusher on which the view is no longer eligible answers
\* a group fetch: "Refuse" (the design) with a reply saying it does not serve
\* the group, so the receiver drops the version; "Silent" (RED) with no reply,
\* so the receiver's fetch times out and is retried at the edge for good.
CONSTANTS OnIneligible
\* PushCheck: TRUE (the design) pushes a commit only while the view is eligible
\* on the pusher; FALSE (RED) pushes every commit, eligible or not.
CONSTANTS PushCheck

\* Gaps: the versions whose history the receiver lacks when they arrive.
CONSTANTS Gaps
\* CanFail: whether saving a pushed version can fail.
CONSTANTS CanFail
\* TakenOnlySaved: TRUE (the design) answers "taken" only for a version that
\* was saved; FALSE (RED) answers it whatever became of the version.
CONSTANTS TakenOnlySaved
\* AskHistory: TRUE (the design) admits a version whose history is missing
\* only after the peers were asked for it; FALSE (RED) admits it right away.
CONSTANTS AskHistory

\* The switches hold sensible values.
ASSUME /\ MovedOn \in {"Take", "Borrow", "Retry"}
       /\ AdmitWhenLocal \in BOOLEAN /\ RecordPages \in BOOLEAN
       /\ MaxV \in Nat /\ Budget \in Nat
       /\ OnBad \in {"Drop", "Retry", "Store"} /\ DropMovedOn \in BOOLEAN
       /\ OnIneligible \in {"Refuse", "Silent"}
       /\ PushCheck \in BOOLEAN
       /\ Gaps \subseteq 1..MaxV
       /\ {CanFail, TakenOnlySaved, AskHistory} \subseteq BOOLEAN

\* The versions the pusher can write.
Versions == 1..MaxV
\* How many items version v has: odd versions 2, even ones 1, so with a budget
\* of 1 odd versions are deferred and even ones travel inline.
Count(v) == IF v % 2 = 1 THEN 2 ELSE 1
\* The output positions any version can have.
Positions == 1..2
\* True when version v's items fit in the push.
Inline(v) == Count(v) <= Budget
\* The receiver would find version v's items invalid.
Refused(v) == v \in BadVs /\ OnBad # "Store"

VARIABLES
  served,    \* the version the pusher currently serves for the group (0: none yet)
  net,       \* the versions whose push is on its way to the receiver
  hdrs,      \* the headers the receiver has stored
  items,     \* the items the receiver has stored, each <<its own version, its position>>
  staged,    \* the versions with a d/vt/ marker: stored, not admitted
  recorded,  \* recorded[v]: the positions recorded under v's marker
  fetching,  \* fetching[v]: the next position to fetch for v (0: no fetch running)
  admitted,  \* the versions the receiver has admitted
  eligible,  \* the view is eligible for sync on the pusher
  asked,     \* the versions whose missing history the peers were asked for
  taken,     \* ghost: the versions whose push was answered "taken"
  saved      \* ghost: the versions that were ever staged or admitted

\* Every variable, for stuttering and fairness.
vars == <<served, net, hdrs, items, staged, recorded, fetching, admitted, eligible, asked, taken, saved>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ served \in 0..MaxV                                    \* a version or none
  /\ net \subseteq Versions                                \* pushes in flight
  /\ hdrs \subseteq Versions                               \* headers stored
  /\ items \subseteq (Versions \X Positions)               \* items stored
  /\ staged \subseteq Versions                             \* markers
  /\ recorded \in [Versions -> SUBSET Positions]           \* marker item records
  /\ fetching \in [Versions -> 0..2]                       \* fetch cursors
  /\ admitted \subseteq Versions                           \* admitted versions
  /\ eligible \in BOOLEAN                                  \* eligible or not
  /\ asked \subseteq Gaps                                  \* asked only where history is missing
  /\ taken \subseteq Versions                              \* pushes answered
  /\ saved \subseteq Versions                              \* versions once kept

\* At the start the pusher has written nothing and the receiver holds nothing.
Init ==
  /\ served = 0                              \* no version yet
  /\ net = {}                                \* no push in flight
  /\ hdrs = {}                               \* no header stored
  /\ items = {}                              \* no item stored
  /\ staged = {}                             \* no marker
  /\ recorded = [v \in Versions |-> {}]      \* nothing recorded
  /\ fetching = [v \in Versions |-> 0]       \* no fetch running
  /\ admitted = {}                           \* nothing admitted
  /\ eligible = TRUE                         \* the view starts eligible
  /\ asked = {}                              \* nobody was asked
  /\ taken = {}                              \* nothing was answered
  /\ saved = {}                              \* nothing was ever kept

\* The pusher commits its next version, which becomes the one it serves, and
\* pushes it at the commit while the view is eligible there.
Commit ==
  /\ served < MaxV                                         \* versions remain
  /\ served' = served + 1                                  \* the new version is served
  /\ net' = IF eligible \/ ~PushCheck                     \* eligible (the bug: whatever)
             THEN net \cup {served + 1} ELSE net            \* so it is pushed; else not
  /\ UNCHANGED <<hdrs, items, staged, recorded, fetching, admitted, eligible, asked, taken, saved>> \* receiver untouched

\* The view stops being eligible for sync on the pusher, for good here.
Leave ==
  /\ eligible                                              \* it was eligible
  /\ eligible' = FALSE                                     \* and is not any more
  /\ UNCHANGED <<served, net, hdrs, items, staged, recorded, fetching, admitted, asked, taken, saved>> \* nothing else

\* A push is lost on the way (a dropped broadcast).
Lose(v) ==
  /\ v \in net                                             \* it was in flight
  /\ net' = net \ {v}                                      \* and is gone
  /\ UNCHANGED <<served, hdrs, items, staged, recorded, fetching, admitted, eligible, asked, taken, saved>> \* nothing else

\* A push of version v reaches the receiver.
\*  - v already admitted: acknowledged as taken, nothing changes;
\*  - inline with an invalid item: refused, and nothing of it is stored;
\*  - inline with its history local: header and items stored and v admitted
\*    in one transaction, which also deletes any marker range v had;
\*  - inline with its history missing: header and items stored under its
\*    marker in one transaction, every item recorded, so no page is fetched;
\*  - deferred: the header is stored with its marker (the marker before
\*    anything it must account for) and a fetch starts, unless one runs.
Arrive(v) ==
  /\ v \in net                                             \* the push is in flight
  /\ net' = net \ {v}                                      \* it is delivered
  /\ IF v \in admitted
       THEN UNCHANGED <<hdrs, items, staged, recorded, fetching, admitted>> \* already held
     ELSE IF Inline(v) /\ Refused(v)
       THEN UNCHANGED <<hdrs, items, staged, recorded, fetching, admitted>> \* refused whole (ViewBlockInvalid)
     ELSE IF Inline(v) /\ v \in Gaps \ asked /\ AskHistory
       THEN /\ hdrs' = hdrs \cup {v}                                    \* header stored
            /\ items' = items \cup {<<v, i>> : i \in 1..Count(v)}       \* its own items stored
            /\ staged' = staged \cup {v}                                \* with a marker
            /\ recorded' = [recorded EXCEPT ![v] = 1..Count(v)]         \* every item recorded
            /\ fetching' = [fetching EXCEPT ![v] = 0]                   \* no page to fetch
            /\ UNCHANGED admitted                                       \* nothing admitted yet
     ELSE IF Inline(v)
       THEN /\ hdrs' = hdrs \cup {v}                                    \* header stored
            /\ items' = items \cup {<<v, i>> : i \in 1..Count(v)}       \* its own items stored
            /\ admitted' = admitted \cup {v}                            \* admitted at once
            /\ staged' = staged \ {v}                                   \* any marker deleted
            /\ recorded' = [recorded EXCEPT ![v] = {}]                  \* with its item records
            /\ fetching' = [fetching EXCEPT ![v] = 0]                   \* no fetch needed
       ELSE /\ hdrs' = hdrs \cup {v}                                    \* header stored
            /\ staged' = staged \cup {v}                                \* with a marker
            /\ fetching' = [fetching EXCEPT ![v] = IF @ = 0 THEN 1 ELSE @] \* fetch from position 1
            /\ UNCHANGED <<items, recorded, admitted>>                  \* nothing admitted
  /\ taken' = IF Inline(v) /\ Refused(v) /\ v \notin admitted
               THEN taken ELSE taken \cup {v}               \* refused, or answered "taken"
  /\ saved' = saved \cup staged' \cup admitted'            \* what was kept is noted
  /\ UNCHANGED <<served, eligible, asked>>                 \* the pusher is not involved

\* A push of version v reaches the receiver, which cannot save it. It gets no
\* "taken" answer (RED: it does).
ArriveUnsaved(v) ==
  /\ CanFail /\ v \in net /\ v \notin admitted            \* a push that had to be saved
  /\ net' = net \ {v}                                      \* it is delivered
  /\ taken' = IF TakenOnlySaved THEN taken ELSE taken \cup {v} \* the answer, or the bug
  /\ UNCHANGED <<served, hdrs, items, staged, recorded, fetching, admitted, eligible, asked, saved>> \* nothing kept

\* The receiver asked the pusher and then its other peers for the history
\* staged version v lacks: the headers came, or every peer was asked.
History(v) ==
  /\ v \in staged /\ v \in Gaps \ asked                   \* v waits for its history
  /\ recorded[v] = 1..Count(v)                             \* and is whole otherwise
  /\ asked' = asked \cup {v}                               \* the peers were asked
  /\ UNCHANGED <<served, net, hdrs, items, staged, recorded, fetching, admitted, eligible, taken, saved>> \* nothing else

\* One page (one position here) of the fetch for staged version v. The
\* pusher answers with the header it serves now, s, and s's item there.
Page(v) ==
  /\ fetching[v] > 0                                       \* a fetch for v is running
  /\ v \notin admitted                                     \* and still needed
  /\ LET p == fetching[v]                                  \* the position asked for
         s == served                                       \* the header the pusher serves
         nextPos == IF p < Count(v) THEN p + 1 ELSE 0      \* v's next position, or done
     IN IF ~eligible
          \* The pusher answers that it does not serve the group: v is given up
          \* as unserved (RED "Silent": no answer, no step, retried for good).
          THEN /\ OnIneligible = "Refuse"                                  \* RED "Silent": no step
               /\ items' = {it \in items : it[1] # v}                       \* its items
               /\ recorded' = [recorded EXCEPT ![v] = {}]                   \* their records
               /\ hdrs' = hdrs \ {v}                                        \* its header
               /\ staged' = staged \ {v}                                    \* its marker
               /\ fetching' = [fetching EXCEPT ![v] = 0]                    \* no fetch left
        ELSE IF s = v /\ Refused(v)
          \* The page is invalid: v is given up, its blocks and marker dropped.
          THEN /\ OnBad = "Drop"                                            \* RED "Retry": no step
               /\ items' = {it \in items : it[1] # v}                       \* its items
               /\ recorded' = [recorded EXCEPT ![v] = {}]                   \* their records
               /\ hdrs' = hdrs \ {v}                                        \* its header
               /\ staged' = staged \ {v}                                    \* its marker
               /\ fetching' = [fetching EXCEPT ![v] = 0]                    \* no fetch left
        ELSE IF s = v
          \* The pusher still serves v: store the item and record it under v.
          THEN /\ items' = items \cup {<<v, p>>}                            \* v's own item
               /\ recorded' = IF RecordPages                                \* recorded, with the guard
                                THEN [recorded EXCEPT ![v] = @ \cup {p}]
                                ELSE recorded                               \* RED: not recorded
               /\ fetching' = [fetching EXCEPT ![v] = nextPos]              \* on to the next page
               /\ UNCHANGED <<hdrs, staged>>                                \* no new header
        ELSE IF MovedOn = "Take"
          \* The group moved on: v's fetch ends and v is dropped (RED: kept),
          \* and the served version s is staged and fetched instead.
          THEN /\ fetching' = [fetching EXCEPT ![v] = 0,                    \* v's fetch ends
                                 ![s] = IF s \in admitted \/ @ > 0 THEN @ ELSE 1] \* s's starts
               /\ LET gone == IF DropMovedOn THEN {v} ELSE {}               \* v, with the guard
                      new == IF s \in admitted THEN {} ELSE {s}             \* s, unless held
                  IN /\ hdrs' = (hdrs \ gone) \cup new                      \* s's header stored
                     /\ staged' = (staged \ gone) \cup new                  \* with its marker
                     /\ items' = {it \in items : it[1] \notin gone}         \* v's items dropped
                     /\ recorded' = [w \in Versions |->                     \* with their records
                                       IF w \in gone THEN {} ELSE recorded[w]]
        ELSE IF MovedOn = "Borrow"
          \* RED: the served version's item is stored and counted as v's.
          THEN /\ items' = IF p <= Count(s) THEN items \cup {<<s, p>>} ELSE items \* s's item
               /\ recorded' = [recorded EXCEPT ![v] = @ \cup {p}]           \* recorded as v's
               /\ fetching' = [fetching EXCEPT ![v] = nextPos]              \* on to the next page
               /\ UNCHANGED <<hdrs, staged>>                                \* no new header
          \* RED "Retry": the mismatching answer is dropped and v asked for
          \* again; nothing ever changes, so this is no step at all.
          ELSE FALSE
  /\ saved' = saved \cup staged'                           \* a version staged instead is noted
  /\ UNCHANGED <<served, net, admitted, eligible, asked, taken>> \* the pusher and the heads stay

\* Staged version v is admitted: with the guard, only once every position its
\* output count names is recorded under its marker. Its blocks are stored
\* already, so admitting it writes no item. Its marker and item records then
\* go: at once when they are few, else a page at a time, as a drop's do.
\* ViewStagedDrop models those pages; here they are one step.
Admit(v) ==
  /\ v \in staged                                          \* v is staged
  /\ v \in hdrs                                            \* its header is local
  /\ v \notin admitted                                     \* not admitted yet
  /\ AdmitWhenLocal => recorded[v] = 1..Count(v)           \* every item recorded (the guard)
  /\ (AskHistory /\ v \in Gaps) => v \in asked             \* the peers were asked for its history
  /\ admitted' = admitted \cup {v}                         \* admitted
  /\ staged' = staged \ {v}                                \* marker deleted
  /\ recorded' = [recorded EXCEPT ![v] = {}]               \* with its item records
  /\ fetching' = [fetching EXCEPT ![v] = 0]                \* no fetch left
  /\ UNCHANGED <<served, net, hdrs, items, eligible, asked, taken, saved>> \* nothing else

\* Every step the system can take.
Next ==
  \/ Commit                                                \* the pusher writes a version
  \/ Leave                                                 \* the view stops being eligible there
  \/ \E v \in Versions : \/ Lose(v) \/ Arrive(v) \/ ArriveUnsaved(v) \* a push ends
                         \/ Page(v) \/ History(v) \/ Admit(v) \* the fetch goes on

\* Fetch pages and history requests eventually get through and a complete version is admitted.
\* The pusher need not keep writing and pushes may all be lost.
Fairness == \A v \in Versions : WF_vars(Page(v)) /\ WF_vars(History(v)) /\ WF_vars(Admit(v))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* A version is admitted only with every one of its OWN items local.
INV_OwnItems ==
  \A v \in admitted : \A i \in 1..Count(v) : <<v, i>> \in items

\* Every stored item of a version not admitted is recorded under that
\* version's own marker, so reclaim can find and drop it.
INV_ItemsAccounted ==
  \A it \in items : it[1] \in admitted \/ (it[1] \in staged /\ it[2] \in recorded[it[1]])

\* A stored header is admitted or staged; nothing is stored unaccounted.
INV_HeaderStaged == \A v \in hdrs : v \in admitted \/ v \in staged

\* No item of an invalid version is ever stored.
INV_OnlyValid == \A it \in items : it[1] \notin BadVs

\* A push answered "taken" had its version saved: staged or admitted.
INV_TakenIsSaved == taken \subseteq saved

\* A version whose history was missing is admitted only once the peers were
\* asked for it.
INV_HistoryAsked == \A v \in admitted \cap Gaps : v \in asked

\* A pusher on which the view is not eligible for sync never pushes: every
\* push put on the network starts while the view is eligible there.
PushOnlyEligible == [][(net' \ net # {}) => eligible]_vars

\* A staged version does not stay staged: it is admitted, or dropped.
PROP_StagedResolves ==
  \A v \in Versions : (v \in staged) ~> (v \notin staged)
====
