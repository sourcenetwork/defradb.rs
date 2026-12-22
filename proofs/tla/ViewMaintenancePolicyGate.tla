---- MODULE ViewMaintenancePolicyGate ----
\* The story. A stored view is maintained after each source write: the write
\* leaves a note, and a drain later reads the source and applies the note to
\* the view. Until #3856 decides which documents under a policy a view may
\* read, a view that reads a source collection with a document policy is not
\* maintained at all: it changes only when it is rebuilt, as an All-scope view
\* does. Without that limit, maintenance would turn a view over protected
\* documents from a one-off copy, made when someone asked for it, into a live
\* feed of every later write.
\*
\* Who acts:
\*   - a writer, who commits source writes one after another;
\*   - the drain, which takes one owed note at a time and applies it to the
\*     output it is owed to;
\*   - a user, who activates a source collection version that adds a policy,
\*     or one that removes it again;
\*   - a user, who starts a full build of the view (a refresh or an
\*     activation), which reads the sources as they are and then serves what it
\*     built.
\*
\* What the rule says:
\*   - while a source has a policy, a write leaves no note, so the view is owed
\*     nothing (its MaintenanceOwed is 0);
\*   - the commit that adds a policy stops maintenance and drops every note
\*     still owed, so the drain reads nothing under the policy;
\*   - the commit that removes the policy does not restart maintenance: the
\*     view missed the writes in between, so maintenance restarts only with a
\*     build that starts after the removal, and the writes from that build's
\*     start on are owed to it;
\*   - a build itself reads the sources whatever their policy, as a refresh
\*     does today; whether it is then maintained is decided when it starts, and
\*     a policy added while it runs stops that too.
\*
\* What must never happen: the drain reads a source while it has a policy; a
\* note is owed while a source has a policy; a view, or a build, counts as
\* maintained while a source has a policy; a maintained view that owes nothing
\* differs from what its sources give now.
\*
\* What it leaves out: the paged rebuild and its races with the drain, groups,
\* crashes and GC (ViewMaintenance), and who conflicts with whom
\* (ViewMaintenanceWrite). Here a view's output is just the set of writes it
\* reflects.
\*
\* Code it models (the drain and the rebuild are planned; see #3647 "When maintenance runs"):
\*   crates/database/db/src/owed/note.rs        owe (no note for a view over a source with a policy)
\*   crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version
\*                                              (the commit that adds or removes a policy)
\*   planned: crates/database/db/src/view/maintain/ (the drain, which drops the view's notes
\*            once a source has a policy)
\*   planned: crates/database/db/src/view/rebuild/ (a build decides at its start whether the
\*            view is maintained from then on)
\*   crates/database/views/src/eligibility/mod.rs view_sync_eligibility, definition_refusal
\*                                              (the policy half of the sync check,
\*                                              first_source_under_policy, which this
\*                                              rule shares)
EXTENDS Naturals, FiniteSets

CONSTANTS
  W,            \* how many source writes happen in all
  Activations,  \* how many source versions that add or remove a policy may be activated
  Builds,       \* how many full builds may start
  Bug           \* "None": the rule as stated |
                \* "ResumeOnRemoval": removing the policy restarts maintenance at once |
                \* "KeepNotes": adding a policy leaves owed notes for the drain |
                \* "NoteUnderPolicy": a write leaves a note even for a view that is not maintained |
                \* "BuildIgnoresPolicy": a build is maintained whatever the policy at its start

\* Every constant takes one of its allowed values.
ASSUME W \in Nat /\ Activations \in Nat /\ Builds \in Nat
ASSUME Bug \in {"None", "ResumeOnRemoval", "KeepNotes", "NoteUnderPolicy", "BuildIgnoresPolicy"}

VARIABLES
  src,        \* how many source writes have committed; write k is the k-th
  policy,     \* whether a source the view reads has a policy now
  serving,    \* the writes the output queries read reflects
  maintained, \* whether the serving output follows source writes
  building,   \* whether a full build is running
  bset,       \* the writes the running build's output reflects
  bmaint,     \* whether the running build is maintained (decided at its start)
  notes,      \* the writes whose notes are owed and not yet drained
  actLeft,    \* activations left
  buildsLeft, \* builds left
  badRead     \* ghost: the drain read a source while it had a policy

\* Every variable, for stuttering.
vars == <<src, policy, serving, maintained, building, bset, bmaint, notes, actLeft, buildsLeft, badRead>>

\* The writes committed so far.
Committed == 1..src

\* What each variable may hold.
TypeOK ==
  \* Counts within their bounds.
  /\ src \in 0..W /\ actLeft \in 0..Activations /\ buildsLeft \in 0..Builds
  \* Outputs and notes name writes.
  /\ serving \subseteq 1..W /\ bset \subseteq 1..W /\ notes \subseteq 1..W
  \* Flags are flags.
  /\ policy \in BOOLEAN /\ maintained \in BOOLEAN /\ building \in BOOLEAN /\ bmaint \in BOOLEAN
  /\ badRead \in BOOLEAN

\* The view was added over public sources with nothing written yet, and is maintained.
Init ==
  \* Nothing written, no policy.
  /\ src = 0 /\ policy = FALSE
  \* An empty output that follows its sources.
  /\ serving = {} /\ maintained = TRUE
  \* No build running.
  /\ building = FALSE /\ bset = {} /\ bmaint = FALSE
  \* Nothing owed.
  /\ notes = {}
  \* The budgets.
  /\ actLeft = Activations /\ buildsLeft = Builds
  \* No ghost has fired.
  /\ badRead = FALSE

\* Whether a write now leaves a note: some output follows the sources (the
\* serving one, or a build that will be maintained), which is never so while
\* a source has a policy. In the bug, the write path notes the view as it
\* notes any stored view that is not All scope, whether or not it is maintained.
Noting == (maintained \/ (building /\ bmaint)) \/ Bug = "NoteUnderPolicy"

\* The writer commits the next source write, with its note in the same commit when one is owed.
Write ==
  /\ src < W
  /\ src' = src + 1
  /\ notes' = IF Noting THEN notes \cup {src + 1} ELSE notes
  \* Nothing else changes.
  /\ UNCHANGED <<policy, serving, maintained, building, bset, bmaint, actLeft, buildsLeft, badRead>>

\* The drain takes write k's note, reads the source, and applies the write to
\* every output that follows the sources, then drops the note.
Drain(k) ==
  /\ k \in notes
  /\ notes' = notes \ {k}
  \* The serving output takes it if it is maintained.
  /\ serving' = IF maintained THEN serving \cup {k} ELSE serving
  \* The running build takes it if it is maintained.
  /\ bset' = IF building /\ bmaint THEN bset \cup {k} ELSE bset
  \* Record a read under a policy.
  /\ badRead' = (badRead \/ policy)
  \* Nothing else changes.
  /\ UNCHANGED <<src, policy, maintained, building, bmaint, actLeft, buildsLeft>>

\* A user activates a source version that adds a policy. That commit stops
\* maintenance of the serving output and of a running build, and drops every
\* owed note (in the bug, the notes stay for the drain).
AddPolicy ==
  /\ actLeft > 0 /\ ~policy
  /\ actLeft' = actLeft - 1
  /\ policy' = TRUE
  /\ maintained' = FALSE /\ bmaint' = FALSE
  /\ notes' = IF Bug = "KeepNotes" THEN notes ELSE {}
  \* Nothing else changes.
  /\ UNCHANGED <<src, serving, building, bset, buildsLeft, badRead>>

\* A user activates a source version that removes the policy. Maintenance
\* stays stopped until a build starts (in the bug, it restarts at once).
RemovePolicy ==
  /\ actLeft > 0 /\ policy
  /\ actLeft' = actLeft - 1
  /\ policy' = FALSE
  /\ maintained' = (Bug = "ResumeOnRemoval")
  \* Nothing else changes.
  /\ UNCHANGED <<src, serving, building, bset, bmaint, notes, buildsLeft, badRead>>

\* A user starts a full build. It reads every committed write, and is
\* maintained from now on only if no source has a policy now (in the bug,
\* always).
StartBuild ==
  /\ buildsLeft > 0 /\ ~building
  /\ buildsLeft' = buildsLeft - 1
  /\ building' = TRUE
  /\ bset' = Committed
  /\ bmaint' = (~policy \/ Bug = "BuildIgnoresPolicy")
  \* Nothing else changes.
  /\ UNCHANGED <<src, policy, serving, maintained, notes, actLeft, badRead>>

\* The build completes: its output is served, and it follows the sources
\* exactly when the build was maintained.
FinishBuild ==
  /\ building
  /\ building' = FALSE
  /\ serving' = bset /\ maintained' = bmaint
  /\ bset' = {} /\ bmaint' = FALSE
  \* Nothing else changes.
  /\ UNCHANGED <<src, policy, notes, actLeft, buildsLeft, badRead>>

\* Everything that can happen next.
Next ==
  \/ Write
  \/ \E k \in 1..W : Drain(k)
  \/ AddPolicy \/ RemovePolicy
  \/ StartBuild \/ FinishBuild

\* The whole behaviour (safety only).
Spec == Init /\ [][Next]_vars

\* ---------------------------------------------------------------------------
\* What must always hold.

\* The drain never reads a source while it has a policy.
INV_NoReadUnderPolicy == ~badRead

\* While a source has a policy, the view is owed nothing: its MaintenanceOwed is 0.
INV_NoOwedUnderPolicy == policy => notes = {}

\* While a source has a policy, neither the serving output nor a running build
\* follows the sources.
INV_NotMaintainedUnderPolicy == policy => (~maintained /\ ~(building /\ bmaint))

\* A maintained output that owes nothing reflects every write committed: no
\* write was missed, including one made while the view was not maintained.
INV_RestFollows == (maintained /\ notes = {}) => serving = Committed

\* A maintained build that owes nothing reflects every write committed.
INV_BuildFollows == (building /\ bmaint /\ notes = {}) => bset = Committed

\* Every safety property at once.
Safety == /\ INV_NoReadUnderPolicy /\ INV_NoOwedUnderPolicy /\ INV_NotMaintainedUnderPolicy
          /\ INV_RestFollows /\ INV_BuildFollows
====
