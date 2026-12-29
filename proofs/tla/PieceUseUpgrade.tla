-------------------------- MODULE PieceUseUpgrade --------------------------
\* The story, in plain words.
\*
\* An earlier build stored large values without writing down which version uses
\* them. A later build has a sweep that removes every value no record names. So
\* when the later build opens such a database, it first goes through the kept
\* versions and writes the missing records. Then it leaves a mark that this is
\* done. A crash may stop it anywhere, and the next open goes on.
\*
\* One version can be read. The other is encrypted and its key is not here, so
\* nobody can tell which of its document's values it names.
\*
\* What must never happen: the sweep removes a value a kept version names
\* (KeptValuesStay). What must happen: every value is recorded and the mark is
\* set in the end (UpgradeEnds).
\*
\* Code it models: crates/database/db/src/definition/migration/piece_uses.rs
\* DB::record_piece_uses, and crates/database/db/src/write/piece_sweep.rs.

\* The guards. Each RED configuration turns one off.
CONSTANTS
  MarkLast,        \* the mark is set only once every version was gone through
  KeepUnreadable,  \* a version nobody can read counts as naming the value
  RecordFirst      \* the database is open to a sweep only after the mark

\* The two kept versions. Each names one value of its own.
Versions == {"clear", "sealed"}

VARIABLES
  stored,    \* the versions whose value is stored
  recorded,  \* the versions whose value has a record naming it
  visited,   \* the versions this open has gone through
  marked,    \* the mark is stored
  open       \* the database is open for use

\* Every variable.
vars == <<stored, recorded, visited, marked, open>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ stored \subseteq Versions /\ recorded \subseteq Versions
  /\ visited \subseteq Versions
  /\ marked \in BOOLEAN /\ open \in BOOLEAN

\* The earlier build left two values and no record.
Init ==
  /\ stored = Versions /\ recorded = {} /\ visited = {}
  /\ marked = FALSE /\ open = FALSE

\* The open goes through one more version and records its value, in one commit.
\* An unreadable version is recorded too, or passed over in the planted bug.
Visit(v) ==
  /\ ~open /\ ~marked /\ v \notin visited
  /\ visited' = visited \cup {v}
  /\ recorded' = IF v = "sealed" /\ ~KeepUnreadable THEN recorded ELSE recorded \cup {v}
  /\ UNCHANGED <<stored, marked, open>>

\* The open sets the mark.
Mark ==
  /\ ~open /\ ~marked
  /\ MarkLast => visited = Versions
  /\ marked' = TRUE
  /\ UNCHANGED <<stored, recorded, visited, open>>

\* The database is ready.
Ready ==
  /\ ~open /\ (RecordFirst => marked)
  /\ open' = TRUE
  /\ UNCHANGED <<stored, recorded, visited, marked>>

\* The process stops. What was committed stays, and the next open starts over.
Crash ==
  /\ visited' = {} /\ open' = FALSE
  /\ UNCHANGED <<stored, recorded, marked>>

\* The sweep removes a value that no record names.
Sweep(v) ==
  /\ open /\ v \in stored /\ v \notin recorded
  /\ stored' = stored \ {v}
  /\ UNCHANGED <<recorded, visited, marked, open>>

\* One step of anybody.
Next == Mark \/ Ready \/ Crash \/ \E v \in Versions : Visit(v) \/ Sweep(v)

\* Every run starts at Init. An open that is not stopped goes on: it visits what
\* is left, sets the mark and opens.
Spec ==
  /\ Init /\ [][Next]_vars
  /\ WF_vars(Mark) /\ WF_vars(Ready)
  /\ \A v \in Versions : WF_vars(Visit(v))

\* The value a kept version names is stored.
KeptValuesStay == stored = Versions

\* Unless it crashes again and again, the open ends with every value recorded.
UpgradeEnds == <>[][~Crash]_vars => <>(marked /\ recorded = Versions)
=============================================================================
