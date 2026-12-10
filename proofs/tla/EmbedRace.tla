---- MODULE EmbedRace ----
\* The story: a page writes the vectors of many chunks in one transaction. An
\* edit of an article that deletes one of these chunks while the transaction
\* runs makes it lose and run again. Under a steady stream of edits a long page
\* would lose every time. So a run that follows a lost one writes half as many
\* chunks, and so does the first run of the page after one that ran out of runs,
\* however few runs a page has. A run that writes one chunk can't lose: the only chunk it read is
\* deleted, so the next run has nothing to write for it, and commits.
\*
\* Who acts: the drain, which runs the transaction of a page; editors, who may
\* delete a chunk of the running page whenever it writes more than one.
\*
\* What must never happen: the drain runs for ever and commits nothing.
\*
\* Code it models:
\*   crates/database/db/src/chunk/embed/apply.rs   apply (Run: how many chunks a run writes)
\*   crates/database/db/src/chunk/embed/pace.rs    Pace::lost (what the next page starts with),
\*                                                 Pace::committed (a page that went well; the story ends there)
\*   crates/database/db/src/owed/page.rs           run_page (a bounded number of runs per page)
EXTENDS Naturals

CONSTANTS
  Largest,   \* the most chunks a page writes
  MaxRuns,   \* how many times a page's transaction may run
  Shrink,    \* "On": a run that lost is followed by one half as long | "Off": as long as the first (the bug)
  Remember   \* "On": the next page goes on halving | "Off": at the most again (the bug)

\* A page has chunks and may run.
ASSUME Largest \in Nat /\ Largest >= 1 /\ MaxRuns \in Nat /\ MaxRuns >= 1
\* Each switch takes one of its values.
ASSUME Shrink \in {"On", "Off"} /\ Remember \in {"On", "Off"}

VARIABLES
  size,       \* how many chunks the next run writes
  runs,       \* how many runs of this page lost
  committed   \* whether a page ever committed

\* Every variable.
vars == <<size, runs, committed>>

\* The first page starts with the most chunks.
Init == size = Largest /\ runs = 0 /\ committed = FALSE

\* Half of it, but at least one chunk.
Half(n) == IF n >= 2 THEN n \div 2 ELSE 1

\* A run commits: no editor was in its way. With editors at it all the time
\* only a run of one chunk can count on that.
Commit ==
  /\ ~committed                          \* the first one is what matters
  /\ size = 1                            \* nothing it read changes under it
  /\ committed' = TRUE
  /\ UNCHANGED <<size, runs>>

\* A run of several chunks loses to an edit. The page runs again, shorter, or
\* is given up for a new page.
Lose ==
  /\ ~committed /\ size > 1              \* an edit hits one of its chunks
  /\ IF runs + 1 < MaxRuns
     THEN /\ runs' = runs + 1            \* it runs again,
          /\ size' = IF Shrink = "On" THEN Half(size) ELSE size   \* half as long, or (the bug) as long
     ELSE /\ runs' = 0                   \* the page is given up, and the next one
          /\ size' = IF Remember = "On"
                     THEN (IF Shrink = "On" THEN Half(size) ELSE size)   \* goes on halving,
                     ELSE Largest        \* or (the bug) at the most
  /\ UNCHANGED committed

\* Either happens next.
Next == Commit \/ Lose

\* The drain keeps going.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* A run writes at least one chunk and never more than the most.
INV_Size == 1 <= size /\ size <= Largest

\* A page commits in the end, however steady the edits are.
PROP_Commits == <>committed
====
