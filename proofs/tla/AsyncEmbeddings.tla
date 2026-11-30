---- MODULE AsyncEmbeddings ----
\* The story: an async write commits a document whose embedding field is
\* empty, appends one durable queue record in that same transaction, and
\* returns before asking the embedding provider. A drain reads the current
\* document later, asks the provider outside any transaction, and writes the
\* vector in its own transaction only if the source and the empty vector the
\* write left have not changed. A provider failure keeps the queue record for
\* another sweep. A restart keeps the record too.
\*
\* Who acts: one writer, the provider, the drain, and a restart. Another
\* caller may explicitly set the vector while the record waits.
\*
\* What must never happen: a generated vector belongs to an old source; a
\* committed async write owes no queue record; a provider failure drops the
\* record; a restart drops the record; or the drain overwrites a vector a
\* caller set explicitly. Once the provider is available and the drain is
\* fair, the owed record is finally drained.
\*
\* Code it models:
\*   crates/database/db/src/write/create.rs persist and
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
\* Persist: a restart keeps the queue record.
CONSTANTS Append, Requeue, CheckVector, Persist

\* Each switch is on or off.
ASSUME Append \in BOOLEAN
ASSUME Requeue \in BOOLEAN
ASSUME CheckVector \in BOOLEAN
ASSUME Persist \in BOOLEAN

\* The source value the document holds, the vector it holds, and the vector the
\* waiting queue record expects to find.
VARIABLES source, vector, expected, pending, provider
\* History flags for each bug the RED configurations plant.
VARIABLES unwritten, lost, overwroteExplicit, lostOnRestart

\* Every variable, for stuttering and fairness.
vars == <<source, vector, expected, pending, provider,
          unwritten, lost, overwroteExplicit, lostOnRestart>>

\* The document starts at "old" with its old vector, and no async write is owed.
Init ==
  /\ source = "old"
  /\ vector = "old"
  /\ expected = "old"
  /\ pending = FALSE
  /\ provider = "fail"
  /\ unwritten = FALSE
  /\ lost = FALSE
  /\ overwroteExplicit = FALSE
  /\ lostOnRestart = FALSE

\* An async write commits the new source before any vector exists. The queue
\* record is appended in the write's own transaction; the bug omits it.
AsyncWrite ==
  /\ source = "old"
  /\ source' = "new"
  /\ vector' = "none"
  /\ expected' = "none"
  /\ pending' = Append
  /\ unwritten' = (unwritten \/ ~Append)
  /\ UNCHANGED <<provider, lost, overwroteExplicit, lostOnRestart>>

\* The caller explicitly sets a vector while the record still waits. The drain
\* must not later overwrite it with a generated vector.
ExplicitVector ==
  /\ source = "new"
  /\ vector' = "explicit"
  /\ UNCHANGED <<source, expected, pending, provider, unwritten, lost,
                 overwroteExplicit, lostOnRestart>>

\* The provider is unavailable to the drain.
ProviderFails ==
  /\ pending
  /\ provider = "fail"
  /\ provider' = "fail"
  /\ pending' = IF Requeue THEN TRUE ELSE FALSE
  /\ lost' = IF Requeue THEN lost ELSE TRUE
  /\ UNCHANGED <<source, vector, expected, unwritten, overwroteExplicit,
                 lostOnRestart>>

\* The provider becomes available.
ProviderRecovers ==
  /\ pending
  /\ provider' = "ok"
  /\ UNCHANGED <<source, vector, expected, pending, unwritten, lost,
                 overwroteExplicit, lostOnRestart>>

\* The drain runs with an answer available. With the check, it writes only if
\* the current vector is still the one the record expected. Without it, an
\* explicit vector is overwritten by the stale answer.
Drain ==
  /\ pending
  /\ provider = "ok"
  /\ pending' = FALSE
  /\ IF CheckVector /\ vector # expected
     THEN /\ vector' = vector
          /\ UNCHANGED overwroteExplicit
     ELSE /\ vector' = source
          /\ overwroteExplicit' = (overwroteExplicit \/ (vector = "explicit" /\ ~CheckVector))
  /\ UNCHANGED <<source, expected, provider, unwritten, lost, lostOnRestart>>

\* A restart keeps the record, unless the bug drops it.
Restart ==
  /\ pending' = IF Persist THEN pending ELSE FALSE
  /\ lostOnRestart' = IF Persist THEN lostOnRestart ELSE (lostOnRestart \/ pending)
  /\ UNCHANGED <<source, vector, expected, provider, unwritten, lost,
                 overwroteExplicit>>

\* The writer, the caller, the provider, the drain, or a restart.
Next == AsyncWrite \/ ExplicitVector \/ ProviderFails \/ ProviderRecovers \/
        Drain \/ Restart

\* Promise: every variable keeps to its small range.
TypeOK ==
  /\ source \in {"old", "new"}
  /\ vector \in {"old", "new", "none", "explicit"}
  /\ expected \in {"old", "new", "none"}
  /\ pending \in BOOLEAN
  /\ provider \in {"fail", "ok"}
  /\ unwritten \in BOOLEAN
  /\ lost \in BOOLEAN
  /\ overwroteExplicit \in BOOLEAN
  /\ lostOnRestart \in BOOLEAN

\* Promise: a generated vector is never the vector of a different source.
INV_NoStaleGenerated == vector \in {"none", "explicit"} \/ vector = source

\* Promise: an async write that committed with an empty vector owes a record.
INV_CommittedOwed == source = "new" /\ vector = "none" => pending

\* Promise: provider failure never drops the queue record.
INV_NoLostOwed == ~lost

\* Promise: the drain never overwrites an explicitly supplied vector.
INV_NoExplicitOverwrite == ~overwroteExplicit

\* Promise: a restart never drops the queue record.
INV_RestartKeepsOwed == ~lostOnRestart

\* Promise: while the provider is available, an owed record is eventually drained.
LIVE_Drains == (pending /\ provider = "ok") ~> ~pending

\* The only steps that change the state, with weak fairness for the drain.
Spec == Init /\ [][Next]_vars /\ WF_vars(Drain)

====
