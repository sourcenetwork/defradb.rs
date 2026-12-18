---- MODULE ViewLeafSetRetention ----
\* The story. A writer W keeps writing versions of one view group, one after
\* another, each on the one before. A maintainer M holds one of W's versions
\* as a head competing with its own, and to close the split M must list that
\* head as a parent of a new version. Listing it needs two things: M has
\* applied the source writes the head's leaves name, and some peer tells M
\* which writes those are (the leaf's set), since a leaf is only a hash. Only
\* W can tell it here.
\*
\* W keeps a leaf's set only while a member tree it keeps for the group has
\* that leaf: the trees of its head and of the head's parent ("Kept"), or,
\* under PreserveHistory, every tree. So W soon drops the sets of its older
\* versions. That is safe because W's later versions follow the older ones:
\* when one reaches M, it replaces the head M was waiting on, and M asks for
\* the later version's sets instead, which W still keeps. Once W stops
\* writing, M lists W's last version and the split closes.
\*
\* A node missing headers cannot tell that W's later version follows the head
\* it holds, so it keeps that head beside it. W has dropped its sets, so M can
\* never list it: the head is never served (a later version wins the head
\* choice), but the group stays counted in SplitGroups on M until a rebuild.
\* That is the accepted cost of the bound (MC_..._Red_MissingHeaders).
\*
\* Keeping the parent's sets is not what makes the split close: keeping only
\* the head's closes it too (Green_CurrentOnly), since every later version
\* replaces the head M waits on. The parent's sets come for free, as the
\* sweep keeps the parent's tree anyway, and spare M asks that would find
\* nothing while W is still writing.
\*
\* What must never happen: M lists a head whose writes it has not applied
\* (INV_ListedOnlyIfApplied), or a version that is no longer its head
\* (ListsHeldHead); W keeps more than two versions' sets without
\* PreserveHistory (INV_SetsBounded). What must happen: once W stops writing,
\* M ends up having listed the head it holds (PROP_SplitCloses).
\*
\* Abstractions. One group, one writer and one maintainer; a version is its
\* number on W's line, and its leaves' sets are named by that number. Applying
\* W's writes in order up to version v means M holds every block v's leaves
\* name. ViewLeafSet checks the reply's hash and the applied key; here every
\* reply is honest.
\*
\* Code it models (all planned, named by module path as no file exists yet):
\*   planned: db::view::group::leaf_sets (the d/vl/ sets, reclaimed with member trees)
\*   planned: db::view::sweep (member trees kept for heads and their parents)
\*   planned: db::view::group::admit admit_version (a later version replaces the head it follows)
\*   planned: p2p::message::view (ViewLeafSetRequest / ViewLeafSetReply)
EXTENDS Naturals, FiniteSets

CONSTANTS
  MaxV,           \* how many versions W writes at most
  Retention,      \* "Kept": a set lives while W keeps a tree with it (head or its parent) | "Current": only the head's | "History" (bug): every version W ever wrote
  Preserve,       \* TRUE: the view is PreserveHistory, so W keeps every tree
  MissingHeaders, \* TRUE: M cannot see that W's later version follows its head, and keeps the head
  CheckApplied,   \* TRUE: M lists a head only once it has applied its writes | FALSE (bug): without
  MatchHead       \* TRUE: M uses an answer only if it is for the head it holds now | FALSE (bug): any answer

\* The switches hold sensible values.
ASSUME MaxV \in Nat /\ MaxV >= 1
\* Retention is one of its two values, and the flags are booleans.
ASSUME Retention \in {"Kept", "Current", "History"} /\ Preserve \in BOOLEAN /\ MissingHeaders \in BOOLEAN
\* The two check switches are booleans too.
ASSUME CheckApplied \in BOOLEAN /\ MatchHead \in BOOLEAN

VARIABLES
  wv,      \* W's current version (its head)
  mh,      \* the version of W's that M holds as a competing head
  upTo,    \* M has applied W's source writes up to this version
  lv,      \* the version of W's that M last listed as a parent (0: none)
  reply    \* the version whose set W's answer carries, waiting for M's check (0: none)

\* Every variable, for stuttering and fairness.
vars == <<wv, mh, upTo, lv, reply>>

\* W keeps version v's sets: a version it wrote whose tree it still keeps.
Keeps(v) ==
  /\ v <= wv                                         \* W wrote it
  /\ \/ Preserve                                     \* PreserveHistory keeps every tree
     \/ Retention = "History"                        \* the bug: every version ever
     \/ Retention = "Kept" /\ v \in {wv, wv - 1}    \* the head and its parent
     \/ Retention = "Current" /\ v = wv              \* the head alone

\* Every variable holds a value of its kind.
TypeOK ==
  /\ wv \in 1..MaxV /\ mh \in 1..MaxV               \* versions on W's line
  /\ upTo \in 0..MaxV /\ lv \in 0..MaxV             \* counts and versions
  /\ reply \in 0..MaxV                              \* an answer or none

\* At the start W has written its first version, and M holds it as a head
\* beside its own, with none of W's writes applied and nothing listed.
Init == wv = 1 /\ mh = 1 /\ upTo = 0 /\ lv = 0 /\ reply = 0

\* W writes its next version, on its head.
Write ==
  /\ wv < MaxV                                       \* versions remain
  /\ wv' = wv + 1                                    \* the new version is W's head
  /\ UNCHANGED <<mh, upTo, lv, reply>>               \* M is not involved

\* One of W's later versions reaches M. It follows M's head, so it replaces
\* it, unless M is missing the headers that show that.
Deliver ==
  /\ ~MissingHeaders                                 \* M can see the later version follows its head
  /\ mh < wv                                         \* W has a later version
  /\ \E v \in (mh + 1)..wv : mh' = v                 \* any of them arrives, and replaces the head
  /\ UNCHANGED <<wv, upTo, lv, reply>>               \* nothing else

\* Source sync brings M W's next write, and M applies it.
Apply ==
  /\ upTo < wv                                       \* W has a write M lacks
  /\ upTo' = upTo + 1                                \* M applies it
  /\ UNCHANGED <<wv, mh, lv, reply>>                 \* nothing else

\* M asks W for the sets of the head it holds; W answers only if it keeps them.
Ask ==
  /\ lv # mh                                         \* M has not listed its head yet
  /\ reply = 0                                       \* no answer waiting
  /\ Keeps(mh)                                       \* W keeps them (else no answer; M asks again later)
  /\ reply' = mh                                     \* W answers with them
  /\ UNCHANGED <<wv, mh, upTo, lv>>                  \* nothing else

\* M checks the answer: if it is still for the head M holds, and M has applied
\* every write that head names, M lists the head. Either way the answer is used up.
Check ==
  /\ reply # 0                                       \* an answer is waiting
  /\ lv' = IF /\ MatchHead => reply = mh             \* the answer is for the head M holds
              /\ CheckApplied => reply <= upTo       \* and M has applied its writes
           THEN reply ELSE lv                         \* then list it; else nothing
  /\ reply' = 0                                      \* the answer is used up
  /\ UNCHANGED <<wv, mh, upTo>>                      \* nothing else

\* Every step the system can take.
Next == Write \/ Deliver \/ Apply \/ Ask \/ Check

\* Delivery, source sync and M's checks happen once possible; M keeps asking
\* (strongly fair: asked again and again while W keeps the sets at times).
\* W's writes are not forced, and stop at MaxV.
Fairness == WF_vars(Deliver) /\ WF_vars(Apply) /\ SF_vars(Ask) /\ WF_vars(Check)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* M never lists a head whose writes it has not applied.
INV_ListedOnlyIfApplied == lv <= upTo

\* Without PreserveHistory, W keeps the sets of at most two of the group's versions.
INV_SetsBounded == ~Preserve => Cardinality({v \in 1..MaxV : Keeps(v)}) <= 2

\* M lists only the head it holds at that moment, never one a later version replaced.
ListsHeldHead == [][lv' # lv => lv' = mh]_vars

\* Once W stops writing, M ends up having listed the head it holds: the split closes.
PROP_SplitCloses == <>[](lv = mh)
====
