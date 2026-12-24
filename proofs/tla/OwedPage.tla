---- MODULE OwedPage ----
\* The story: a target's log lists work that writes owe, one entry per item,
\* each at the next position. The drain does the work one page at a time. It
\* plans the page on a snapshot: the entries there up to some position. Then
\* it prepares the page outside any transaction: a kind of work that needs
\* something from the network, such as an embedding for a chunk, fetches it
\* now, and the judgements a policy's log owes documents offer their heads to
\* the collection's replicators again (offer_again, called from the documents'
\* prepare in crates/database/db/src/access/documents/owed.rs). An offer
\* registers a retry marker, so making it twice after a crash is harmless;
\* this model counts it with the fetches. Then it applies the page in a transaction, and truncates the log
\* through the position it planned. The transaction may lose a race and run
\* again; it runs on what was prepared and never fetches.
\*
\* Who acts: writers that append entries at any time, the drain, and races
\* that make the drain's transaction run again.
\*
\* What must never happen: an entry is truncated without its work being
\* done (one appended after the plan, say); something is fetched while a
\* transaction is open; a page fetches twice because its transaction ran
\* again. And once the writers stop, the log empties.
\*
\* Code it models:
\*   crates/database/db/src/owed/page.rs                run_page (plan, then prepare,
\*                                                      then one transaction that may
\*                                                      run again on the prepared page)
\*   crates/database/db/src/owed/kind.rs                Kind::plan, Kind::prepare, Kind::apply
\*   crates/database/db/src/owed/log.rs                 first_page (the plan's snapshot read)
\*   crates/database/db/src/index/deferred/drain.rs     plan, apply (truncates only
\*                                                      the planned positions)
EXTENDS Naturals, FiniteSets

CONSTANTS
  MaxPos,     \* how many entries the writers append in all
  MaxRuns,    \* how many times one page's transaction may run
  Truncate,   \* "Planned": through the planned position | "All": every entry there at commit
  Fetch,      \* "Outside": before the transaction | "Inside": in each run of it
  Reuse       \* "On": a run again uses what was prepared | "Off": it prepares again

\* At least one entry, so there is work to do.
ASSUME MaxPos \in Nat /\ MaxPos >= 1
\* At least one run, and room for a race.
ASSUME MaxRuns \in Nat /\ MaxRuns >= 1
\* Each switch takes one of its values.
ASSUME Truncate \in {"Planned", "All"}
ASSUME Fetch \in {"Outside", "Inside"}
ASSUME Reuse \in {"On", "Off"}

VARIABLES
  next,       \* the position the next appended entry takes
  log,        \* the positions still in the log
  done,       \* the positions whose work is done
  phase,      \* the drain: "Idle", "Planned", "Prepared" or "Open" (a run in progress)
  through,    \* the last position the current page planned, 0 for none
  runs,       \* how many times the current page's transaction ran
  fetches,    \* how many times the current page fetched
  inTxn       \* whether anything was ever fetched while a transaction was open

\* Every variable, for stuttering and fairness.
vars == <<next, log, done, phase, through, runs, fetches, inTxn>>

\* Every variable stays in its range.
TypeOK ==
  /\ next \in 1..(MaxPos + 1)            \* positions are handed out in order
  /\ log \subseteq 1..MaxPos             \* entries still owed
  /\ done \subseteq 1..MaxPos            \* entries whose work is done
  /\ phase \in {"Idle", "Planned", "Prepared", "Open"}   \* the drain's step
  /\ through \in 0..MaxPos               \* the plan's last position
  /\ runs \in 0..MaxRuns                 \* runs of the page's transaction
  /\ fetches \in 0..(MaxRuns + 1)        \* fetches for the page
  /\ inTxn \in BOOLEAN                   \* a fetch inside a transaction

\* Nothing is owed and the drain is idle.
Init ==
  /\ next = 1                            \* no entry yet
  /\ log = {}                            \* the log is empty
  /\ done = {}                           \* no work done
  /\ phase = "Idle"                      \* the drain waits
  /\ through = 0                         \* no plan
  /\ runs = 0                            \* no run
  /\ fetches = 0                         \* no fetch
  /\ inTxn = FALSE                       \* and none inside a transaction

\* A write commits and owes one more item, at the next position.
Write ==
  /\ next <= MaxPos                      \* the writers have more to write
  /\ log' = log \cup {next}              \* its entry lands in the log
  /\ next' = next + 1                    \* and takes the position
  /\ UNCHANGED <<done, phase, through, runs, fetches, inTxn>>

\* The drain plans a page on a snapshot: every entry there now.
Plan ==
  /\ phase = "Idle" /\ log /= {}         \* idle, with work owed
  /\ through' = CHOOSE p \in log : \A q \in log : q <= p   \* the last position it sees
  /\ phase' = "Planned"                  \* the page is planned
  /\ runs' = 0 /\ fetches' = 0           \* a fresh page
  /\ UNCHANGED <<next, log, done, inTxn>>

\* The drain prepares the page outside any transaction: it fetches, when the
\* fetch belongs outside.
Prepare ==
  /\ phase = "Planned"                   \* a page waits to be prepared
  /\ fetches' = IF Fetch = "Outside" THEN fetches + 1 ELSE fetches   \* one fetch, no transaction open
  /\ phase' = "Prepared"                 \* ready to apply
  /\ UNCHANGED <<next, log, done, through, runs, inTxn>>

\* A run of the page's transaction opens. The bug fetches inside it.
Begin ==
  /\ phase = "Prepared" /\ runs < MaxRuns   \* a prepared page with runs left
  /\ runs' = runs + 1                    \* one more run
  /\ phase' = "Open"                     \* the transaction is open
  /\ IF Fetch = "Inside"
     THEN fetches' = fetches + 1 /\ inTxn' = TRUE   \* the bug: a fetch with the transaction open
     ELSE UNCHANGED <<fetches, inTxn>>              \* the run uses what was prepared
  /\ UNCHANGED <<next, log, done, through>>

\* The run loses a race and runs again: back to prepared, or, with the bug,
\* back to planned, so it prepares and fetches again.
Conflict ==
  /\ phase = "Open" /\ runs < MaxRuns    \* a run that can still be retried
  /\ phase' = IF Reuse = "On" THEN "Prepared" ELSE "Planned"   \* the bug: prepare again
  /\ UNCHANGED <<next, log, done, through, runs, fetches, inTxn>>

\* The run commits: the planned work is done, and the log is truncated
\* through the planned position, or, with the bug, all of it.
Commit ==
  /\ phase = "Open"                      \* a run in progress
  /\ done' = done \cup {p \in log : p <= through}   \* the planned entries' work is done
  /\ log' = IF Truncate = "Planned"
            THEN {p \in log : p > through}           \* later entries stay owed
            ELSE {}                                  \* the bug: they go too
  /\ phase' = "Idle" /\ through' = 0     \* the page is over
  /\ UNCHANGED <<next, runs, fetches, inTxn>>

\* Any one step happens next.
Next == Write \/ Plan \/ Prepare \/ Begin \/ Conflict \/ Commit

\* The drain keeps going while it can; a race is not forced.
Fairness ==
  /\ WF_vars(Plan) /\ WF_vars(Prepare) /\ WF_vars(Begin) /\ WF_vars(Commit)

\* Start in Init, take any steps, under the fairness above.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every value stays in its range.
INV_TypeOK == TypeOK

\* Every entry ever appended is either still owed or done: none is dropped.
INV_NoLostWork == \A p \in 1..(next - 1) : p \in log \cup done

\* Nothing is ever fetched while a transaction is open.
INV_FetchOutside == ~inTxn

\* A page fetches at most once, however many times its transaction runs.
INV_OneFetch == fetches <= 1

\* Once the writers are done, the log empties.
PROP_Drains == <>[](log = {})
====
