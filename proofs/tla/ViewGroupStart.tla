---- MODULE ViewGroupStart ----
\* The story. A view's group of a `groupBy` query, or of a lens that declares
\* `Fn`, can have members before it has any output. Until it has one, the node
\* keeps a member list for it (`d/vm/`), one key per member. The transaction
\* that writes the group's first version reads that list, builds the group's
\* first member tree from it, and deletes the list's keys: from then on the
\* member tree is the record of who is in the group. That handover is the
\* switch this model checks.
\*
\* Who acts:
\*   - source writes, which change one document and leave a maintenance note
\*     for it in the same transaction;
\*   - the drain, which takes some notes and re-runs the group for the
\*     documents they name, one drain at a time (a group's drains run on one
\*     worker), reading the documents at its snapshot without validation;
\*   - a rebuild, which starts a fresh generation of the view's state and
\*     must re-run every document into it;
\*   - a rebuild page, which runs beside the drain, takes no notes, re-runs
\*     the group for some documents, and validates its source reads: the
\*     documents it re-runs and every member it reads to compute the output.
\*
\* What can happen: a rebuild page records a member in the list while the
\* drain, from an older snapshot, writes the group's first version; a rebuild
\* page and a drain each see one member of a group that needs two, each
\* decides the group has no output yet, and each records its member, so the
\* group ends with both members and no output, with no note left to re-run
\* it, since a rebuild leaves none for the documents it records.
\*
\* What must never happen: once nothing is owed and nothing runs, the group's
\* record of its members differs from the documents: a member missing from
\* the first version's tree, or a list key left beside it for a member the
\* tree lacks.
\*
\* The rule this model checks (#3647, Local group state, the member list):
\*   every task on a group without a version reads the member list with a
\*   validated scan of the group's `d/vm/` range, whether it writes the
\*   first version or decides there is no output yet, so a member recorded
\*   after its snapshot aborts it, and it runs again.
\*
\* Two guards it rests on are checked too: every task validates its read of
\* the group's head key and tree, and a rebuild page validates its source
\* reads (Red_HeadUnvalidated, Red_PageBlind).
\*
\* Abstractions. One group; each document is in it and counts toward the
\* group's output ("out"), in it without counting ("in"), or not in it
\* ("none"). The group has output once Need of its members count, as a lens
\* that outputs an author only once the author has two books. One generation
\* of the view's state: the one a rebuild builds, which drains also write.
\* Versions carry only their members.
\*
\* Code it models (planned, named by module path as no file exists yet):
\*   planned: db::view::group::first_version (reads d/vm/, writes the first
\*            member tree and h/vh/, deletes the list)
\*   planned: db::view::group::member_list (blind puts and deletes on d/vm/)
\*   crates/database/db/src/owed/page.rs run_page (the drain's pages)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Docs,           \* the source documents
  MaxWrites,      \* how many source writes may happen
  Need,           \* how many counting members give the group an output
  ListCheck,      \* which tasks without a version validate the list: "all" (the fix),
                  \* "writer" (only the one writing the first version) or "none"
  HeadValidated,  \* TRUE: a task validates its read of the head key and tree (the fix)
  PageValidatesSources, \* TRUE: a rebuild page validates its source reads (the fix)
  Rebuilds        \* TRUE: a rebuild can start a fresh generation

\* The constants are of the right kinds.
ASSUME /\ {HeadValidated, PageValidatesSources} \subseteq BOOLEAN
       /\ Rebuilds \in BOOLEAN
       /\ MaxWrites \in Nat /\ Need \in Nat \ {0}
       /\ ListCheck \in {"all", "writer", "none"}

\* Where a document stands: in the group counting toward its output, in it without, or out of it.
States == {"out", "in", "none"}

VARIABLES
  src,     \* src[d]: where document d stands now
  writes,  \* how many source writes happened
  notes,   \* the maintenance notes owed: records [id, d]
  list,    \* the member list's keys: the documents it names
  hasHead, \* whether the group has a version (its head key is set)
  tree,    \* the members the head's member tree names
  drain,   \* the running drain task, or off
  page,    \* the running rebuild page, or off
  rebuilt, \* whether a rebuild has started
  left     \* the documents the rebuild has still to re-run

\* Every variable, for stuttering steps.
vars == <<src, writes, notes, list, hasHead, tree, drain, page, rebuilt, left>>

\* A task that is not running.
Off == [on |-> FALSE]

\* The documents that are members now.
Members == {d \in Docs : src[d] # "none"}

\* Whether members S, standing as f says, give the group an output.
HasOutput(S, f) == Cardinality({d \in S : f[d] = "out"}) >= Need

\* A task's shape: the notes it took, the documents it re-runs, what it read.
TaskRec == [on : {TRUE}, T : SUBSET [id : 1..MaxWrites, d : Docs], E : SUBSET Docs,
            sSrc : [Docs -> States], sList : SUBSET Docs, sHas : BOOLEAN, sTree : SUBSET Docs]

\* Every variable holds a value of its kind.
TypeOK ==
  /\ src \in [Docs -> States]
  /\ writes \in 0..MaxWrites
  /\ notes \subseteq [id : 1..MaxWrites, d : Docs]
  /\ list \subseteq Docs
  /\ hasHead \in BOOLEAN
  /\ tree \subseteq Docs
  /\ drain \in TaskRec \cup {Off}
  /\ page \in TaskRec \cup {Off}
  /\ rebuilt \in BOOLEAN
  /\ left \subseteq Docs

\* At the start: no document is in the group, nothing is owed or recorded.
Init ==
  /\ src = [d \in Docs |-> "none"]
  /\ writes = 0
  /\ notes = {}
  /\ list = {}
  /\ hasHead = FALSE
  /\ tree = {}
  /\ drain = Off
  /\ page = Off
  /\ rebuilt = FALSE
  /\ left = {}

\* ---- Source writes ----

\* Document d moves to standing x; the note lands in the write's own transaction.
Write(d, x) ==
  /\ writes < MaxWrites                         \* within the bound
  /\ x # src[d]                                 \* a write that changes something
  /\ src' = [src EXCEPT ![d] = x]               \* the document changes
  /\ writes' = writes + 1                       \* one more write
  /\ notes' = notes \cup {[id |-> writes + 1, d |-> d]}   \* and its note
  /\ UNCHANGED <<list, hasHead, tree, drain, page, rebuilt, left>>

\* ---- Tasks ----

\* A task that has read its snapshot: the notes T it took, the documents E it
\* re-runs, and the state it read.
Snap(T, E) == [on |-> TRUE, T |-> T, E |-> E, sSrc |-> src, sList |-> list,
               sHas |-> hasHead, sTree |-> tree]

\* The drain takes some of the notes (a page) and re-runs their documents.
DrainStart ==
  /\ ~drain.on                                  \* one drain at a time
  /\ \E T \in SUBSET notes :                    \* any non-empty set of notes
       /\ T # {}
       /\ drain' = Snap(T, {n.d : n \in T})     \* re-run the documents they name
  /\ UNCHANGED <<src, writes, notes, list, hasHead, tree, page, rebuilt, left>>

\* A rebuild starts a fresh generation: no list, no version, every document
\* still to re-run. It writes the generation key a running task reads with a
\* validated get, so a task already running aborts; here it starts only
\* while none runs. Its pages leave no notes for what they record.
RebuildStart ==
  /\ Rebuilds /\ ~rebuilt                        \* one rebuild, when allowed
  /\ ~drain.on /\ ~page.on                       \* no task runs across it
  /\ rebuilt' = TRUE                             \* it has started
  /\ left' = Docs                                \* every document is still to re-run
  /\ list' = {} /\ hasHead' = FALSE /\ tree' = {}   \* the fresh generation is empty
  /\ UNCHANGED <<src, writes, notes, drain, page>>

\* A rebuild page takes no notes and re-runs some documents.
PageStart ==
  /\ ~page.on                                   \* one page at a time
  /\ \E E \in SUBSET Docs :                     \* any non-empty set of documents
       /\ E # {}
       /\ page' = Snap({}, E)
  /\ UNCHANGED <<src, writes, notes, list, hasHead, tree, drain, rebuilt, left>>

\* The members a task starts from: the tree once the group has a version,
\* the list before.
Base(t) == IF t.sHas THEN t.sTree ELSE t.sList

\* The members after the task: its documents re-run at its snapshot, the
\* others as recorded.
NewMem(t) == (Base(t) \ t.E) \cup {d \in t.E : t.sSrc[d] # "none"}

\* Whether the group has output after the task, at its snapshot.
Output(t) == HasOutput(NewMem(t), t.sSrc)

\* Whether the task's read of the list is validated: only while the group
\* has no version, which is when a task reads it, and as ListCheck says,
\* the fix being every such task.
ReadsList(t) ==
  /\ ~t.sHas
  /\ ListCheck = "all" \/ (ListCheck = "writer" /\ Output(t))

\* The commit's validation, each part with its switch: the head key and the
\* tree it names; the list, when the task validates its read of it; a
\* rebuild page's source reads, of the documents it re-runs and the members
\* it computes the output from, as #3647 says.
Valid(t, isPage) ==
  /\ HeadValidated => (hasHead = t.sHas /\ tree = t.sTree)
  /\ ReadsList(t) => list = t.sList
  /\ (isPage /\ PageValidatesSources) => \A d \in t.E \cup NewMem(t) : src[d] = t.sSrc[d]

\* The effect of a task that commits, on the list, the head and the tree.
Effect(t) ==
  IF t.sHas
    \* The group has a version: write the next one.
    THEN /\ tree' = NewMem(t)
         /\ UNCHANGED <<hasHead, list>>
  ELSE IF Output(t)
    \* Its first output: the first version from the list read, whose keys go.
    THEN /\ hasHead' = TRUE
         /\ tree' = NewMem(t)
         /\ list' = list \ t.sList
  \* Still no output: blind puts and deletes for the documents re-run.
  ELSE /\ list' = (list \ t.E) \cup (NewMem(t) \cap t.E)
       /\ UNCHANGED <<hasHead, tree>>

\* The drain commits, or loses its conflict and stops; its notes stay owed,
\* so a later drain runs them again.
DrainEnd ==
  /\ drain.on
  /\ IF Valid(drain, FALSE)
       THEN /\ Effect(drain)
            /\ notes' = notes \ drain.T          \* its notes are drained
       ELSE UNCHANGED <<list, hasHead, tree, notes>>
  /\ drain' = Off
  /\ UNCHANGED <<src, writes, page, rebuilt, left>>

\* The rebuild page commits, and its documents are re-run, or it loses its
\* conflict and stops; its documents stay to re-run, so a later page does.
PageEnd ==
  /\ page.on
  /\ IF Valid(page, TRUE)
       THEN /\ Effect(page)
            /\ left' = left \ page.E              \* its documents are done
       ELSE UNCHANGED <<list, hasHead, tree, left>>
  /\ page' = Off
  /\ UNCHANGED <<src, writes, notes, drain, rebuilt>>

\* Every step.
Next ==
  \/ \E d \in Docs, x \in States : Write(d, x)
  \/ DrainStart \/ DrainEnd
  \/ RebuildStart \/ PageStart \/ PageEnd

\* The specification: safety only.
Spec == Init /\ [][Next]_vars

\* ---- What must hold ----

\* Nothing is owed, the rebuild has re-run everything, and nothing runs.
Quiet == notes = {} /\ left = {} /\ ~drain.on /\ ~page.on

\* Once quiet, the record matches the documents: with a version, its tree
\* names exactly the members and no list key names a member the tree lacks;
\* without one, the group has no output and the list names exactly the members.
NoMemberLost ==
  Quiet =>
    IF hasHead
      THEN tree = Members /\ list \subseteq tree
      ELSE list = Members /\ ~HasOutput(Members, src)

\* Sanity: a quiet state whose first version holds every document is reached
\* (a RED configuration checks this invariant fails, so the GREEN is not vacuous).
NeverSettledWhole == ~(Quiet /\ hasHead /\ tree = Docs)
====
