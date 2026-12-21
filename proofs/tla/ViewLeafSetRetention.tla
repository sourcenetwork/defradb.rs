---- MODULE ViewLeafSetRetention ----
\* The story. A writer W keeps writing versions of one view group, one after
\* another, each on the one before. A maintainer M holds W's versions as heads
\* competing with its own, and to close the split M must list every one of
\* them as a parent of a new version. Listing a head needs two things: M has
\* applied the source writes the head's leaves name, and some peer tells M
\* which writes those are (the leaf's set), since a leaf is only a hash. Only
\* W can tell it here.
\*
\* W keeps a leaf's set only while a member tree it keeps for the group has
\* that leaf: the trees of its head and of the head's parent ("Kept"), or,
\* under PreserveHistory, every tree. Each write drops the sets of the version
\* that is now neither. That is safe because W's later versions follow the
\* older ones: when one reaches M, it replaces every head of W's it follows,
\* and M asks for the later version's sets instead, which W still keeps. Once
\* W stops writing, M can list W's last version and the split closes.
\*
\* A node missing headers cannot tell that W's later version follows the head
\* it holds, so the later version arrives and is kept beside the old head:
\* M now holds both. W has dropped the old head's sets, so M can never list
\* it, and the split never closes: the old head is never served (the later
\* version wins the head choice), but the group stays counted in SplitGroups
\* on M until a rebuild. That is the accepted cost of the bound
\* (Red_MissingHeaders). Under PreserveHistory W keeps every version's sets,
\* so M lists both heads and the split closes (Green_Preserve).
\*
\* Keeping the parent's sets is not what makes the split close: keeping only
\* the head's closes it too (Green_CurrentOnly), since every later version
\* replaces the heads M waits on. The parent's sets come for free, as the
\* sweep keeps the parent's tree anyway, and spare M asks that would find
\* nothing while W is still writing.
\*
\* What must never happen: M lists a head whose writes it has not applied
\* (INV_ListedOnlyIfApplied), or a version that is no longer its head
\* (ListsHeldHead); W keeps more than two versions' sets without
\* PreserveHistory (INV_SetsBounded). What must happen: once W stops writing,
\* M can list every head of W's it holds, so the split closes (PROP_SplitCloses).
\*
\* Abstractions. One group, one writer and one maintainer; a version is its
\* number on W's line, and its leaves' sets are named by that number. Applying
\* W's writes in order up to version v means M holds every block v's leaves
\* name. M's merge that lists its heads is one step at the end: here M marks
\* each head it may list ("ready"), and the split closes once every head it
\* holds is ready. ViewLeafSet checks the reply's hash and the applied key;
\* here every reply is honest.
\*
\* Code it models (all planned, named by module path as no file exists yet):
\*   planned: db::view::group::leaf_sets (the d/vl/ sets, reclaimed with member trees)
\*   planned: db::view::sweep (member trees kept for heads and their parents)
\*   planned: db::view::group::admit admit_version (a later version replaces the heads it follows)
\*   planned: p2p::message::view (ViewLeafSetRequest / ViewLeafSetReply)
EXTENDS Naturals, FiniteSets

CONSTANTS
  MaxV,           \* how many versions W writes at most
  Retention,      \* "Kept": a write keeps the sets of the head and its parent | "Current": only the head's | "History" (bug): it drops none
  Preserve,       \* TRUE: the view is PreserveHistory, so W keeps every tree
  MissingHeaders, \* TRUE: M cannot see that W's later version follows its head, and keeps both
  CheckApplied,   \* TRUE: M lists a head only once it has applied its writes | FALSE (bug): without
  MatchHead       \* TRUE: M uses an answer only if it is for a head it holds now | FALSE (bug): any answer

\* The number of versions is a positive whole number.
ASSUME MaxV \in Nat /\ MaxV >= 1
\* Retention is one of its three values, and the flags are booleans.
ASSUME Retention \in {"Kept", "Current", "History"} /\ Preserve \in BOOLEAN /\ MissingHeaders \in BOOLEAN
\* The two check switches are booleans too.
ASSUME CheckApplied \in BOOLEAN /\ MatchHead \in BOOLEAN

\* Every version W can write.
Versions == 1..MaxV

VARIABLES
  wv,      \* W's current version (its head)
  kept,    \* the versions whose sets W still keeps
  heads,   \* the versions of W's that M holds as heads competing with its own
  upTo,    \* M has applied W's source writes up to this version
  ready,   \* the heads M has learned the sets of and applied: it may list them
  reply    \* the version whose set W's answer carries, waiting for M's check (0: none)

\* Every variable, for stuttering and fairness.
vars == <<wv, kept, heads, upTo, ready, reply>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ wv \in Versions                                \* a version W wrote
  /\ kept \subseteq Versions                        \* versions with kept sets
  /\ heads \subseteq Versions /\ heads # {}         \* M holds at least one of W's versions
  /\ upTo \in 0..MaxV                               \* how far M has applied
  /\ ready \subseteq Versions                       \* versions M may list
  /\ reply \in 0..MaxV                              \* an answer or none

\* At the start W has written its first version and keeps its sets, and M
\* holds it as a head beside its own, with none of W's writes applied.
Init == wv = 1 /\ kept = {1} /\ heads = {1} /\ upTo = 0 /\ ready = {} /\ reply = 0

\* W writes its next version, on its head, and its sweep drops the sets of
\* every version whose tree it no longer keeps.
Write ==
  /\ wv < MaxV                                       \* versions remain
  /\ wv' = wv + 1                                    \* the new version is W's head
  /\ kept' = IF Preserve \/ Retention = "History"    \* every tree kept (or the bug)
               THEN kept \cup {wv + 1}               \* so nothing is dropped
             ELSE IF Retention = "Kept"              \* the head and its parent
               THEN {v \in kept \cup {wv + 1} : v >= wv} \* drop anything older
             ELSE {wv + 1}                           \* only the new head's
  /\ UNCHANGED <<heads, upTo, ready, reply>>         \* M is not involved

\* One of W's later versions reaches M. It follows every head of W's that M
\* holds, so it replaces them all; a node missing the headers that show that
\* keeps it beside them instead.
Deliver ==
  /\ \E v \in Versions :                             \* a version
       /\ v <= wv                                    \* that W has written
       /\ \A h \in heads : h < v                     \* and that is later than every head M holds
       /\ heads' = IF MissingHeaders                 \* M cannot see that it follows them
                     THEN heads \cup {v}             \* so it is kept beside them
                     ELSE {v}                        \* else it replaces them
  /\ ready' = ready \cap heads'                      \* only heads still held stay ready
  /\ UNCHANGED <<wv, kept, upTo, reply>>             \* nothing else

\* Source sync brings M W's next write, and M applies it.
Apply ==
  /\ upTo < wv                                       \* W has a write M lacks
  /\ upTo' = upTo + 1                                \* M applies it
  /\ UNCHANGED <<wv, kept, heads, ready, reply>>     \* nothing else

\* M asks W for the sets of head h; W answers only if it keeps them.
Ask(h) ==
  /\ h \in heads \ ready                             \* a head M cannot list yet
  /\ reply = 0                                       \* no answer waiting
  /\ h \in kept                                      \* W keeps them (else no answer; M asks again later)
  /\ reply' = h                                      \* W answers with them
  /\ UNCHANGED <<wv, kept, heads, upTo, ready>>      \* nothing else

\* M checks the answer: if it is still for a head M holds, and M has applied
\* every write that head names, M may list it. Either way the answer is used up.
Check ==
  /\ reply # 0                                       \* an answer is waiting
  /\ ready' = IF /\ MatchHead => reply \in heads     \* the answer is for a head M holds
                 /\ CheckApplied => reply <= upTo    \* and M has applied its writes
              THEN ready \cup {reply} ELSE ready     \* then M may list it; else nothing
  /\ reply' = 0                                      \* the answer is used up
  /\ UNCHANGED <<wv, kept, heads, upTo>>             \* nothing else

\* Every step the system can take.
Next == Write \/ Deliver \/ Apply \/ (\E h \in Versions : Ask(h)) \/ Check

\* Delivery, source sync and M's checks happen once possible; M keeps asking
\* about each head (strongly fair: asked again and again while W keeps the
\* sets at times). W's writes are not forced, and stop at MaxV.
Fairness == /\ WF_vars(Deliver) /\ WF_vars(Apply) /\ WF_vars(Check)
            /\ \A h \in Versions : SF_vars(Ask(h))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* M never may list a head whose writes it has not applied.
INV_ListedOnlyIfApplied == \A h \in ready : h <= upTo

\* Without PreserveHistory, W keeps the sets of at most two of the group's versions.
INV_SetsBounded == ~Preserve => Cardinality(kept) <= 2

\* M only ever comes to list a head it holds at that moment, never one a later version replaced.
ListsHeldHead == [][\A h \in ready' \ ready : h \in heads]_vars

\* Once W stops writing, M can list every head of W's it holds: the split closes.
PROP_SplitCloses == <>[](heads \subseteq ready)
====
