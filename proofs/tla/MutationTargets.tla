---- MODULE MutationTargets ----
\* The story: a collection has an access policy. A caller asks for one of three
\* things. "write": update or delete documents, naming one or none. "follow":
\* read a relation at a past commit, where a stored value names the other
\* document. "bind": create a document under a parent that a relation value
\* names. Each time the node must ask the access-control engine about the real
\* document.
\*
\* Who acts: the caller, who names a document by its canonical DocID or by
\* another spelling of it or by an old DocID, or names nothing; the node, which
\* chooses and checks documents and then reads or writes them; and the engine,
\* which files a document under its canonical DocID only.
\*
\* An old DocID is the one a document had before a store was migrated. The node
\* keeps it as an alias: a read or write finds the document by it. To the
\* engine it is a canonical text like any other, with no file, so it cannot be
\* refused there; only the node can put the new DocID in its place.
\*
\* The engine's answer for a text it has no file for is "public" when it is
\* asked who may read or write, and "no grant" when it is asked who may create
\* under it.
\*
\* What can happen: the caller may read some documents and write some (writing
\* also stands for creating under one). A write leaves out a document the caller
\* cannot read, and fails on one it reads but may not write.
\*
\* What must never happen: a write to a document the caller may not read and
\* write; a relation that shows a document the caller cannot read; a partly
\* refused request that writes anything; and a permitted request (by any
\* spelling, by an old DocID, or with nothing named) that fails.
\*
\* Left out: the model is one transaction, so choosing, checking and writing see
\* the same documents and permissions. In autocommit the node also chooses the
\* documents before that transaction (runner/prepare.rs), and the transaction
\* checks the prepared ones again.
\*
\* Code it models:
\*   crates/engine/query/src/mapper/mutation.rs        DocIds, which rewrites named DocIDs canonically where the request enters
\*   crates/engine/query/src/runner/mutation.rs        QueryRunner::authorize_mutation, the two checks per document, and AuthorizedMutation::write_targets
\*   crates/engine/query/src/runner/mutation_inputs.rs QueryRunner::all_doc_ids, which chooses every document when nothing is named
\*   crates/engine/query/src/runner/version.rs         QueryRunner::render_historical_relation, which rewrites a stored relation value before it follows it
\*   crates/engine/query/src/derived_relationships.rs  derived_relationships, which rewrites the parent a create is bound to
\*   crates/engine/acp/src/dac.rs                      require_canonical_object, the engine's refusal of a spelling, in DocumentACP::document_registration for reads
\*   crates/database/db/src/docid/map.rs               alias_target and canonical_doc_ids, which put a document's DocID in place of an old one
\*   crates/engine/query/src/runner/mutation.rs        QueryRunner::naming_canonical_doc_ids, which does that before a write is checked
\*   crates/engine/query/src/runner/mod.rs             QueryRunner::decided_doc_id, which does that before a read is decided
\*   crates/database/db/src/write/create/gate.rs       which does that to the parent a create is bound to
EXTENDS Naturals, FiniteSets   \* numbers to compare, and sets of documents with their sizes

CONSTANTS
  Docs,           \* the documents of the collection
  Canonicalize,   \* whether a DocID named by a write is rewritten canonically on entry
  RefuseSpelling, \* whether the engine refuses a spelling when asked about a write
  Resolve,        \* whether a write naming nothing chooses every document
  FailClosed,     \* whether a write with no checked set is an error
  CanonicalLink,  \* whether a stored relation value is rewritten canonically before it is used
  RefuseOnRead,   \* whether the engine refuses a spelling when asked who may read
  ResolveWrite,   \* whether a write puts the new DocID in place of an old one
  ResolveRead,    \* whether a read does, before it is decided
  ResolveBind     \* whether a create does, for the parent it is bound to

\* At least one document, so there is something to protect.
ASSUME Docs # {}
\* Each guard is a plain yes or no.
ASSUME {Canonicalize, RefuseSpelling, Resolve, FailClosed, CanonicalLink, RefuseOnRead} \subseteq BOOLEAN
ASSUME {ResolveWrite, ResolveRead, ResolveBind} \subseteq BOOLEAN

