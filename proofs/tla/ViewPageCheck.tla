---- MODULE ViewPageCheck ----
\* The story. A node pulls a view's output from another node, a page at a time,
\* and saves each page in a transaction of its own. Meanwhile a user may put a
\* policy on a collection the view reads. From that commit on, this node may
\* take nothing more of the view; what it saved before stays.
\*
\* Who acts: the user, who adds and removes the policy; and the pull, which
\* looks at the definitions once as it starts and then saves its pages.
\*
\* What can go wrong: the policy lands while the pull runs. A pull that looked
\* only as it started saves the rest of its pages all the same. A page that
\* looks in its own transaction can still read "no policy" just before the
\* policy commits and commit just after it, unless the store makes a
\* transaction whose reads changed run again.
\*
\* What must never happen: a page is saved while the view is refused
\* (INV_NothingTakenRefused).
\*
\* Code it models:
\*   crates/database/db/src/view/pull.rs             DB::view_pull_local (Start)
\*   crates/database/db/src/view/pull.rs             DB::admit_view_versions (PageRead, PageCommit)
\*   crates/database/db/src/view/sync_eligibility.rs DB::view_take_refusal_in, whose scan of the
\*                                                   definitions is validated
\*   crates/database/db/src/definition/patch/in_place.rs DB::update_version_in_place (Flip)
EXTENDS Naturals

CONSTANTS
  Pages,     \* how many pages the pull has to save
  Flips,     \* how many times the user may add or remove the policy
  LookAt,    \* "Page": each page looks in its own transaction | "Start" (bug): only the pull's start does
  Validate   \* TRUE: a page whose reads changed runs again | FALSE (bug): it commits on what it read

\* The constants take sensible values.
ASSUME {Pages, Flips} \subseteq Nat /\ LookAt \in {"Page", "Start"} /\ Validate \in BOOLEAN

VARIABLES
  refused,   \* whether this node's definitions refuse the view now
  version,   \* how often the definitions changed, which a validated read compares
  flips,     \* policy changes left
  pull,      \* the pull: "new", "running" or "over"
  page,      \* the page transaction: "none", or "open" once it read the definitions
  readAt,    \* the version of the definitions the open page read
  left,      \* pages left to save
  badPage    \* ghost: a page was saved while the view was refused

\* Every variable.
vars == <<refused, version, flips, pull, page, readAt, left, badPage>>

\* What each variable may hold.
TypeOK ==
  \* The answers are yes or no.
  /\ {refused, badPage} \subseteq BOOLEAN
  \* The counts stay in their ranges.
  /\ version \in 0..Flips /\ readAt \in 0..Flips /\ flips \in 0..Flips /\ left \in 0..Pages
  \* The pull and its page are in one of their states.
  /\ pull \in {"new", "running", "over"} /\ page \in {"none", "open"}

\* No policy yet, and the pull has not started.
Init ==
  \* The definitions as they first are.
  /\ refused = FALSE /\ version = 0 /\ flips = Flips
  \* Nothing pulled and nothing gone wrong.
  /\ pull = "new" /\ page = "none" /\ readAt = 0 /\ left = Pages /\ badPage = FALSE

\* The user's patch commits: the policy is added, or removed again.
Flip ==
  \* Only while the budget lasts.
  /\ flips > 0 /\ flips' = flips - 1
  \* The answer flips and the definitions have a new version.
  /\ refused' = ~refused /\ version' = version + 1
  \* The pull notices nothing by itself.
  /\ UNCHANGED <<pull, page, readAt, left, badPage>>

\* The pull starts, or does not when the view is refused then.
Start ==
  \* Once.
  /\ pull = "new"
  /\ pull' = IF refused THEN "over" ELSE "running"
  \* Nothing is saved yet.
  /\ UNCHANGED <<refused, version, flips, page, readAt, left, badPage>>

\* A page's transaction opens and reads the definitions; a refusal ends the pull.
PageRead ==
  \* The pull runs, pages are left, and none is open.
  /\ pull = "running" /\ page = "none" /\ left > 0
  /\ IF LookAt = "Page" /\ refused
     \* Refused: it saves nothing.
     THEN pull' = "over" /\ UNCHANGED <<page, readAt>>
     \* Otherwise it remembers which definitions it read.
     ELSE page' = "open" /\ readAt' = version /\ UNCHANGED pull
  \* Nothing is saved yet.
  /\ UNCHANGED <<refused, version, flips, left, badPage>>

\* The page's transaction commits, or runs again when what it read has changed.
PageCommit ==
  \* A page is open, and closes either way.
  /\ page = "open" /\ page' = "none"
  /\ IF LookAt = "Page" /\ Validate /\ readAt /= version
     \* The definitions changed under it: nothing is saved, the page reads again.
     THEN UNCHANGED <<left, badPage>>
     \* It is saved; the ghost notes when the view was refused by then.
     ELSE left' = left - 1 /\ badPage' = (badPage \/ refused)
  \* The definitions and the pull go on as they are.
  /\ UNCHANGED <<refused, version, flips, pull, readAt>>

\* Any one of the steps above.
Next == Flip \/ Start \/ PageRead \/ PageCommit

\* Every run starts at Init and takes these steps.
Spec == Init /\ [][Next]_vars

\* No page is saved while this node's definitions refuse the view.
INV_NothingTakenRefused == ~badPage
====
