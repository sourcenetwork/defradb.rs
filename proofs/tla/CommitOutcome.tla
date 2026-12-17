---------------------------- MODULE CommitOutcome ----------------------------
\* The story. A client asks the node to commit a transaction. The storage
\* engine either refuses the commit before it applies anything (a conflict, a
\* stall, a closed handle, or a store already latched by an earlier failed log
\* sync) or starts to apply it. Once it has started, it may finish, or it may
\* fail part way: an I/O error while the log record is synced. After such a
\* failure the record may or may not be on disk, and nobody can tell until the
\* node reads it back after a restart.
\*
\* The node answers the commit with what it knows: committed, aborted, or
\* indeterminate. It also remembers that answer for a while (the registry's
\* retained outcome), so a client that lost the answer can ask again, and a
\* second commit of the same transaction finds `transaction not found` with
\* the retained outcome attached. The retained entry can expire.
\*
\* The client sends a write again only when the answer says the server never
\* ran it (`aborted`), or when its connection never opened. A commit is sent
\* once whatever the answer: a second attempt commits nothing and answers
\* `transaction not found`, which would replace the class the caller needs.
\* An answer whose status alone says "try later" (a 503 or a 429 with no
\* outcome) tells the client nothing about the commit: it concludes nothing,
\* and it does not send the write again either.
\*
\* What must never happen: the client concludes "aborted" while the write is
\* on disk (it would run it again and apply it twice), or concludes
\* "committed" while it is not. And a refusal is always reported as aborted,
\* so a caller can safely run a refused transaction again.
\*
\* Models crates/engine/storage/src/backends/regolith/transaction.rs
\* (commit_failure, refused_before_apply, including regolith's typed
\* WalLatched refusal),
\* crates/engine/storage/src/corekv/errors.rs (Error::at_commit,
\* Error::commit_outcome), crates/engine/query/src/txn/registry.rs
\* (WriteOutcome::of_commit, the one conversion to the wire),
\* crates/engine/query/src/error.rs (QueryError::commit_outcome preserves the
\* wrapped TransactionError::commit_outcome),
\* crates/database/db/src/txn/owner/mod.rs (Outcome::of),
\* crates/database/db/src/txn/registry/lifecycle.rs (commit_as,
\* commit_unavailable, outcome_as),
\* crates/entry-points/defra-node/src/lib.rs (refused_transaction),
\* crates/surfaces/http/src/error.rs (HttpError::with_commit_outcome, the one
\* classifier), crates/surfaces/http/src/handlers/graphql/transactions.rs
\* (commit_error_response) and
\* crates/entry-points/cli/src/commands/client/http_client/mod.rs
\* (HttpClient::outcome_allows_retry, HttpClient::extract_error,
\* HttpClient::reply_error, HttpClient::may_follow_a_commit,
\* HttpClient::unread_body, HttpClient::send_error) and
\* crates/building-blocks/net/src/http/error.rs (Error::from_client,
\* Error::is_connect).
EXTENDS Naturals, TLC

\* Each constant is one guard of the design; a RED configuration flips one.
\* ClassifyFailure: a failure after the engine started applying is reported
\*   indeterminate (FALSE: reported aborted, the old behaviour).
\* RetainFailure: the registry retains indeterminate for such a failure
\*   (FALSE: it retains aborted, the old lifecycle).
\* NotFoundSaysUnknown: a commit of a transaction the registry no longer holds
\*   answers aborted only when an abort is retained (FALSE: always aborted).
\* ReportRefusal: a refusal before applying is reported aborted (FALSE:
\*   reported indeterminate, which is safe but useless to the caller).
\* ResendOnAbortedOnly: a write is sent again only when the answer says
\*   aborted, or the connection never opened (FALSE: any transient status or
\*   lost answer is resent, applying a write that landed twice).
\* LostReplyUnknown: a client whose write got no answer it can read (a 408
\*   or a 5xx other than 503 with no outcome, a timeout after the request was
\*   sent, a body cut off whatever its status) concludes indeterminate
\*   (FALSE: it concludes aborted and may run it again).
\* UnmarkedSaysNothing: a client whose write was answered a 503 or a 429
\*   with no outcome concludes nothing and does not send it again (FALSE: it
\*   takes the bare status for a refusal and concludes aborted).
\* CommitSentOnce: a commit is sent once, whatever its answer (FALSE: an
\*   aborted commit is sent again, and the caller learns only
\*   `transaction not found`, never the class of the commit it sent).
\* SentOnDispatch: the client counts the write as sent from the moment the
\*   server can run it, so only a connection that never opened looks unsent
\*   (FALSE: a failure after the request went out, while the server applies
\*   it, is taken for a connection that never opened, and the write is sent
\*   again).
CONSTANTS ClassifyFailure, RetainFailure, NotFoundSaysUnknown, ReportRefusal,
          ResendOnAbortedOnly, LostReplyUnknown, UnmarkedSaysNothing,
          CommitSentOnce, SentOnDispatch

