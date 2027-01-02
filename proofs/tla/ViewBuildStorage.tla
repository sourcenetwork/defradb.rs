---- MODULE ViewBuildStorage ----
\* The story. A stored view's output has one of two forms: view blocks with a
\* tree over them, which its peers compare ("Materialized"), or plain rows and no
\* tree ("Dagless"). Which of the two is a setting of the view. A build of the
\* view fills a new generation. Its tree is started, or not, by the transaction
\* that starts the build, and its output is written by transactions after that.
\*
\* Who acts:
\*   - the node, which is asked for a build, and later starts it in a
\*     transaction of its own: it reads the view's setting, then commits the
\*     new generation, with a tree or without one. Then it writes the output;
\*   - a user, who patches the setting at any moment, also in a transaction:
\*     the patch reads which generation is recorded, then commits the setting
\*     and abandons that generation, whose build the node is asked for again.
\*
\* What can go wrong: the patch lands between the request and the start. It
\* finds no generation to abandon, and a start that goes by the setting as it
\* was at the request then keeps a tree nobody asked for, or keeps none though
\* the view should have one. The same happens when both transactions read
\* before either commits, unless one of them is made to run again. And a build
\* that started right can still write its output in the form the view had at the
\* request: blocks no tree lists, or rows under a tree that stays empty.
\*
\* What must never happen: a recorded generation's tree disagrees with the
\* view's setting (INV_TreeFollowsSetting), or its output with its tree
\* (INV_OutputFollowsTree).
\*
\* Code it models:
\*   crates/database/views/src/tree/root_key.rs      start_active (StartRead, StartCommit)
\*   crates/database/db/src/view/paged.rs            DB::start_builds, whose transaction this is;
\*                                                   DB::fill_generation (Write)
\*   crates/database/db/src/view/switch.rs           DB::start_view_switch, which starts a switch's
\*                                                   generation the same way
\*   crates/database/views/src/generation/build.rs   change_form (PatchRead, PatchCommit)
\*   crates/database/db/src/definition/patch/in_place.rs DB::update_version_in_place, the patch
EXTENDS Naturals

CONSTANTS
  Patches,   \* how many times the user may patch the setting
  ReadAt,    \* "Start": the start reads the setting in its own transaction | "Request" (bug): it goes by the one at the request
  Validate,  \* TRUE: a transaction whose reads changed runs again | FALSE (bug): it commits on what it read
  OnPatch,   \* "Abandon": a patch abandons the recorded generation | "Keep" (bug): the build goes on
  WriteBy    \* "Generation": the output is written in its generation's form | "Request" (bug): in the form at the request

\* The constants take sensible values.
ASSUME Patches \in Nat /\ ReadAt \in {"Start", "Request"} /\ Validate \in BOOLEAN
ASSUME OnPatch \in {"Abandon", "Keep"} /\ WriteBy \in {"Generation", "Request"}

\* The two settings, each the name of a form too.
Settings == {"Materialized", "Dagless"}

VARIABLES
  setting,  \* the view's setting now
  asked,    \* the setting as it was when the build was asked for
  gen,      \* whether the build's generation is recorded
  tree,     \* whether that generation keeps a tree
  output,   \* the form its output was written in, or "none" before that
  start,    \* the start's open transaction: "none", or the setting it read
  patch,    \* the patch's open transaction: "none", or which generation it read: "absent" or "recorded"
  base,     \* the setting the patch's open transaction read, which it changes to the other one
  left      \* patches left to make

\* Every variable, for stuttering.
vars == <<setting, asked, gen, tree, output, start, patch, base, left>>

\* The other setting.
Other(s) == IF s = "Materialized" THEN "Dagless" ELSE "Materialized"

\* The form a generation has: blocks when it keeps a tree, plain rows when it keeps none.
Form(t) == IF t THEN "Materialized" ELSE "Dagless"