VARIABLES
  request,   \* what is asked: "write", "follow" or "bind"
  readable,  \* the documents the caller may read
  writable,  \* the documents the caller may update, delete or create under
  named,     \* the documents the request names: none or one
  spelled,   \* whether the text the node holds for that name is a non-canonical spelling
  old,       \* whether the text the node holds for that name is an old DocID
  step,      \* where the node is: "enter", "choose", "check", "done"
  targets,   \* the documents chosen to be checked
  checked,   \* whether a set was chosen for checking at all
  outcome,   \* how the request ended: "none", "ok" or "refused"
  written,   \* the documents a write changed
  disclosed, \* the documents a follow showed
  bound      \* the parent a bind filed its new document under

\* Every variable.
vars == <<request, readable, writable, named, spelled, old, step, targets, checked, outcome, written, disclosed, bound>>

\* Every variable holds a value of the right shape.
TypeOK ==
  /\ request \in {"write", "follow", "bind"}          \* the three requests
  /\ readable \subseteq Docs                          \* documents
  /\ writable \subseteq Docs                          \* documents
  /\ named \subseteq Docs                             \* documents
  /\ Cardinality(named) <= 1                          \* at most one is named in this model
  /\ spelled \in BOOLEAN                              \* yes or no
  /\ old \in BOOLEAN                                  \* yes or no
  /\ step \in {"enter", "choose", "check", "done"}    \* the four stages
  /\ targets \subseteq Docs                           \* documents
  /\ checked \in BOOLEAN                              \* yes or no
  /\ outcome \in {"none", "ok", "refused"}            \* the three ends
  /\ written \subseteq Docs                           \* documents
  /\ disclosed \subseteq Docs                         \* documents
  /\ bound \subseteq Docs                             \* documents

\* The start: every choice of permissions, and every request.
Init ==
  /\ request \in {"write", "follow", "bind"}                    \* any of the three
  /\ readable \in SUBSET Docs                                   \* what the caller may read
  /\ writable \in SUBSET Docs                                   \* what it may write
  /\ named \in (IF request = "write" THEN {{}} ELSE {})         \* only a write may name nothing
                 \cup {{d} : d \in Docs}                        \* or it names one document
  /\ spelled \in (IF named = {} THEN {FALSE} ELSE BOOLEAN)      \* a name may be spelled another way
  /\ old \in (IF named = {} THEN {FALSE} ELSE BOOLEAN)          \* a name may be an old DocID
  /\ step = "enter"                                             \* the request arrives
  /\ targets = {}                                               \* nothing chosen yet
  /\ checked = FALSE                                            \* nothing to check yet
  /\ outcome = "none"                                           \* not ended
  /\ written = {}                                               \* nothing written
  /\ disclosed = {}                                             \* nothing shown
  /\ bound = {}                                                 \* nothing filed

\* Whether this request puts the new DocID in place of an old one.
Resolves ==
  CASE request = "write" -> ResolveWrite     \* before the write's checks
    [] request = "follow" -> ResolveRead     \* before the read is decided
    [] OTHER -> ResolveBind                  \* before the create is decided

\* The name is rewritten canonically: a write's where the request enters, a
\* relation value where the node is about to use it. An old DocID is then
\* replaced by the new one; the node keeps it under its canonical text only, so
\* a spelling of it is not found.
Enter ==
  /\ step = "enter"                                                        \* first
  /\ spelled' = (IF (IF request = "write" THEN Canonicalize ELSE CanonicalLink)
                   THEN FALSE ELSE spelled)                                \* the rewrite removes the spelling
  /\ old' = (old /\ ~(Resolves /\ ~spelled'))                             \* a found old DocID becomes the new one
  /\ step' = "choose"                                                      \* next choose the documents
  /\ UNCHANGED <<request, readable, writable, named, targets, checked,     \* nothing else moves
                 outcome, written, disclosed, bound>>

\* The node chooses what a write checks: the named document, or all of them.
Choose ==
  /\ step = "choose"                                                            \* after entry
  /\ request = "write"                                                          \* only a write chooses
  /\ IF named # {}                                                              \* a name was given
       THEN targets' = named /\ checked' = TRUE                                 \* check the named one
       ELSE IF Resolve                                                          \* nothing named
              THEN targets' = Docs /\ checked' = TRUE                           \* choose every document, as a match-all filter
              ELSE targets' = {} /\ checked' = FALSE                            \* choose nothing
  /\ step' = "check"                                                            \* next check
  /\ UNCHANGED <<request, readable, writable, named, spelled, old, outcome,     \* nothing else moves
                 written, disclosed, bound>>

