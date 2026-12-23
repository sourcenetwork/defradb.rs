---- MODULE GraphqlGetReadOnly ----
\* The story: a client sends a GraphQL request to a node as `GET /graphql`,
\* with a document (the `query` parameter) and maybe an `operationName`.
\* HTTP calls a GET safe: it changes nothing, so it may be sent again. The
\* node and its HTTP client both lean on that. When the node stops while a
\* GET runs, the node's admission middleware answers it 503 with no
\* `outcome` (a bare 503), and the client sends a GET again after a bare 503.
\*
\* Who acts: the client, which sends the GET and sends it again after a bare
\* 503; the node's GET handler, which checks the document and then runs it;
\* the node itself, which may stop once while the GET runs and then come
\* back. The document and the operationName are chosen up front from every
\* small document of one or two operations, so the model tries them all.
\*
\* What happens: the handler first asks whether the document could run a
\* mutation: any mutation it holds when no operationName is given, else a
\* mutation the operationName names. If so it answers 400 with outcome
\* `aborted` and runs nothing. Otherwise the executor picks the operations to
\* run the way it does for every request, and runs them.
\*
\* What must never happen: a GET writes a document; a bare 503 goes to a GET
\* that wrote, so the client sends a write twice; an `aborted` refusal goes
\* to a GET that wrote; a document the executor answers with reads alone is
\* refused.
\*
\* Code it models:
\*   crates/surfaces/http/src/handlers/graphql/query.rs graphql_get  the
\*     refusal, the first thing the handler does
\*   crates/surfaces/http/src/error.rs HttpError::write_aborted  the
\*     refusal's outcome, `aborted`
\*   crates/surfaces/http/src/handlers/graphql/query.rs selects_mutation
\*     which operations the refusal counts, read with the executor's parser
\*   crates/engine/query/src/query_parse/parser.rs parse_document and
\*     parse_request_document  how the executor reads the document and
\*     which of its operations it runs
\*   crates/surfaces/http/src/server.rs Server::router  the admission
\*     middleware: a safe method's 503 carries no outcome
\*   crates/entry-points/cli/src/commands/client/http_client/mod.rs
\*     HttpClient::send_with_retries  a read is sent again after a 503
\*
\* Left out: subscriptions over GET (the executor answers them with an
\* error), the introspection path (it runs against a schema that only
\* describes the collections, and writes nothing), variables, permissions and
\* fragments; none of them changes which operation runs.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Guarded,        \* TRUE when graphql_get checks the document at all
  NoNameRefuses,  \* TRUE when, with no operationName, every mutation counts
  NameMatched,    \* TRUE when, with an operationName, only the mutations it names count
  SameParser,     \* TRUE when the check reads the document with the executor's parser
  GuardFirst,     \* TRUE when the check answers before the executor runs
  MaxSends        \* how many times the client may send the GET

\* Each switch is a yes or no; the client sends the GET at least once.
ASSUME /\ Guarded \in BOOLEAN
       /\ NoNameRefuses \in BOOLEAN
       /\ NameMatched \in BOOLEAN
       /\ SameParser \in BOOLEAN
       /\ GuardFirst \in BOOLEAN
       /\ MaxSends \in Nat \ {0}

\* The name of an anonymous operation, and the operationName of a request
\* that gives none.
NoName == "none"

\* The names a named operation, or an operationName, can carry.
Names == {"A", "B"}

\* One operation of a document: a query or a mutation, named or not.
Ops == [kind : {"query", "mutation"}, name : Names \cup {NoName}]

\* The operations of a document, in order: one or two of them.
Bodies == UNION {[1..n -> Ops] : n \in 1..2}

\* How a document is written: "plain" text every GraphQL parser reads,
\* "edge" text the executor's parser reads and a stricter parser would not
\* (only a planted second parser tells them apart), and "broken" text no
\* parser reads.
Syntaxes == {"plain", "edge", "broken"}

\* Every document the client may send.
Docs == [ops : Bodies, syntax : Syntaxes]

\* What the client may give as operationName: a name, or none at all.
OpNames == Names \cup {NoName}