\* phase: where the commit is: "open", "applying", "refused" or "done".
\* durable: whether the transaction's writes are on disk.
\* reported: the answer the first commit sent ("none" before it ends).
\* retained: what the registry remembers ("none" before, or after expiry).
\* belief: what the client concluded ("none" until it concludes something).
\* sent: whether the client knows the write reached the server.
\* resends: how many times the client sent the write again.
\* applied: how many copies of the write the store holds: the first one, and
\*   a resent one.
VARIABLES phase, durable, reported, retained, belief, sent, resends, applied

\* Every variable, for stuttering steps.
vars == <<phase, durable, reported, retained, belief, sent, resends, applied>>

\* The answers a commit can carry, "none" for no answer yet, and "notfound"
\* for a repeated commit's answer, which names no class of the first commit.
Answers == {"none", "committed", "aborted", "indeterminate", "notfound"}

\* Nothing has happened: the transaction is open and nothing is on disk.
Init == /\ phase = "open"
        /\ durable = FALSE
        /\ reported = "none"
        /\ retained = "none"
        /\ belief = "none"
        /\ sent = FALSE
        /\ resends = 0
        /\ applied = 0

\* The engine refuses the commit before applying anything: nothing lands. A
\* store already latched by an earlier failed log sync refuses here too, with
\* regolith's typed `WalLatched` error. The answer and the retained outcome
\* both say aborted (or, in the RED configuration that drops ReportRefusal,
\* indeterminate).
Refuse == /\ phase = "open"
          /\ phase' = "refused"
          /\ sent' = TRUE
          /\ reported' = IF ReportRefusal THEN "aborted" ELSE "indeterminate"
          /\ retained' = reported'
          /\ UNCHANGED <<durable, belief, resends, applied>>

\* The engine starts to apply the commit: from here on it may land. The
\* request is on the server, so the client counts it as sent (or, in the RED
\* configuration that drops SentOnDispatch, still takes it for unsent).
Apply == /\ phase = "open"
         /\ phase' = "applying"
         /\ sent' = SentOnDispatch
         /\ UNCHANGED <<durable, reported, retained, belief, resends, applied>>

\* The engine finishes: the writes are on disk and the answer says so.
Succeed == /\ phase = "applying"
           /\ phase' = "done"
           /\ durable' = TRUE
           /\ sent' = TRUE
           /\ reported' = "committed"
           /\ retained' = "committed"
           /\ applied' = applied + 1
           /\ UNCHANGED <<belief, resends>>

\* The engine fails part way: the record may or may not have reached disk,
\* so both futures are explored. A commit task the node cuts off, or that
\* panics or runs out of time, is this step too: the commit may have started.
\* The answer and the retained outcome follow the ClassifyFailure and
\* RetainFailure guards.
Fail == /\ phase = "applying"
        /\ phase' = "done"
        /\ durable' \in {TRUE, FALSE}
        /\ sent' = TRUE
        /\ reported' = IF ClassifyFailure THEN "indeterminate" ELSE "aborted"
        /\ retained' = IF RetainFailure THEN "indeterminate" ELSE "aborted"
        /\ applied' = IF durable' THEN applied + 1 ELSE applied
        /\ UNCHANGED <<belief, resends>>

\* Whether the commit has ended, with an answer and a retained outcome.
Ended == phase \in {"refused", "done"}

\* The registry forgets the transaction after its idle age.
Expire == /\ Ended
          /\ retained # "none"
          /\ retained' = "none"
          /\ UNCHANGED <<phase, durable, reported, belief, sent, resends,
                         applied>>

\* The client reads the first commit's answer and believes it.
Hear == /\ Ended
        /\ belief' = reported
        /\ UNCHANGED <<phase, durable, reported, retained, sent, resends,
                       applied>>

\* The client lost the answer and asks for the outcome: it learns what is
\* retained, or "unknown" (no conclusion) once the entry expired.
Ask == /\ Ended
       /\ belief' = IF retained = "none" THEN "none" ELSE retained
       /\ UNCHANGED <<phase, durable, reported, retained, sent, resends,
                      applied>>

\* The answer a second commit of the transaction gets: `transaction not
\* found`, aborted only when an abort is retained, indeterminate otherwise
\* (or always aborted, in the RED configuration that drops the guard).
NotFoundAnswer == IF retained = "aborted" \/ ~NotFoundSaysUnknown
                  THEN "aborted"
                  ELSE "indeterminate"

\* A caller commits the transaction again on its own (a script that lost the
\* answer) and believes the not-found answer, whose class follows the
\* NotFoundSaysUnknown guard. Models
\* crates/database/db/src/txn/registry/lifecycle.rs (commit_unavailable).
Recommit == /\ Ended
            /\ belief' = NotFoundAnswer
            /\ UNCHANGED <<phase, durable, reported, retained, sent, resends,
                           applied>>

