---- MODULE ViewBuildStorage ----
\* The story. A stored view keeps a tree over its groups, the view-level tree
\* its peers compare, or keeps none and builds it when a peer asks. Which of
\* the two is a setting of the view: "Materialized" keeps the tree, "PerPull"
\* keeps none. A build of the view fills a new generation, and the generation's
\* tree is started, or not, by the transaction that starts the build.
\*
\* Who acts:
\*   - the node, which is asked for a build, and later starts it in a
\*     transaction of its own: it reads the view's setting, then commits the
\*     new generation, with a tree or without one;
\*   - a user, who patches the setting at any moment, also in a transaction:
\*     the patch reads which generation is recorded, then commits the setting
\*     and gives that generation a tree or takes its tree away.
\*
\* What can go wrong: the patch lands between the request and the start. It
\* finds no generation to change, and a start that goes by the setting as it
\* was at the request then keeps a tree nobody asked for, or keeps none though
\* the view should have one. The same happens when both transactions read
\* before either commits, unless one of them is made to run again.
\*
\* What must never happen: a recorded generation's tree disagrees with the
\* view's setting (INV_TreeFollowsSetting).
\*
\* Code it models:
\*   crates/database/views/src/tree/root_key.rs      start_active (StartRead, StartCommit)
\*   crates/database/db/src/view/paged.rs            DB::start_builds, the transaction it runs in
\*   crates/database/db/src/view/switch.rs           DB::start_view_switch, which starts a switch's
\*                                                   generation the same way
\*   crates/database/views/src/tree/from_positions.rs change_storage (PatchRead, PatchCommit)
\*   crates/database/db/src/definition/patch/in_place.rs DB::update_version_in_place, the patch
EXTENDS Naturals

CONSTANTS
  Patches,   \* how many times the user may patch the setting
  ReadAt,    \* "Start": the start reads the setting in its own transaction | "Request" (bug): it goes by the one at the request
  Validate   \* TRUE: a transaction whose reads changed runs again | FALSE (bug): it commits on what it read

\* The constants take sensible values.
ASSUME Patches \in Nat /\ ReadAt \in {"Start", "Request"} /\ Validate \in BOOLEAN

\* The two settings.
Settings == {"Materialized", "PerPull"}

VARIABLES
  setting,  \* the view's setting now
  asked,    \* the setting as it was when the build was asked for
  gen,      \* whether the new generation is recorded
  tree,     \* whether the new generation keeps a tree
  start,    \* the start's open transaction: "none", or the setting it read
  patch,    \* the patch's open transaction: "none", or which generation it read: "absent" or "recorded"
  base,     \* the setting the patch's open transaction read, which it changes to the other one
  left      \* patches left to make

\* Every variable, for stuttering.
vars == <<setting, asked, gen, tree, start, patch, base, left>>

\* The other setting.
Other(s) == IF s = "Materialized" THEN "PerPull" ELSE "Materialized"

\* What each variable may hold.
TypeOK ==
  /\ setting \in Settings /\ asked \in Settings /\ base \in Settings \* settings are one of the two
  /\ gen \in BOOLEAN /\ tree \in BOOLEAN             \* recorded or not, with a tree or not
  /\ start \in {"none"} \cup Settings                 \* no start open, or what it read
  /\ patch \in {"none", "absent", "recorded"}        \* no patch open, or what it read
  /\ left \in 0..Patches                             \* patches left

\* A build was just asked for; its generation is not recorded yet.
Init ==
  /\ setting \in Settings                            \* the view may have either setting
  /\ asked = setting /\ base = setting               \* the request saw the setting as it is
  /\ gen = FALSE /\ tree = FALSE                     \* no generation, so no tree
  /\ start = "none" /\ patch = "none"                \* no transaction is open
  /\ left = Patches                                  \* the user's budget

\* The start's transaction opens and takes the setting the generation will follow.
StartRead ==
  /\ ~gen /\ start = "none"                          \* the build has not started, and no start is open
  /\ start' = IF ReadAt = "Start" THEN setting ELSE asked \* the setting now, or in the bug the one at the request
  /\ UNCHANGED <<setting, asked, gen, tree, patch, base, left>> \* nothing is written yet

\* The start's transaction commits, or runs again when the setting it read has changed.
StartCommit ==
  /\ start # "none"                                  \* a start is open
  /\ IF Validate /\ ReadAt = "Start" /\ start # setting \* the setting it read is no longer the setting
       THEN UNCHANGED <<gen, tree>>                  \* so it is aborted and writes nothing
       ELSE gen' = TRUE /\ tree' = (start = "Materialized") \* else the generation is recorded, its tree by what was read
  /\ start' = "none"                                 \* either way the transaction is over
  /\ UNCHANGED <<setting, asked, patch, base, left>> \* and nothing else changes

\* The patch's transaction opens and reads the setting and whether a generation is recorded.
PatchRead ==
  /\ patch = "none" /\ left > 0                      \* no patch is open, and one is left
  /\ patch' = IF gen THEN "recorded" ELSE "absent"   \* which generation it sees
  /\ base' = setting                                 \* and which setting
  /\ UNCHANGED <<setting, asked, gen, tree, start, left>> \* nothing is written yet

\* The patch's transaction commits, or runs again when a generation was recorded meanwhile.
PatchCommit ==
  /\ patch # "none"                                  \* a patch is open
  /\ IF Validate /\ (patch = "recorded") # gen       \* the record it read has changed
       THEN UNCHANGED <<setting, tree, left>>        \* so it is aborted and writes nothing
       ELSE /\ setting' = Other(base)                \* else the setting changes
            /\ tree' = IF patch = "recorded" THEN Other(base) = "Materialized" ELSE tree \* with the tree of the generation it saw
            /\ left' = left - 1                      \* one patch used
  /\ patch' = "none"                                 \* either way the transaction is over
  /\ UNCHANGED <<asked, gen, start, base>>           \* and nothing else changes

\* Every step that can happen.
Next == StartRead \/ StartCommit \/ PatchRead \/ PatchCommit

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A recorded generation keeps a tree exactly when the view's setting says so.
INV_TreeFollowsSetting == gen => (tree <=> setting = "Materialized")
====