\* What each variable may hold.
TypeOK ==
  /\ setting \in Settings /\ asked \in Settings /\ base \in Settings \* settings are one of the two
  /\ gen \in BOOLEAN /\ tree \in BOOLEAN             \* recorded or not, with a tree or not
  /\ output \in {"none"} \cup Settings               \* nothing written, or in one of the forms
  /\ start \in {"none"} \cup Settings                \* no start open, or what it read
  /\ patch \in {"none", "absent", "recorded"}        \* no patch open, or what it read
  /\ left \in 0..Patches                             \* patches left

\* A build was just asked for; its generation is not recorded yet.
Init ==
  /\ setting \in Settings                            \* the view may have either setting
  /\ asked = setting /\ base = setting               \* the request saw the setting as it is
  /\ gen = FALSE /\ tree = FALSE /\ output = "none"  \* no generation, so no tree and no output
  /\ start = "none" /\ patch = "none"                \* no transaction is open
  /\ left = Patches                                  \* the user's budget

\* The start's transaction opens and takes the setting the generation will follow.
StartRead ==
  /\ ~gen /\ start = "none"                          \* the build has not started, and no start is open
  /\ start' = IF ReadAt = "Start" THEN setting ELSE asked \* the setting now, or in the bug the one at the request
  /\ UNCHANGED <<setting, asked, gen, tree, output, patch, base, left>> \* nothing is written yet

\* The start's transaction commits, or runs again when the setting it read has changed.
StartCommit ==
  /\ start # "none"                                  \* a start is open
  /\ IF Validate /\ ReadAt = "Start" /\ start # setting \* the setting it read is no longer the setting
       THEN UNCHANGED <<gen, tree>>                  \* so it is aborted and writes nothing
       ELSE gen' = TRUE /\ tree' = (start = "Materialized") \* else the generation is recorded, its tree by what was read
  /\ start' = "none"                                 \* either way the transaction is over
  /\ UNCHANGED <<setting, asked, output, patch, base, left>> \* and nothing else changes

\* The build writes its output. Its pages check that the generation is still recorded, so an
\* abandoned one writes nothing more: one step stands for them all.
Write ==
  /\ gen /\ output = "none"                          \* the build has started, and has written nothing
  /\ output' = IF WriteBy = "Generation" THEN Form(tree) ELSE asked \* its own form, or in the bug the one at the request
  /\ UNCHANGED <<setting, asked, gen, tree, start, patch, base, left>> \* nothing else changes

\* The patch's transaction opens and reads the setting and whether a generation is recorded.
PatchRead ==
  /\ patch = "none" /\ left > 0                      \* no patch is open, and one is left
  /\ patch' = IF gen THEN "recorded" ELSE "absent"   \* which generation it sees
  /\ base' = setting                                 \* and which setting
  /\ UNCHANGED <<setting, asked, gen, tree, output, start, left>> \* nothing is written yet

\* The patch's transaction commits, or runs again when a generation was recorded meanwhile.
PatchCommit ==
  /\ patch # "none"                                  \* a patch is open
  /\ IF Validate /\ (patch = "recorded") # gen       \* the record it read has changed
       THEN UNCHANGED <<setting, asked, gen, tree, output, left>> \* so it is aborted and writes nothing
       ELSE /\ setting' = Other(base)                \* else the setting changes
            /\ left' = left - 1                      \* one patch used
            /\ IF patch = "recorded" /\ OnPatch = "Abandon" \* and the generation it saw, if any,
                 THEN gen' = FALSE /\ tree' = FALSE /\ output' = "none" /\ asked' = Other(base) \* is abandoned, and its build asked for again
                 ELSE UNCHANGED <<asked, gen, tree, output>> \* a build not started yet starts later
  /\ patch' = "none"                                 \* either way the transaction is over
  /\ UNCHANGED <<start, base>>                       \* and nothing else changes

\* Every step that can happen.
Next == StartRead \/ StartCommit \/ Write \/ PatchRead \/ PatchCommit

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A recorded generation keeps a tree exactly when the view's setting says so.
INV_TreeFollowsSetting == gen => (tree <=> setting = "Materialized")

\* A generation's output is written in the form its tree, or having none, says.
INV_OutputFollowsTree == (gen /\ output # "none") => output = Form(tree)
====
