---- MODULE AsyncEmbeddings ----
\* The story: an async write commits a document whose embedding field is
\* empty, appends one durable queue record in that same transaction, and
\* returns before asking the embedding provider. A drain reads the current
\* document later, asks the provider outside any transaction, and writes the
\* vector in its own transaction only if the source and the empty vector the
\* write left have not changed. A provider failure keeps the queue record for
\* another sweep, after a retry delay: a record that just failed is not asked
\* again until its delay has passed. A restart keeps the record too. The log
\* is bounded: an async write reserves room for each record before it appends
\* it, so a write that would take the pending count past Cap is refused (and
\* stores nothing) until the drain catches up.
\*
\* Who acts: one writer (who may write the source three times, so up to three
\* records are owed for one document), the provider, the drain, the clock
\* (whose tick ends a retry delay), and a restart. Another
\* caller may explicitly set the vector while a record waits. The drain reads
\* the source in one step and writes the vector in a later one, with the
\* provider asked in between, outside any transaction, so other writes can
\* land between the two.
\*
\* What must never happen: a generated vector belongs to an old source
\* (a write landed between the drain's read and its write); a
\* committed async write owes no queue record; a provider failure drops the
\* record; a restart drops the record; the drain overwrites a vector a
\* caller set explicitly; the provider is asked for a record still waiting
\* out its retry delay; or the log holds more than Cap records. Once the
\* provider is available and the drain and the clock are fair, the owed
\* records are finally drained, so a full log takes writes again.
\*
\* Code it models:
\*   crates/database/db/src/write/create.rs persist,
\*     crates/database/db/src/write/doc.rs DbDocMutator::create_as (no
\*     embedding before an explicit transaction's async add) and
\*     crates/database/db/src/write/update.rs write_local (append owe_pending)
\*   crates/database/db/src/search/async_embedding/mod.rs owe_pending,
\*     replay_context
\*   crates/database/db/src/search/async_embedding/backlog.rs Backlog::admit,
\*     retry_delay, is_due
\*   crates/database/db/src/search/async_embedding/requests.rs
\*     EmbeddingRequests::reserve, EmbeddingReservation
\*   crates/database/db/src/search/async_embedding/drain.rs plan, prepare,
\*     drain_pending, write_vector
\*   crates/database/db/src/search/async_embedding/task.rs start_embedding_task,
\*     run_embedding_drain
\*   crates/engine/storage/src/keys/datastore/embedding_key.rs embedding_pending_log,
\*     embedding_retry_log

EXTENDS Naturals

\* Append: a committed async write appends the queue record.
\* Requeue: a provider failure appends the record again instead of dropping it.
\* CheckVector: the drain compares the current vector with the one the write left.
\* CheckSource: the drain's write compares the source with the one it read.
\* Persist: a restart keeps the queue record.
\* Backoff: the drain asks only for records whose retry delay has passed.
\* Bounded: a write that would take the log past Cap records is refused.
\* Cap: how many records the log may hold.
CONSTANTS Append, Requeue, CheckVector, CheckSource, Persist, Backoff, Bounded, Cap

\* Each switch is on or off.
ASSUME Append \in BOOLEAN
ASSUME Requeue \in BOOLEAN
ASSUME CheckVector \in BOOLEAN
ASSUME CheckSource \in BOOLEAN
ASSUME Persist \in BOOLEAN
ASSUME Backoff \in BOOLEAN
ASSUME Bounded \in BOOLEAN
\* The cap is a positive count.
ASSUME Cap \in 1..3

\* The source value the document holds, the vector it holds, the vector the
\* waiting records expect to find, how many records are owed, the provider's
\* state, the source the drain read for the answer it is about to write
\* ("idle" between drains), whether the one restart happened, and whether the
\* owed records are due (FALSE while they wait out a retry delay).
VARIABLES source, vector, expected, pending, provider, read, restarted, due
\* History flags for each bug the RED configurations plant.
VARIABLES lost, overwroteExplicit, lostOnRestart, askedEarly

\* Every variable, for stuttering and fairness.
vars == <<source, vector, expected, pending, provider, read, restarted, due,
          lost, overwroteExplicit, lostOnRestart, askedEarly>>

\* The document starts at "old" with its old vector, and no async write is owed.
Init ==
  /\ source = "old"
  /\ vector = "old"
  /\ expected = "old"
  /\ pending = 0
  /\ provider = "fail"
  /\ read = "idle"
  /\ restarted = FALSE
  /\ due = TRUE
  /\ lost = FALSE
  /\ overwroteExplicit = FALSE
  /\ lostOnRestart = FALSE
  /\ askedEarly = FALSE

\* The source after the next write: "old" becomes "new", then "newer", then
\* "newest".
Next_source(s) == CASE s = "old" -> "new"
                    [] s = "new" -> "newer"
                    [] OTHER -> "newest"

\* Whether the log has room for one more record: always, without the bound.
HasRoom == ~Bounded \/ pending < Cap

\* An async write commits a new source before any vector exists. Its queue
\* record is appended in the write's own transaction; the bug omits it. A
\* second write leaves two records owed for the one document. The write's
\* reservation and append are one atomic step here, matching `Backlog::admit`
\* before the append; a write that is refused commits nothing, so it is the
\* absence of this step.
AsyncWrite ==
  /\ source \in {"old", "new", "newer"}
  /\ HasRoom
  /\ source' = Next_source(source)
  /\ vector' = "none"
  /\ expected' = "none"
  /\ pending' = IF Append THEN pending + 1 ELSE pending
  /\ UNCHANGED <<provider, read, restarted, due, lost, overwroteExplicit,
                 lostOnRestart, askedEarly>>

\* The caller explicitly sets a vector while a record still waits. The drain
\* must not later overwrite it with a generated vector.
ExplicitVector ==
  /\ source # "old"
  /\ vector' = "explicit"
  /\ UNCHANGED <<source, expected, pending, provider, read, restarted, due, lost,
                 overwroteExplicit, lostOnRestart, askedEarly>>

\* Whether the drain may ask for the owed records now: only once they are
\* due, unless the bug drops the delay.
MayAsk == ~Backoff \/ due

\* The provider is unavailable to the drain: the record is requeued to wait
\* out its retry delay, or (the bug) dropped. Asking for a record that was
\* still waiting is the bug the backoff guard prevents.
ProviderFails ==
  /\ pending > 0
  /\ read = "idle"
  /\ provider = "fail"
  /\ MayAsk
  /\ pending' = IF Requeue THEN pending ELSE pending - 1
  /\ due' = FALSE
  /\ lost' = (lost \/ ~Requeue)
  /\ askedEarly' = (askedEarly \/ ~due)
  /\ UNCHANGED <<source, vector, expected, provider, read, restarted,
                 overwroteExplicit, lostOnRestart>>

\* Time passes: a record's retry delay ends and it is due again.
Tick ==
  /\ ~due
  /\ due' = TRUE
  /\ UNCHANGED <<source, vector, expected, pending, provider, read, restarted,
                 lost, overwroteExplicit, lostOnRestart, askedEarly>>

\* The provider becomes available.
ProviderRecovers ==
  /\ pending > 0
  /\ provider' = "ok"
  /\ UNCHANGED <<source, vector, expected, pending, read, restarted, due, lost,
                 overwroteExplicit, lostOnRestart, askedEarly>>

\* The drain reads the current source (`prepare`) and asks the provider for
\* it, outside any transaction.
DrainRead ==
  /\ pending > 0
  /\ provider = "ok"
  /\ read = "idle"
  /\ MayAsk
  /\ read' = source
  /\ askedEarly' = (askedEarly \/ ~due)
  /\ UNCHANGED <<source, vector, expected, pending, provider, restarted, due, lost,
                 overwroteExplicit, lostOnRestart>>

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
  /\ UNCHANGED <<source, expected, provider, restarted, due, lost,
                 lostOnRestart, askedEarly>>

\* One restart: an answer in flight is lost, and the records stay, unless the
\* bug drops them.
Restart ==
  /\ ~restarted
  /\ restarted' = TRUE
  /\ read' = "idle"
  /\ pending' = IF Persist THEN pending ELSE 0
  /\ lostOnRestart' = (lostOnRestart \/ (~Persist /\ pending > 0))
  /\ UNCHANGED <<source, vector, expected, provider, due, lost,
                 overwroteExplicit, askedEarly>>

\* The writer, the caller, the provider, the clock, the drain's two steps, or
\* a restart.
Next == AsyncWrite \/ ExplicitVector \/ ProviderFails \/ Tick \/ ProviderRecovers \/
        DrainRead \/ DrainWrite \/ Restart

\* Promise: every variable keeps to its small range.
TypeOK ==
  /\ source \in {"old", "new", "newer", "newest"}
  /\ vector \in {"old", "new", "newer", "newest", "none", "explicit"}
  /\ expected \in {"old", "none"}
  /\ pending \in 0..3
  /\ provider \in {"fail", "ok"}
  /\ read \in {"idle", "old", "new", "newer", "newest"}
  /\ restarted \in BOOLEAN
  /\ due \in BOOLEAN
  /\ askedEarly \in BOOLEAN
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

\* Promise: the provider is never asked for a record still waiting out its
\* retry delay.
INV_NoAskBeforeDue == ~askedEarly

\* Promise: the log never holds more than Cap records.
INV_Bounded == pending <= Cap

\* Promise: while the provider is available, every owed record is eventually drained.
LIVE_Drains == (pending > 0 /\ provider = "ok") ~> pending = 0

\* Promise: a full log, once the provider is available, has room again.
LIVE_Readmits == (pending >= Cap /\ provider = "ok") ~> pending < Cap

\* The only steps that change the state, with weak fairness for both drain
\* steps and for the clock, so a retry delay always ends.
Spec == Init /\ [][Next]_vars /\ WF_vars(DrainRead) /\ WF_vars(DrainWrite) /\ WF_vars(Tick)

====