\* The executor reads the document unless its text is broken
\* (parse_document).
ExecParses(d) == d.syntax # "broken"

\* The check reads the document with the executor's parser
\* (graphql_parser::parse_query in both); the planted second parser also
\* fails on "edge" text.
GuardParses(d) == IF SameParser THEN ExecParses(d) ELSE d.syntax = "plain"

\* The operations the executor considers: all of them with no
\* operationName, else those the name names (an anonymous one never).
Selected(d, n) == {i \in DOMAIN d.ops : n = NoName \/ d.ops[i].name = n}

\* The kinds of the operations the executor considers.
Kinds(d, n) == {d.ops[i].kind : i \in Selected(d, n)}

\* The executor answers an error and runs nothing when the text does not
\* parse, when two operations come with no operationName, or when the
\* operations it considers mix queries and mutations
\* (parse_request_document).
ExecFails(d, n) ==
  \* the text does not parse
  \/ ~ExecParses(d)
  \* more than one operation and no name to pick one
  \/ (n = NoName /\ Cardinality(DOMAIN d.ops) > 1)
  \* a query and a mutation picked together
  \/ Cardinality(Kinds(d, n)) > 1

\* How many mutations the executor runs, each writing a document: those it
\* considers, unless it fails.
ExecWrites(d, n) ==
  IF ExecFails(d, n)
    THEN 0
    ELSE Cardinality({i \in Selected(d, n) : d.ops[i].kind = "mutation"})

\* The executor answers the request with reads alone: it does not fail and
\* considers no mutation (a name that picks nothing answers empty data).
ExecReadsOnly(d, n) == ~ExecFails(d, n) /\ Kinds(d, n) \subseteq {"query"}

\* Whether the check counts operation i of document d against
\* operationName n: a mutation, and, with no operationName, any mutation,
\* else the mutation the name names (selects_mutation's
\* `operation_name.is_none_or(...)`).
Counts(d, n, i) ==
  \* only a mutation counts
  /\ d.ops[i].kind = "mutation"
  \* which mutations count depends on whether a name was given
  /\ IF n = NoName
       THEN NoNameRefuses
       ELSE ~NameMatched \/ d.ops[i].name = n

\* graphql_get refuses the request: it checks, its parser reads the text,
\* and some operation counts. Text its parser cannot read is let through.
Refuses(d, n) ==
  /\ Guarded
  /\ GuardParses(d)
  /\ \E i \in DOMAIN d.ops : Counts(d, n, i)

VARIABLES
  doc,      \* the document the client sends
  opName,   \* the operationName the client sends, or NoName
  sends,    \* how many times the client has sent the GET
  up,       \* the node is serving
  stopped,  \* the node has stopped once already
  handler,  \* how far the handler of the latest send got
  client,   \* what the client has heard for its latest send
  written,  \* the sends whose handler wrote a document
  bare,     \* the sends answered 503 with no outcome
  aborted,  \* the sends answered 400 with outcome `aborted`
  writes    \* how many documents the GETs wrote

vars == <<doc, opName, sends, up, stopped, handler, client, written, bare,
          aborted, writes>>

\* The handler's steps: none running, admitted and not yet checked, checked
\* and not yet run.
HandlerSteps == {"idle", "admitted", "checked"}

\* What the client can have heard: nothing yet, waiting for an answer, a
\* 200, a 400 refusal, a bare 503.
ClientStates == {"ready", "waiting", "ok", "refused", "unavailable"}

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ doc \in Docs
  /\ opName \in OpNames
  /\ sends \in 0..MaxSends
  /\ up \in BOOLEAN
  /\ stopped \in BOOLEAN
  /\ handler \in HandlerSteps
  /\ client \in ClientStates
  /\ written \subseteq 1..MaxSends
  /\ bare \subseteq 1..MaxSends
  /\ aborted \subseteq 1..MaxSends
  /\ writes \in Nat

\* Any document and operationName; the node serves, nothing has been sent.
Init ==
  /\ doc \in Docs
  /\ opName \in OpNames
  /\ sends = 0
  /\ up = TRUE
  /\ stopped = FALSE
  /\ handler = "idle"
  /\ client = "ready"
  /\ written = {}
  /\ bare = {}
  /\ aborted = {}
  /\ writes = 0

