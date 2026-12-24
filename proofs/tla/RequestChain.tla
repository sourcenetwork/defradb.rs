---- MODULE RequestChain ----
\* The story. One request creates two documents in a collection under a
\* policy, one after the other, and the second links to the first through a
\* `@policy(relation:)` field. Each create is an operation of the policy's
\* log, recorded in the request's transaction, and it counts only if it has
\* seen, in its causal past, the create of the document it links to. Another
\* request creates a document at the same time.
\*
\* An operation is signed outside the transaction, so an attempt that needs
\* one asks for it and ends, a wave signs what was asked, and the attempt runs
\* again. One pass of an attempt asks for every operation it misses before it
\* ends, so the second create is asked for before the first is signed. That is
\* why the second create names the first by its request (`After::Operation`),
\* not by heads, and the wave signs it after the first, on the first's CID: the
\* operations of one request form a chain. Every request an attempt builds is
\* kept in the memo under its document and its predecessor, so a later attempt
\* finds the same requests and their answers, and nothing is signed twice. An
\* attempt can also abort on a conflict (here: the other request committed
\* first) and run again.
\*
\* What must never happen:
\*   - a create that links to a document created earlier in the same request
\*     has not seen that create, so it is refused (INV_EarlierLinkSeen);
\*   - an operation of the request, other than its first, is not on the one
\*     before it (INV_Chain);
\*   - the request leaves more than one head of its own (INV_OneHeadPerRequest);
\*   - an operation is signed twice (INV_SignedOnce);
\*   - a create that links to a document the same request creates after it
\*     counts (INV_LaterLinkRefused).
\* What must happen: the request ends, committed or refused (LIVE_Ends).
\*
\* Rust: crates/database/db/src/access/relationships/chain.rs request (the
\* predecessor, the memo key of a document and its predecessor, After::Heads
\* and After::Operation), Wave::ready and Wave::sign (signing in chain order);
\* crates/database/db/src/access/relationships/create.rs DB::record_create
\* (recorded and judged in the create's transaction, refused when the log does
\* not count it); crates/database/db/src/write/prepare.rs (an attempt notes
\* every miss of a pass before the wave answers them).
\* Tests of the same behaviour:
\* crates/database/db/tests/access/request_chain.rs
\* tools/integration-test/tests/testo/acp/dac/create_gate/request_chain.rs
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Order,      \* the request's creates in the order it names them, a sequence of two documents
  LinkOf,     \* [document -> document or "none"]: the document each create links to
  Chain,      \* TRUE: a later create names the earlier by its request (the design); FALSE: on the heads it reads
  Memo,       \* TRUE: a request's forms are kept across attempts (the design); FALSE: built anew each attempt
  MaxAborts   \* how many times the request's attempt may abort on a conflict

\* The other request's one document.
Other == "q"
\* The documents the request creates.
Docs == {Order[i] : i \in 1..Len(Order)}
\* No link: a create that links to nothing.
None == "none"
\* No predecessor: the key the first form of an attempt is built after.
NoKey == <<>>
\* The request's two creates are different documents, and a link names one of them or none.
ASSUME Len(Order) = 2 /\ Order[1] # Order[2] /\ Other \notin Docs
ASSUME \A d \in Docs : LinkOf[d] \in Docs \cup {None}
ASSUME Chain \in BOOLEAN /\ Memo \in BOOLEAN /\ MaxAborts \in Nat

VARIABLES
  log,       \* the committed operations: records [doc, parents] (an operation is its doc and parents)
  qDone,     \* the other request has committed
  status,    \* the request: "running", "committed" or "refused"
  attempt,   \* the request's attempt number
  pos,       \* the next create the current pass looks at, an index into Order
  last,      \* the memo key of the form the current pass asked for last, or NoKey
  forms,     \* the memo: [key -> the form kept under it], a key being <<doc, previous key, nonce>>
  signed,    \* [key -> the operation the wave signed for it]
  signings,  \* how many operations the wave has signed for each document
  recorded,  \* the operations the current attempt recorded in its transaction
  missed,    \* the current pass asked for a form that is not signed yet
  readHeads  \* the heads the current attempt's transaction read

\* Every variable, for stuttering steps.
vars == <<log, qDone, status, attempt, pos, last, forms, signed, signings, recorded, missed, readHeads>>