\* The client sends the commit again by itself after it was answered, so the
\* caller gets the repeated commit's `transaction not found` in place of its
\* own commit's answer. The guard refuses this step: a commit is sent once
\* (`HttpClient::tx_commit` allows no retry). The RED configuration that drops
\* CommitSentOnce lets it happen, and the caller loses its commit's answer.
ResendCommit == /\ ~CommitSentOnce
                /\ Ended
                /\ belief' = "notfound"
                /\ UNCHANGED <<phase, durable, reported, retained, sent, resends,
                               applied>>

\* The answer never reaches the client in a form it can read: a 408, or a
\* 5xx other than 503, with no outcome; a timeout after the request was
\* sent; or a body cut off part way, whatever its status, a 503's included.
\* This can happen at any phase, even before the engine starts, because the
\* server keeps running a request whose wait timed out. The server's own
\* commit bound is this step too: it answers 503 `indeterminate` and lets
\* the commit run on. The client concludes indeterminate (or, in the RED
\* configuration that drops LostReplyUnknown, aborted). Models
\* crates/entry-points/cli/src/commands/client/http_client/mod.rs
\* (HttpClient::reply_error, HttpClient::unread_body) and
\* crates/surfaces/http/src/server.rs (the commit bound's answer).
LoseReply == /\ belief' = IF LostReplyUnknown THEN "indeterminate" ELSE "aborted"
             /\ UNCHANGED <<phase, durable, reported, retained, sent, resends,
                            applied>>

\* The answer is a 503 or a 429 that carries no outcome: a bare "try later".
\* No write path of the node answers one (admission queues a request rather
\* than refuse it), but something in front of the node may, at any phase.
\* The status says nothing of the commit, so the client concludes nothing
\* ("none"); and since an answer came back, the request reached a server,
\* so the client counts it as sent and the resend rule keeps it from
\* sending it again. In the RED configuration that drops
\* UnmarkedSaysNothing, the client reads the bare status as a refusal and
\* concludes aborted. Models
\* crates/entry-points/cli/src/commands/client/http_client/mod.rs
\* (HttpClient::may_follow_a_commit, which leaves 503 out of what may
\* follow a commit, and HttpClient::outcome_allows_retry).
HearUnmarked == /\ belief' = IF UnmarkedSaysNothing THEN "none" ELSE "aborted"
                /\ sent' = TRUE
                /\ UNCHANGED <<phase, durable, reported, retained, resends,
                               applied>>

\* The client sends the write again. The rule is #3587's: only an answer that
\* says the server did not run it (`aborted`), or a connection that never
\* opened, allows it (or, in the RED configuration that drops
\* ResendOnAbortedOnly, any lost answer does, and a write that landed is
\* applied twice). A resend of a write the server never got is that same
\* write, which Apply then runs; a resend of one the server has is a second
\* copy, and it lands whatever the first one does. Models
\* HttpClient::outcome_allows_retry and HttpClient::send_error.
Resend == /\ resends < 1
          /\ (\/ ~ResendOnAbortedOnly
              \/ belief = "aborted"
              \/ ~sent)
          /\ resends' = resends + 1
          /\ applied' = IF phase = "open" THEN applied ELSE applied + 1
          /\ UNCHANGED <<phase, durable, reported, retained, belief, sent>>

\* Any one step, by the engine, the registry or the client.
Next == Refuse \/ Apply \/ Succeed \/ Fail \/ Expire \/ Hear \/ Ask \/ Recommit
        \/ ResendCommit \/ LoseReply \/ HearUnmarked \/ Resend

\* The whole behaviour: start in Init, then take any steps.
Spec == Init /\ [][Next]_vars

\* Every variable keeps a value from its intended set.
TypeOK == /\ phase \in {"open", "applying", "refused", "done"}
          /\ durable \in BOOLEAN
          /\ reported \in Answers
          /\ retained \in Answers
          /\ belief \in Answers
          /\ sent \in BOOLEAN
          /\ resends \in 0..1
          /\ applied \in 0..2

\* A client that concludes "aborted" can run the transaction again safely:
\* nothing it wrote is on disk.
INV_AbortedMeansNothingLanded == belief = "aborted" => ~durable

\* A client that concludes "committed" has its writes on disk.
INV_CommittedMeansLanded == belief = "committed" => durable

\* A refusal before applying is answered aborted, so the caller may retry.
INV_RefusalIsAborted == phase = "refused" => reported = "aborted"

\* A write is never applied twice: a resend only follows an answer that says
\* the server did not run it, or a connection that never opened.
INV_NoDoubleApply == applied <= 1

\* The caller learns what its own commit did, never a repeated commit's
\* `transaction not found`.
INV_CommitAnswerIsKept == belief # "notfound"
=============================================================================
