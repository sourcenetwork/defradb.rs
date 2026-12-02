---- MODULE AsyncEmbeddings ----
\* The story: an async write commits a document whose embedding field is
\* empty, appends one durable queue record in that same transaction, and
\* returns before asking the embedding provider. A drain reads the current
\* document later, asks the provider outside any transaction, and writes the
\* vector in its own transaction only if the source and the empty vector the
\* write left have not changed. A provider failure keeps the queue record for
\* another sweep. A restart keeps the record too.
\*
\* Who acts: one writer (who may write the source twice, so two records are
\* owed for one document), the provider, the drain, and a restart. Another
\* caller may explicitly set the vector while a record waits. The drain reads
\* the source in one step and writes the vector in a later one, with the
\* provider asked in between, outside any transaction, so other writes can
\* land between the two.
\*
\* What must never happen: a generated vector belongs to an old source
\* (a write landed between the drain's read and its write); a
\* committed async write owes no queue record; a provider failure drops the
\* record; a restart drops the record; or the drain overwrites a vector a
\* caller set explicitly. Once the provider is available and the drain is
\* fair, the owed record is finally drained.
\*
\* Code it models:
\*   crates/database/db/src/write/create.rs persist,
\*     crates/database/db/src/write/doc.rs DbDocMutator::create_as (no
\*     embedding before an explicit transaction's async add) and
\*     crates/database/db/src/write/update.rs write_local (append owe_pending)
\*   crates/database/db/src/search/async_embedding/mod.rs owe_pending,
\*     replay_context
\*   crates/database/db/src/search/async_embedding/drain.rs prepare,
\*     drain_pending, write_vector
\*   crates/database/db/src/search/async_embedding/task.rs start_embedding_task,
\*     run_embedding_drain
\*   crates/engine/storage/src/keys/datastore/embedding_key.rs embedding_pending_log

EXTENDS Naturals

\* Append: a committed async write appends the queue record.
\* Requeue: a provider failure appends the record again instead of dropping it.
\* CheckVector: the drain compares the current vector with the one the write left.
\* CheckSource: the drain's write compares the source with the one it read.
\* Persist: a restart keeps the queue record.
CONSTANTS Append, Requeue, CheckVector, CheckSource, Persist

\* Each switch is on or off.
ASSUME Append \in BOOLEAN
ASSUME Requeue \in BOOLEAN
ASSUME CheckVector \in BOOLEAN
ASSUME CheckSource \in BOOLEAN
ASSUME Persist \in BOOLEAN

\* The source value the document holds, the vector it holds, the vector the
\* waiting records expect to find, how many records are owed, the provider's
\* state, the source the drain read for the answer it is about to write
\* ("idle" between drains), and whether the one restart happened.
VARIABLES source, vector, expected, pending, provider, read, restarted
\* History flags for each bug the RED configurations plant.
VARIABLES unwritten, lost, overwroteExplicit, lostOnRestart

\* Every variable, for stuttering and fairness.
vars == <<source, vector, expected, pending, provider, read, restarted,
          unwritten, lost, overwroteExplicit, lostOnRestart>>

\* The document starts at "old" with its old vector, and no async write is owed.
Init ==
  /\ source = "old"
  /\ vector = "old"
  /\ expected = "old"
  /\ pending = 0
  /\ provider = "fail"
  /\ read = "idle"
  /\ restarted = FALSE
  /\ unwritten = FALSE
  /\ lost = FALSE
  /\ overwroteExplicit = FALSE
  /\ lostOnRestart = FALSE

\* The source after the next write: "old" becomes "new", then "newer".
Next_source(s) == IF s = "old" THEN "new" ELSE "newer"

\* An async write commits a new source before any vector exists. Its queue
\* record is appended in the write's own transaction; the bug omits it. A
\* second write leaves two records owed for the one document.
AsyncWrite ==
  /\ source \in {"old", "new"}
  /\ source' = Next_source(source)
  /\ vector' = "none"
  /\ expected' = "none"
  /\ pending' = IF Append THEN pending + 1 ELSE pending
  /\ unwritten' = (unwritten \/ ~Append)
  /\ UNCHANGED <<provider, read, restarted, lost, overwroteExplicit, lostOnRestart>>

\* The caller explicitly sets a vector while a record still waits. The drain
\* must not later overwrite it with a generated vector.
ExplicitVector ==
  /\ source # "old"
  /\ vector' = "explicit"
  /\ UNCHANGED <<source, expected, pending, provider, read, restarted, unwritten,
                 lost, overwroteExplicit, lostOnRestart>>

\* The provider is unavailable to the drain: the record is requeued, or (the
\* bug) dropped.
ProviderFails ==
  /\ pending > 0
  /\ read = "idle"
  /\ provider = "fail"
  /\ pending' = IF Requeue THEN pending ELSE pending - 1
  /\ lost' = (lost \/ ~Requeue)
  /\ UNCHANGED <<source, vector, expected, provider, read, restarted, unwritten,
                 overwroteExplicit, lostOnRestart>>

\* The provider becomes available.
ProviderRecovers ==
  /\ pending > 0
  /\ provider' = "ok"
  /\ UNCHANGED <<source, vector, expected, pending, read, restarted, unwritten,
                 lost, overwroteExplicit, lostOnRestart>>

\* The drain reads the current source (`prepare`) and asks the provider for
\* it, outside any transaction.
DrainRead ==
  /\ pending > 0
  /\ provider = "ok"
  /\ read = "idle"
  /\ read' = source
  /\ UNCHANGED <<source, vector, expected, pending, provider, restarted, unwritten,
                 lost, overwroteExplicit, lostOnRestart>>

\* The drain writes the answer for the source it read (`write_vector`), in its
\* own transaction, and the record is done. With the checks, it writes only
\* if the source is still the one it read and the vector is still the one the
\* write left; otherwise it writes nothing (a newer write owes its own record).
DrainWrite ==
  /\ read # "idle"
  /\ pending' = pending - 1
  /\ read' = "idle"
  /\ IF (CheckSource /\ source # read) \/ (CheckVector /\ vector # expected)
     THEN /\ vector' = vector
          /\ UNCHANGED overwroteExplicit
     ELSE /\ vector' = read
          /\ overwroteExplicit' = (overwroteExplicit \/ vector = "explicit")
  /\ UNCHANGED <<source, expected, provider, restarted, unwritten, lost,
                 lostOnRestart>>

\* One restart: an answer in flight is lost, and the records stay, unless the
\* bug drops them.
Restart ==
  /\ ~restarted
  /\ restarted' = TRUE
  /\ read' = "idle"
  /\ pending' = IF Persist THEN pending ELSE 0
  /\ lostOnRestart' = (lostOnRestart \/ (~Persist /\ pending > 0))
  /\ UNCHANGED <<source, vector, expected, provider, unwritten, lost,
                 overwroteExplicit>>

\* The writer, the caller, the provider, the drain's two steps, or a restart.
Next == AsyncWrite \/ ExplicitVector \/ ProviderFails \/ ProviderRecovers \/
        DrainRead \/ DrainWrite \/ Restart

\* Promise: every variable keeps to its small range.
TypeOK ==
  /\ source \in {"old", "new", "newer"}
  /\ vector \in {"old", "new", "newer", "none", "explicit"}
  /\ expected \in {"old", "none"}
  /\ pending \in 0..2
  /\ provider \in {"fail", "ok"}
  /\ read \in {"idle", "old", "new", "newer"}
  /\ restarted \in BOOLEAN
  /\ unwritten \in BOOLEAN
  /\ lost \in BOOLEAN
  /\ overwroteExplicit \in BOOLEAN
  /\ lostOnRestart \in BOOLEAN

\* Promise: a generated vector is never the vector of a different source.
INV_NoStaleGenerated == vector \in {"none", "explicit"} \/ vector = source

\* Promise: an async write that committed with an empty vector owes a record.
INV_CommittedOwed == source # "old" /\ vector = "none" => pending > 0

\* Promise: provider failure never drops the queue record.
INV_NoLostOwed == ~lost

\* Promise: the drain never overwrites an explicitly supplied vector.
INV_NoExplicitOverwrite == ~overwroteExplicit

\* Promise: a restart never drops the queue record.
INV_RestartKeepsOwed == ~lostOnRestart

\* Promise: while the provider is available, every owed record is eventually drained.
LIVE_Drains == (pending > 0 /\ provider = "ok") ~> pending = 0

\* The only steps that change the state, with weak fairness for both drain steps.
Spec == Init /\ [][Next]_vars /\ WF_vars(DrainRead) /\ WF_vars(DrainWrite)

====