\* The heads of a set of operations: those no other one names as a parent.
HeadsOf(S) == {o \in S : \A p \in S : o \notin p.parents}
\* The operations an operation has seen, itself included, following parents
\* n times (three operations at most, so three is enough).
RECURSIVE Past(_, _)
Past(o, n) == IF n = 0 THEN {o} ELSE {o} \cup UNION {Past(p, n - 1) : p \in o.parents}
\* The documents whose creates operation o has seen.
SeenDocs(o) == {p.doc : p \in Past(o, 3)}
\* The nonce a form is built under: none when forms are kept, the attempt otherwise.
Nonce == IF Memo THEN 0 ELSE attempt

\* At the start nothing is logged, nothing asked, and the request's first
\* attempt has read the empty log's heads.
Init ==
  /\ log = {}                 \* nothing committed
  /\ qDone = FALSE            \* the other request has not committed
  /\ status = "running"       \* the request runs
  /\ attempt = 0              \* its first attempt
  /\ pos = 1                  \* at its first create
  /\ last = NoKey             \* having asked for nothing
  /\ forms = <<>>             \* an empty memo, as a function on no keys
  /\ signed = <<>>            \* nothing signed
  /\ signings = [d \in Docs |-> 0] \* no signature per document
  /\ recorded = {}            \* nothing recorded in the transaction
  /\ missed = FALSE           \* no miss yet
  /\ readHeads = {}           \* the heads it read

\* A function extended with one more key.
Extend(f, k, v) == [x \in DOMAIN f \cup {k} |-> IF x = k THEN v ELSE f[x]]

\* The current pass looks at create Order[pos]: it finds its form in the memo,
\* or builds one: on the heads the transaction reads when it has no
\* predecessor or (the mutant) always, else after its predecessor's
\* operation, by its signed CID if the wave signed it already. It then asks
\* for it; signed, the operation is recorded in the transaction; not yet, the
\* pass notes the miss and goes on.
Ask ==
  /\ status = "running" /\ pos <= Len(Order)                     \* a create is left in this pass
  /\ LET d == Order[pos]                                          \* the document it creates
         k == <<d, last, Nonce>>                                  \* its memo key
         heads == HeadsOf(readHeads \cup recorded)                \* what the transaction reads
         built == IF last = NoKey \/ ~Chain
                  THEN [on |-> "heads", heads |-> heads, key |-> NoKey] \* on the heads
                  ELSE IF last \in DOMAIN signed
                       THEN [on |-> "heads", heads |-> {signed[last]}, key |-> NoKey] \* on the predecessor's CID
                       ELSE [on |-> "op", heads |-> {}, key |-> last] \* after the predecessor's request
     IN /\ forms' = IF k \in DOMAIN forms THEN forms ELSE Extend(forms, k, built) \* kept, or built and kept
        /\ last' = k                                              \* it becomes the predecessor
        /\ IF k \in DOMAIN signed
           THEN /\ recorded' = recorded \cup {signed[k]}          \* answered: recorded
                /\ UNCHANGED missed
           ELSE /\ missed' = TRUE                                 \* not yet: a miss
                /\ UNCHANGED recorded
  /\ pos' = pos + 1                                               \* the next create
  /\ UNCHANGED <<log, qDone, status, attempt, signed, signings, readHeads>>

\* The wave signs the form under key k, once its place is known: on heads, or
\* after an operation already signed. Its operation is its document on those
\* parents.
Sign(k) ==
  /\ k \in DOMAIN forms /\ k \notin DOMAIN signed                 \* asked and not signed
  /\ LET f == forms[k]                                            \* the form
         parents == IF f.on = "heads" THEN f.heads
                    ELSE IF f.key \in DOMAIN signed THEN {signed[f.key]} ELSE {} \* its parents
     IN /\ IF f.on = "heads" THEN TRUE ELSE f.key \in DOMAIN signed \* its place is known
        /\ signed' = Extend(signed, k, [doc |-> k[1], parents |-> parents]) \* signed
        /\ signings' = [signings EXCEPT ![k[1]] = @ + 1]          \* one more for its document
  /\ UNCHANGED <<log, qDone, status, attempt, pos, last, forms, recorded, missed, readHeads>>

