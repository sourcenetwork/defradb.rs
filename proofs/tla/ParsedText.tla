---- MODULE ParsedText ----
\* The story, in plain words.
\*
\* A client sends a query as text, with the values of its variables beside it.
\* It sends the same text again and again with other values. Reading the text
\* costs time, so a node reads it once and keeps the parsed form. This model
\* follows ONE text with ONE variable that may be left out.
\*
\* Who acts: requests, which all carry that same text, and run at the same time.
\*
\* What can happen: the schema changes, and with it whether the text's variable
\* fits the field it is compared with. Requests that run together may see
\* different schemas. A request may bring a value for the variable or none; with
\* none, the part of the query that uses the variable is taken out.
\*
\* What must never happen: a request gets, because the parsed form was kept,
\* anything other than what it would get by reading the text itself. A text that
\* does not fit the request's schema must be refused, and a request that brings
\* a value must not find that part of the query gone.
\*
\* The guards:
\*   - CheckSchema: a kept text that passed the check against other schemas only
\*     is checked again;
\*   - OwnCopy: a request takes the unused part out of a copy of its own.
\*
\* crates/engine/query/src/runner/mod.rs QueryRunner::checked_operation is a
\* request. crates/engine/query/src/runner/parsed_texts.rs has the kept texts:
\* ParsedTexts::parse picks one up or reads and keeps it (one that declares no
\* variable is read every time and never kept),
\* ParsedText::checked_against is the first guard and ParsedText::passed
\* remembers a passed check. The second guard is
\* crates/engine/query/src/query_parse/variables.rs omit_unset_variables.
\* How many texts are kept is ByteBoundedCache.tla's subject.

\* Requests: the requests. Schemas: the schemas there are, as numbers from 1.
\* Fits: the schemas the text's variable fits. CheckSchema, OwnCopy: TRUE keeps
\* that guard, FALSE removes it.
CONSTANTS Requests, Schemas, Fits, CheckSchema, OwnCopy

\* whole: whether the part that uses the variable is still in the kept text.
\* passed: the schemas the kept text remembers passing the check against. at:
\* where each request is in its work. view: what each request sees and brings.
\* answer: what each request got. Every request works with the one kept text;
\* a text that was dropped and read again is one that forgot what it passed.
VARIABLES whole, passed, at, view, answer

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<whole, passed, at, view, answer>>

\* What a request sees and brings: a schema, and whether it has a value.
Views == [schema : Schemas, value : BOOLEAN]

\* "The request was refused."
Refused == [ok |-> FALSE, part |-> FALSE]

\* What a request gets by reading the text itself: a refusal when the variable
\* does not fit, else a query that has the part exactly when a value came.
Fresh(v) == IF v.schema \in Fits
            THEN [ok |-> TRUE, part |-> v.value]
            ELSE Refused

\* At the start the text is complete, passed nothing, and nobody is at work.
Init == /\ whole = TRUE
        /\ passed = {}
        /\ at = [r \in Requests |-> "idle"]
        /\ view = [r \in Requests |-> CHOOSE v \in Views : TRUE]
        /\ answer = [r \in Requests |-> Refused]

\* A request arrives with a view of its own, and picks up the kept text.
Arrive(r) == /\ at[r] = "idle"
             \* It sees some schema, and brings a value or none.
             /\ \E v \in Views : view' = [view EXCEPT ![r] = v]
             \* Next it looks at whether the variable fits.
             /\ at' = [at EXCEPT ![r] = "check"]
             \* Nothing else changes.
             /\ UNCHANGED <<whole, passed, answer>>

\* Whether request r may skip the check: the text passed against its schema, or
\* the guard is gone and it passed against any.
Passed(r) == IF CheckSchema THEN view[r].schema \in passed ELSE passed # {}

\* The text passed before, so the request goes on without a check.
Skip(r) == /\ at[r] = "check"
           /\ Passed(r)
           \* Next it fills in its value.
           /\ at' = [at EXCEPT ![r] = "fill"]
           \* Nothing else changes.
           /\ UNCHANGED <<whole, passed, view, answer>>

\* The request checks the variable against its own schema.
Check(r) == /\ at[r] = "check"
            /\ ~Passed(r)
            /\ IF view[r].schema \in Fits
               \* It fits: the text remembers that it passed.
               THEN /\ passed' = passed \cup {view[r].schema}
                    /\ at' = [at EXCEPT ![r] = "fill"]
                    /\ UNCHANGED answer
               \* It does not: the request is refused, and nothing is noted.
               ELSE /\ answer' = [answer EXCEPT ![r] = Refused]
                    /\ at' = [at EXCEPT ![r] = "done"]
                    /\ UNCHANGED passed
            \* The text and what the request sees stay.
            /\ UNCHANGED <<whole, view>>

\* The text remembers only a few schemas, so it forgets one now and then.
Forget == /\ \E s \in passed : passed' = passed \ {s}
          \* Nothing else changes.
          /\ UNCHANGED <<whole, at, view, answer>>

\* The request fills in its value, or takes the part out when it has none.
Fill(r) == /\ at[r] = "fill"
           \* The part is there when a value came and nobody took it out before.
           /\ answer' = [answer EXCEPT ![r] = [ok |-> TRUE, part |-> view[r].value /\ whole]]
           \* Without the guard, taking the part out changes the kept text.
           /\ whole' = (whole /\ (OwnCopy \/ view[r].value))
           \* The request is finished.
           /\ at' = [at EXCEPT ![r] = "done"]
           \* Nothing else changes.
           /\ UNCHANGED <<passed, view>>

\* One step of the system: the text forgets a schema, or some request does one
\* of its steps.
Next == \/ Forget
        \/ \E r \in Requests : Arrive(r) \/ Skip(r) \/ Check(r) \/ Fill(r)

\* The whole behaviour: start as in Init, then take steps (or stand still).
Spec == Init /\ [][Next]_vars

\* Promise: the text remembers only schemas its variable really fits.
INV_PassedMeansFits == passed \subseteq Fits

\* Promise: every finished request got what it would get by reading the text.
INV_SameAsFresh == \A r \in Requests : at[r] = "done" => answer[r] = Fresh(view[r])

====
