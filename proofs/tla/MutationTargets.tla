---- MODULE MutationTargets ----
\* The story: a caller asks to update or delete documents of a collection that
\* has an access policy. The node chooses the documents, asks the
\* access-control engine about each, and writes only those that passed.
\*
\* Who acts: the caller, who names one document (by its canonical DocID or by
\* another spelling of it) or names nothing; the node, which chooses and checks
\* the documents and then writes them; and the engine, which files a document
\* under its canonical DocID only and treats a text it has no file for as a
\* public document's.
\*
\* What can happen: the caller may read some documents and write some. A
\* document it cannot read is left out; one it reads but may not write fails
\* the request.
\*
\* What must never happen: a write to a document the caller may not read and
\* write; a partly refused request that writes anything; and a permitted
\* request (the owner's, by any spelling, or with nothing named) that fails.
\*
\* Code it models:
\*   crates/engine/query/src/mapper/mutation.rs        DocIds, which rewrites named DocIDs canonically where the request enters
\*   crates/engine/query/src/runner/mutation.rs        QueryRunner::authorize_mutation, the two checks per document, and AuthorizedMutation::write_targets
\*   crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::all_doc_ids, which chooses every document when nothing is named
\*   crates/engine/acp/src/dac.rs                      require_canonical_object, the engine's refusal of a spelling
EXTENDS Naturals, FiniteSets   \* numbers to compare, and sets of documents with their sizes

CONSTANTS
  Docs,          \* the documents of the collection
  Canonicalize,  \* whether a named DocID is rewritten canonically on entry
  RefuseAlias,   \* whether the engine refuses a spelling instead of looking it up
  Resolve,       \* whether a request naming nothing chooses every document
  FailClosed     \* whether a write with no checked set is an error

\* At least one document, so there is something to protect.
ASSUME Docs # {}
\* Each guard is a plain yes or no.
ASSUME {Canonicalize, RefuseAlias, Resolve, FailClosed} \subseteq BOOLEAN

VARIABLES
  readable,  \* the documents the caller may read
  writable,  \* the documents the caller may update or delete
  named,     \* the documents the request names: none or one
  spelled,   \* whether the text the node holds for that name is a non-canonical spelling
  step,      \* where the node is: "enter", "choose", "check", "done"
  targets,   \* the documents chosen to be checked
  checked,   \* whether a set was chosen for checking at all
  outcome,   \* how the request ended: "none", "ok" or "refused"
  written    \* the documents the request wrote

\* Every variable.
vars == <<readable, writable, named, spelled, step, targets, checked, outcome, written>>

\* Every variable holds a value of the right shape.
TypeOK ==
  /\ readable \subseteq Docs                          \* documents
  /\ writable \subseteq Docs                          \* documents
  /\ named \subseteq Docs                             \* documents
  /\ Cardinality(named) <= 1                          \* at most one is named in this model
  /\ spelled \in BOOLEAN                              \* yes or no
  /\ step \in {"enter", "choose", "check", "done"}    \* the four stages
  /\ targets \subseteq Docs                           \* documents
  /\ checked \in BOOLEAN                              \* yes or no
  /\ outcome \in {"none", "ok", "refused"}            \* the three ends
  /\ written \subseteq Docs                           \* documents

\* The start: every choice of permissions, and every request.
Init ==
  /\ readable \in SUBSET Docs                                   \* what the caller may read
  /\ writable \in SUBSET Docs                                   \* what it may write
  /\ named \in {{}} \cup {{d} : d \in Docs}                     \* nothing named, or one document
  /\ spelled \in (IF named = {} THEN {FALSE} ELSE BOOLEAN)      \* a name may be spelled another way
  /\ step = "enter"                                             \* the request arrives
  /\ targets = {}                                               \* nothing chosen yet
  /\ checked = FALSE                                            \* nothing to check yet
  /\ outcome = "none"                                           \* not ended
  /\ written = {}                                               \* nothing written

\* Where the request enters, a named DocID is rewritten canonically.
Enter ==
  /\ step = "enter"                                                              \* first
  /\ spelled' = (IF Canonicalize THEN FALSE ELSE spelled)                        \* the rewrite removes the spelling
  /\ step' = "choose"                                                            \* next choose the documents
  /\ UNCHANGED <<readable, writable, named, targets, checked, outcome, written>> \* nothing else moves

\* The node chooses what to check: the named document, or all of them.
Choose ==
  /\ step = "choose"                                                            \* after entry
  /\ IF named # {}                                                              \* a name was given
       THEN targets' = named /\ checked' = TRUE                                 \* check the named one
       ELSE IF Resolve                                                          \* nothing named
              THEN targets' = Docs /\ checked' = TRUE                           \* choose every document, as a match-all filter
              ELSE targets' = {} /\ checked' = FALSE                            \* choose nothing
  /\ step' = "check"                                                            \* next check
  /\ UNCHANGED <<readable, writable, named, spelled, outcome, written>>         \* nothing else moves

\* What the engine answers for a permission: a spelling it does not file looks
\* public.
Allows(permitted, d) == spelled \/ d \in permitted

\* The documents the check lets through: the ones that look readable.
Seen == {d \in targets : Allows(readable, d)}

\* The check and the write, in one transaction.
CheckAndWrite ==
  /\ step = "check"                                                   \* after choosing
  /\ step' = "done"                                                   \* the request ends
  /\ IF ~checked                                                      \* no set was chosen
       THEN IF FailClosed                                             \* the plan refuses to guess
              THEN outcome' = "refused" /\ written' = {}              \* and writes nothing
              ELSE outcome' = "ok" /\ written' = Docs                 \* or scans the collection and writes it all
       ELSE IF spelled /\ RefuseAlias                                 \* the engine refuses a spelling
              THEN outcome' = "refused" /\ written' = {}              \* so nothing is written
              ELSE IF \A d \in Seen : Allows(writable, d)             \* every readable one is writable
                     THEN outcome' = "ok" /\ written' = Seen          \* write exactly those
                     ELSE outcome' = "refused" /\ written' = {}       \* else fail the whole statement
  /\ UNCHANGED <<readable, writable, named, spelled, targets, checked>>  \* the rest stays

\* One step of the request.
Next == Enter \/ Choose \/ CheckAndWrite

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A write reaches only documents the caller may both read and write.
INV_OnlyPermittedWritten == written \subseteq (readable \cap writable)

\* A refused request writes nothing.
INV_RefusedWritesNothing == outcome = "refused" => written = {}

\* The documents the request is about: the named one, or all of them.
Asked == IF named # {} THEN named ELSE Docs

\* The request ends as the permissions say: it succeeds, writing every asked
\* document the caller reads, exactly when all of those are writable.
INV_ExactlyPermitted ==
  step = "done" =>
    IF (Asked \cap readable) \subseteq writable
      THEN outcome = "ok" /\ written = Asked \cap readable
      ELSE outcome = "refused"
====