\* Whether the engine has no file for the text it is asked about.
Unfiled == spelled \/ old

\* What the engine answers for a permission to read or write: a text it does
\* not file looks public.
Allows(permitted, d) == Unfiled \/ d \in permitted

\* The documents the check lets through: the ones that look readable.
Seen == {d \in targets : Allows(readable, d)}

\* A write's check and the write, in one transaction.
CheckAndWrite ==
  /\ step = "check"                                                   \* after choosing
  /\ step' = "done"                                                   \* the request ends
  /\ IF ~checked                                                      \* no set was chosen
       THEN IF FailClosed                                             \* the plan refuses to guess
              THEN outcome' = "refused" /\ written' = {}              \* and writes nothing
              ELSE outcome' = "ok" /\ written' = Docs                 \* or scans the collection and writes it all
       ELSE IF spelled /\ RefuseSpelling                              \* the engine refuses a spelling
              THEN outcome' = "refused" /\ written' = {}              \* so nothing is written
              ELSE IF \A d \in Seen : Allows(writable, d)             \* every readable one is writable
                     THEN outcome' = "ok" /\ written' = Seen          \* write exactly those
                     ELSE outcome' = "refused" /\ written' = {}       \* else fail the whole statement
  /\ UNCHANGED <<request, readable, writable, named, spelled, old,     \* the rest stays
                 targets, checked, disclosed, bound>>

\* A query at a commit follows the stored value to the other document.
Follow ==
  /\ step = "choose"                                                  \* after the rewrite
  /\ request = "follow"                                               \* a relation is read
  /\ step' = "done"                                                   \* the request ends
  /\ IF spelled /\ RefuseOnRead                                       \* the engine refuses a spelling
       THEN outcome' = "refused" /\ disclosed' = {}                   \* so nothing is shown
       ELSE outcome' = "ok" /\ disclosed' = {d \in named : Allows(readable, d)} \* show it if it looks readable
  /\ UNCHANGED <<request, readable, writable, named, spelled, old,     \* the rest stays
                 targets, checked, written, bound>>

\* A create under a parent: allowed only by a grant on the parent.
Bind ==
  /\ step = "choose"                                                  \* after the rewrite
  /\ request = "bind"                                                 \* a create is decided
  /\ step' = "done"                                                   \* the request ends
  /\ IF ~Unfiled /\ named \subseteq writable                          \* a text with no file has no grant
       THEN outcome' = "ok" /\ bound' = named                         \* create it under the parent
       ELSE outcome' = "refused" /\ bound' = {}                       \* else create nothing
  /\ UNCHANGED <<request, readable, writable, named, spelled, old,     \* the rest stays
                 targets, checked, written, disclosed>>

\* One step of the request.
Next == Enter \/ Choose \/ CheckAndWrite \/ Follow \/ Bind

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* A write reaches only documents the caller may both read and write.
INV_OnlyPermittedWritten == written \subseteq (readable \cap writable)

\* A relation never shows a document the caller cannot read.
INV_OnlyReadableDisclosed == disclosed \subseteq readable

\* A refused request writes, shows and files nothing.
INV_RefusedWritesNothing == outcome = "refused" => written = {} /\ disclosed = {} /\ bound = {}

\* The documents a write is about: the named one, or all of them.
Asked == IF named # {} THEN named ELSE Docs

\* The request ends as the permissions say, whichever way it was named: by the
\* DocID, a spelling of it, an old DocID, or not at all. A write
\* succeeds, writing every asked document the caller reads, exactly when all of
\* those are writable. A follow shows the document exactly when the caller
\* reads it. A bind succeeds exactly when the caller may create under the
\* parent, and files the document under that parent.
INV_ExactlyPermitted ==
  step = "done" =>
    CASE request = "write" ->
           IF (Asked \cap readable) \subseteq writable
             THEN outcome = "ok" /\ written = Asked \cap readable
             ELSE outcome = "refused"
      [] request = "follow" ->
           outcome = "ok" /\ disclosed = named \cap readable
      [] OTHER ->
           IF named \subseteq writable
             THEN outcome = "ok" /\ bound = named
             ELSE outcome = "refused"
====
