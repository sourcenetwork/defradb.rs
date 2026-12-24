---- MODULE AnonymousStamp ----
\* The story. A node holds documents under a policy. One was created with no
\* identity, so the node owns it; another was created by a user, who owns
\* it. Callers ask the node to stamp (finalize) a document: the user, the
\* node's own identity, and an anonymous caller with no identity at all.
\* The node writes every stamp, and signs an anonymous caller's stamp as
\* itself. The owner may grant `finalize` to everyone at any time.
\*
\* The node decides each stamp before writing it. An identified caller is
\* decided as itself. An anonymous caller is decided as everyone, the way
\* its update, delete and grant are: it holds only what a grant to everyone
\* gives, never what the node that signs for it holds.
\*
\* What must never happen:
\*   - an anonymous caller stamps a document though no grant to everyone
\*     gives `finalize` on it, which would give it the node's owner power
\*     over the node's documents (INV_AnonymousOnlyAsEveryone);
\*   - an identified caller stamps a document it does not finalize
\*     (INV_IdentifiedAsItself).
\*
\* Rust: crates/database/db/src/access/documents/finalize.rs
\* DB::finalize_document and finalize_attempt (the decision before the
\* stamp is written; DocumentError::AnonymousNotFinalizer, NotFinalizer).
EXTENDS FiniteSets

\* One switch: TRUE plants the code before this fix.
CONSTANTS
  DecideAsSigner  \* TRUE: an anonymous caller is decided as the node that signs for it

\* The callers: a user, the node's own identity, and nobody.
Callers == {"user", "node", "anonymous"}

\* The documents: one the node owns, one the user owns.
Docs == {"nodes", "users"}

\* Who owns each document.
Owner(d) == IF d = "nodes" THEN "node" ELSE "user"

\* The variables: the grants to everyone, and the stamps written.
VARIABLES
  everyone,  \* the documents a grant to everyone gives `finalize` on
  stamps     \* the (caller, document) pairs the node wrote a stamp for

\* All the variables, for stuttering steps.
vars == <<everyone, stamps>>

\* Every variable has the shape it should have.
TypeOK ==
  /\ everyone \subseteq Docs                         \* grants name documents
  /\ stamps \subseteq (Callers \X Docs)              \* stamps name a caller and a document

\* Whether `actor` (a DID, or "everyone") finalizes document d: its owner
\* does, and so does anyone when a grant to everyone gives it.
Finalizes(actor, d) == actor = Owner(d) \/ d \in everyone

\* Who the node decides caller c as: itself, an anonymous caller as everyone,
\* or, in the planted bug, as the node that signs for it.
DecidedAs(c) ==
  IF c = "anonymous"
    THEN IF DecideAsSigner THEN "node" ELSE "everyone"  \* the guard, or the bug
    ELSE c                                              \* an identified caller is itself

\* Nothing is granted or stamped at the start.
Init ==
  /\ everyone = {}                                   \* no grant to everyone yet
  /\ stamps = {}                                     \* no stamp yet

\* The owner of document d grants `finalize` on it to everyone.
GrantEveryone(d) ==
  /\ everyone' = everyone \cup {d}                   \* everyone finalizes d now
  /\ UNCHANGED stamps                                \* no stamp is written

\* Caller c asks for a stamp of d; the node writes it when it decides yes,
\* and refuses otherwise, writing nothing.
Stamp(c, d) ==
  /\ Finalizes(DecidedAs(c), d)                      \* the node's decision
  /\ stamps' = stamps \cup {<<c, d>>}                \* the stamp is written
  /\ UNCHANGED everyone                              \* the grants are unchanged

\* Every step: a grant, or a stamp asked for.
Next ==
  \/ \E d \in Docs : GrantEveryone(d)                \* a grant to everyone
  \/ \E c \in Callers, d \in Docs : Stamp(c, d)      \* a stamp

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* An anonymous caller's stamp is written only where a grant to everyone
\* gives `finalize`.
INV_AnonymousOnlyAsEveryone ==
  \A d \in Docs : <<"anonymous", d>> \in stamps => d \in everyone

\* An identified caller's stamp is written only where it finalizes.
INV_IdentifiedAsItself ==
  \A c \in Callers \ {"anonymous"}, d \in Docs :
    <<c, d>> \in stamps => Finalizes(c, d)
====