\* A fresh attempt: a new transaction reads the log's heads; the memo stays.
Fresh(n) ==
  /\ attempt' = n /\ pos' = 1 /\ last' = NoKey                    \* from the first create
  /\ recorded' = {} /\ missed' = FALSE                            \* an empty transaction
  /\ readHeads' = HeadsOf(log)                                    \* reading the log as it is now

\* The pass is over with a miss: the attempt ends, and the request runs it
\* again once the wave answered (the wave's steps are Sign).
EndWithMiss ==
  /\ status = "running" /\ pos > Len(Order) /\ missed             \* a pass with a miss is over
  /\ attempt < MaxAborts + 2                                      \* a bound on attempts for TLC
  /\ \A k \in DOMAIN forms : k \in DOMAIN signed                  \* the wave answered every request
  /\ Fresh(attempt + 1)
  /\ UNCHANGED <<log, qDone, status, forms, signed, signings>>

\* The pass is over with every operation recorded: the transaction judges
\* each create in the log with its own operations, and commits, or is
\* refused when one does not count. A create counts when it has seen the
\* create of the document it links to.
Finish ==
  /\ status = "running" /\ pos > Len(Order) /\ ~missed            \* a full pass
  /\ (readHeads = HeadsOf(log))                                   \* no conflict: what it read still holds
  /\ LET counts == \A o \in recorded : LinkOf[o.doc] = None \/ LinkOf[o.doc] \in SeenDocs(o)
     IN IF counts
        THEN /\ log' = log \cup recorded /\ status' = "committed" \* committed
        ELSE /\ status' = "refused" /\ UNCHANGED log              \* refused, nothing stored
  /\ UNCHANGED <<qDone, attempt, pos, last, forms, signed, signings, recorded, missed, readHeads>>

\* The other request commits its create on the heads it reads.
QCommits ==
  /\ ~qDone /\ qDone' = TRUE                                      \* once
  /\ log' = log \cup {[doc |-> Other, parents |-> HeadsOf(log)]}  \* its operation
  /\ UNCHANGED <<status, attempt, pos, last, forms, signed, signings, recorded, missed, readHeads>>

\* The request's attempt aborts: the other request's commit changed the heads
\* it read, so its commit conflicts, and it runs again.
Abort ==
  /\ status = "running" /\ readHeads # HeadsOf(log)               \* what it read changed
  /\ attempt < MaxAborts + 2                                      \* a bound on attempts for TLC
  /\ Fresh(attempt + 1)
  /\ UNCHANGED <<log, qDone, status, forms, signed, signings>>

\* Any step.
Next == Ask \/ EndWithMiss \/ Finish \/ QCommits \/ Abort \/ \E k \in DOMAIN forms : Sign(k)

\* Every behaviour, with every step that can go on going on in the end.
Spec == Init /\ [][Next]_vars /\ WF_vars(Ask) /\ WF_vars(EndWithMiss) /\ WF_vars(Finish)
          /\ WF_vars(Abort) /\ WF_vars(\E k \in DOMAIN forms : Sign(k))

\* The request's committed operation for document d.
OpOf(d) == CHOOSE o \in log : o.doc = d

\* Promise: a create linking to a document created earlier in the same request
\* is never refused for it.
INV_EarlierLinkSeen ==
  (\A i \in 1..Len(Order) : LinkOf[Order[i]] \in {Order[j] : j \in 1..(i - 1)} \cup {None})
    => status # "refused"

\* Promise: once committed, the request's second operation is on its first.
INV_Chain == status = "committed" => OpOf(Order[2]).parents = {OpOf(Order[1])}

\* Promise: once committed, the request's operations have one head among
\* themselves: they add one head to the log, which a later request may then
\* build on.
INV_OneHeadPerRequest ==
  status = "committed" => Cardinality(HeadsOf({o \in log : o.doc \in Docs})) = 1

\* Promise: no document's operation is signed twice.
INV_SignedOnce == \A d \in Docs : signings[d] <= 1

\* Promise: a create linking to a document the same request creates after it
\* never commits.
INV_LaterLinkRefused ==
  (\E i \in 1..Len(Order) : LinkOf[Order[i]] \in {Order[j] : j \in (i + 1)..Len(Order)})
    => status # "committed"

\* Promise: the request ends.
LIVE_Ends == <>(status \in {"committed", "refused"})
====