\* The client sends the GET: the first time, or again after a bare 503
\* (a read is resent on any 503), to a node that serves and runs no
\* earlier handler. The handler of this send is admitted.
Send ==
  /\ client \in {"ready", "unavailable"}
  /\ sends < MaxSends
  /\ up
  /\ handler = "idle"
  /\ sends' = sends + 1
  /\ handler' = "admitted"
  /\ client' = "waiting"
  /\ UNCHANGED <<doc, opName, up, stopped, written, bare, aborted, writes>>

\* graphql_get's first statement. A refusal ends the handler with a 400
\* `aborted`, heard only if the client still waits (a stop may have answered
\* it already); otherwise the handler goes on to run the document. With the
\* check planted after the executor, this step only passes the request on.
Check ==
  /\ handler = "admitted"
  /\ IF GuardFirst /\ Refuses(doc, opName)
       THEN /\ handler' = "idle"
            /\ client' = IF client = "waiting" THEN "refused" ELSE client
            /\ aborted' = IF client = "waiting" THEN aborted \cup {sends} ELSE aborted
       ELSE /\ handler' = "checked"
            /\ UNCHANGED <<client, aborted>>
  /\ UNCHANGED <<doc, opName, sends, up, stopped, written, bare, writes>>

\* The executor runs what it selects, writing one document per mutation,
\* and the handler answers: 200, or, with the check planted after the
\* executor, a 400 `aborted` for a document the check refuses. The answer
\* is heard only if the client still waits.
Run ==
  /\ handler = "checked"
  /\ LET w == ExecWrites(doc, opName)                  \* documents this run writes
         late == ~GuardFirst /\ Refuses(doc, opName)  \* the planted late refusal
     IN /\ writes' = writes + w
        /\ written' = IF w > 0 THEN written \cup {sends} ELSE written
        /\ client' = IF client = "waiting"
                       THEN IF late THEN "refused" ELSE "ok"
                       ELSE client
        /\ aborted' = IF client = "waiting" /\ late
                        THEN aborted \cup {sends}
                        ELSE aborted
  /\ handler' = "idle"
  /\ UNCHANGED <<doc, opName, sends, up, stopped, bare>>

\* The node stops once. A GET it still holds is answered 503 at once; the
\* admission middleware marks a 503 `indeterminate` only for an unsafe
\* method (`!request.method().is_safe()`), so a GET's 503 is bare. Its
\* handler runs on to its end inside the drain.
Stop ==
  /\ up
  /\ ~stopped
  /\ up' = FALSE
  /\ stopped' = TRUE
  /\ IF client = "waiting"
       THEN /\ client' = "unavailable"
            /\ bare' = bare \cup {sends}
       ELSE UNCHANGED <<client, bare>>
  /\ UNCHANGED <<doc, opName, sends, handler, written, aborted, writes>>

\* The node comes back once the drain is over: its last handler ended.
Restart ==
  /\ ~up
  /\ handler = "idle"
  /\ up' = TRUE
  /\ UNCHANGED <<doc, opName, sends, stopped, handler, client, written, bare,
                 aborted, writes>>

\* Someone takes the next step.
Next == Send \/ Check \/ Run \/ Stop \/ Restart

\* Every behaviour starts from Init and takes Next steps.
Spec == Init /\ [][Next]_vars

\* A GET writes no document, whatever it holds.
INV_GetWritesNothing == writes = 0

\* A GET answered with a bare 503 wrote nothing, so the client may send it
\* again: no write is sent twice.
INV_BareMeansNothingWritten == bare \cap written = {}

\* A GET refused with outcome `aborted` wrote nothing, as `aborted` says.
INV_AbortedMeansNothingWritten == aborted \cap written = {}

\* A document the executor answers with reads alone (a query, or the query
\* an operationName picks out of a document that also holds a mutation) is
\* never refused.
INV_QueriesAnswer == client = "refused" => ~ExecReadsOnly(doc, opName)
====
