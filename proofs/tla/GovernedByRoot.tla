--------------------------- MODULE GovernedByRoot ---------------------------
\* Three nodes hold the same four collections. "book" declares a governance
\* root in its own definition. "deed" declares a root and has an access-control
\* policy in one node's definition and no policy in the other's. "letter"
\* declares no root, but some nodes claim it by name when they are built.
\* "note" declares none and nobody claims it. Composites reach each node from
\* its peers, in any order.
\*
\* Who acts: a node, each time a composite reaches it. It asks whether the
\* composite's collection is governed there. The rule has two arms: the
\* collection's name was claimed on this node, or this node has a merge
\* validator and its local definition of the collection declares a root and
\* carries no policy. A policied collection is left to access control, which
\* this model does not follow further: here it merges as an ungoverned one. If
\* neither arm holds, the composite merges as in any collection. If one does
\* and the node has a validator, the validator judges it, and it merges only
\* when accepted. If the name was claimed and the node has no validator, the
\* composite is held unmerged, as it always was.
\*
\* What must never happen: a node with a validator merges a composite of a
\* rooted or claimed collection that its validator did not accept; a node
\* with a validator holds a rooted composite without judging it; two nodes
\* whose definitions and claims agree split, one merging what the other
\* rejected; a node with no validator treats a collection differently from
\* before roots governed anything (it holds exactly what it claimed by name,
\* and merges the rest); a collection that is neither rooted nor claimed is
\* held or rejected.
\*
\* What is allowed, on purpose: a node with no validator merges a rooted
\* composite unjudged, even one that a validator elsewhere rejects. Such a
\* node is treated as faulty; what it should do instead is an open question
\* left to a later change.
\*
\* The nodes differ in what they were given when they were built. "named"
\* has a validator and claimed "book" and "letter" by name. "late" has a
\* validator and claimed nothing, as a node that started before "book" was
\* defined. "plain" has no validator and claimed "letter". A policy belongs to
\* a collection version, not its collection ID, so "named" holds "deed" with a
\* policy and "late" holds it without one. That known difference is excluded
\* from the agreement promise rather than hidden by a shared set.
\*
\* Rust: crates/database/db/src/merge/governance/validator.rs
\* MergeGovernance::governs; crates/database/db/src/merge/governance/judge.rs
\* DbMergeHandler::is_governed and DbMergeHandler::judge_governed.

\* Each constant plants one bug when TRUE.
\* DropRootArm forgets the root arm: only claimed names are governed.
\* DropNameArm forgets the name arm: only rooted collections are governed.
\* RootWithoutValidator lets the root govern on a node with no validator.
\* ValidatorOnlyForNamed finds the validator only for a claimed collection.
\* ValidatorWithoutInstall finds a validator on a node that installed none.
\* RootOverPolicy lets the root govern a collection that carries a policy.
\* ClaimAll treats every collection as governed.
CONSTANTS DropRootArm, DropNameArm, RootWithoutValidator,
          ValidatorOnlyForNamed, ValidatorWithoutInstall, RootOverPolicy,
          ClaimAll

\* The three nodes.
Nodes == {"named", "late", "plain"}
\* The nodes that have a merge validator installed.
Validating == {"named", "late"}
\* The collections whose definition declares a governance root.
Rooted == {"book", "deed"}
\* The collections whose local definition carries an access-control policy.
\* The nodes differ on "deed": a policy is part of a version, not the ID.
\* This is the held policy, the field ACP gates read. A version holding only
\* the policy CID is not policied and stays judged by the validator, in Rust
\* and here.
Policied(n) == CASE n = "named" -> {"deed"}
                [] OTHER -> {}
\* The collections a node claimed by name when it was built.
Named(n) == CASE n = "named" -> {"book", "letter"}
              [] n = "plain" -> {"letter"}
              [] OTHER -> {}
\* The composites that can arrive: two of "book", and one each of "letter",
\* "note" and "deed".
Composites == {"good", "bad", "card", "memo", "seal"}
\* The collection a composite belongs to.
CollOf(w) == CASE w = "card" -> "letter"
               [] w = "memo" -> "note"
               [] w = "seal" -> "deed"
               [] OTHER -> "book"
\* The composites a validator rejects on their own content.
Bad == {"bad", "seal"}

\* merged[n] is what node n has merged, and accepted[n] what its validator
\* accepted. rejected[n] is what its validator rejected. held[n] is what it
\* left unmerged without a verdict.
VARIABLES merged, accepted, rejected, held
\* Every changing variable.
vars == <<merged, accepted, rejected, held>>

\* At the start no node has seen any composite.
Init == /\ merged = [n \in Nodes |-> {}]
        /\ accepted = [n \in Nodes |-> {}]
        /\ rejected = [n \in Nodes |-> {}]
        /\ held = [n \in Nodes |-> {}]

\* The name arm: the node claimed the collection's name. DropNameArm
\* switches it off.
NameArm(n, c) == c \in Named(n) /\ ~DropNameArm
\* The root arm: the collection declares a root, carries no policy, and the
\* node has a validator. RootOverPolicy drops the policy condition,
\* RootWithoutValidator drops the validator condition, and DropRootArm
\* switches the arm off.
RootArm(n, c) == /\ c \in Rooted
                 /\ (c \notin Policied(n) \/ RootOverPolicy)
                 /\ (n \in Validating \/ RootWithoutValidator)
                 /\ ~DropRootArm
\* A collection is governed at a node when either arm holds. ClaimAll
\* governs everything.
Governed(n, c) == ClaimAll \/ NameArm(n, c) \/ RootArm(n, c)

\* Whether the node finds a validator for a governed collection: it does
\* when it has one installed. ValidatorOnlyForNamed finds it only for a
\* collection whose name was claimed. ValidatorWithoutInstall drops the
\* condition that the node installed one.
HasValidator(n, c) == /\ (n \in Validating \/ ValidatorWithoutInstall)
                      /\ (c \in Named(n) \/ ~ValidatorOnlyForNamed)

\* A composite the node has not dealt with yet.
Fresh(n, w) == w \notin (merged[n] \cup rejected[n] \cup held[n])

\* A composite of an ungoverned collection merges without being judged.
MergeUngoverned(n, w) ==
    \* The node has not dealt with it.
    /\ Fresh(n, w)
    \* Its collection is not governed here.
    /\ ~Governed(n, CollOf(w))
    \* So it merges.
    /\ merged' = [merged EXCEPT ![n] = @ \cup {w}]
    \* No validator was asked and nothing was held.
    /\ UNCHANGED <<accepted, rejected, held>>

\* The validator accepts a governed composite, and it merges.
Accept(n, w) ==
    \* The node has not dealt with it.
    /\ Fresh(n, w)
    \* Its collection is governed here.
    /\ Governed(n, CollOf(w))
    \* A validator is found, and it finds nothing wrong.
    /\ HasValidator(n, CollOf(w)) /\ w \notin Bad
    \* The verdict is recorded.
    /\ accepted' = [accepted EXCEPT ![n] = @ \cup {w}]
    \* And the composite merges.
    /\ merged' = [merged EXCEPT ![n] = @ \cup {w}]
    \* Nothing was rejected or held.
    /\ UNCHANGED <<rejected, held>>

\* The validator rejects a governed composite, and it never merges.
Reject(n, w) ==
    \* The node has not dealt with it.
    /\ Fresh(n, w)
    \* Its collection is governed here.
    /\ Governed(n, CollOf(w))
    \* A validator is found, and it refuses the composite.
    /\ HasValidator(n, CollOf(w)) /\ w \in Bad
    \* The verdict is recorded.
    /\ rejected' = [rejected EXCEPT ![n] = @ \cup {w}]
    \* Nothing merges.
    /\ UNCHANGED <<merged, accepted, held>>

\* No validator is found for a governed composite, so it is held unmerged
\* with no verdict.
Hold(n, w) ==
    \* The node has not dealt with it.
    /\ Fresh(n, w)
    \* Its collection is governed here.
    /\ Governed(n, CollOf(w))
    \* No validator is found for it.
    /\ ~HasValidator(n, CollOf(w))
    \* It is held.
    /\ held' = [held EXCEPT ![n] = @ \cup {w}]
    \* Nothing merges and no verdict is recorded.
    /\ UNCHANGED <<merged, accepted, rejected>>

\* Any composite may reach any node next.
Next == \E n \in Nodes, w \in Composites :
            \/ MergeUngoverned(n, w)
            \/ Accept(n, w)
            \/ Reject(n, w)
            \/ Hold(n, w)

\* The execution can also stutter.
Spec == Init /\ [][Next]_vars

\* A node with a validator merges a composite of a claimed collection, or of
\* a rooted one whose local definition carries no policy, only when its
\* validator accepted it.
INV_JudgedWhereValidating ==
    \A n \in Validating : \A w \in merged[n] :
        (CollOf(w) \in (Rooted \ Policied(n)) \/ CollOf(w) \in Named(n))
            => w \in accepted[n]

\* A node with a validator never holds a rooted composite without judging it.
INV_ValidatorNeverHoldsRooted ==
    \A n \in Validating : \A w \in held[n] : CollOf(w) \notin Rooted

\* Whether two validating nodes use the authority for the same reason. A
\* rootless collection must be claimed on both. A rooted collection must have
\* the same policy presence on both, and when it has a policy its name claim
\* must also agree. A policy difference is the known limit documented on
\* MergeGovernance, not part of this promise.
AgreeOnGovernance(a, b, c) ==
    \/ /\ c \in Rooted
       /\ (c \in Policied(a)) = (c \in Policied(b))
       /\ (~(c \in Policied(a)) \/ ((c \in Named(a)) = (c \in Named(b))))
    \/ /\ c \notin Rooted
       /\ c \in Named(a)
       /\ c \in Named(b)

INV_AgreementScope ==
    /\ AgreeOnGovernance("named", "late", "book")
    /\ ~AgreeOnGovernance("named", "late", "deed")
    /\ ~AgreeOnGovernance("named", "late", "letter")

\* Two nodes with validators whose definitions and name claims agree never
\* split: neither merges what the other's validator rejected. A node with no
\* validator is outside this promise.
INV_NoSplitAmongValidating ==
    \A a \in Validating : \A b \in Validating : \A w \in Composites :
        \/ ~AgreeOnGovernance(a, b, CollOf(w))
        \/ w \notin merged[a]
        \/ w \notin rejected[b]

\* A node with no validator does what it did before a root governed
\* anything: it holds exactly the composites of the collections it claimed
\* by name, merges every other, and rejects nothing.
INV_NoValidatorAsBefore ==
    \A n \in Nodes \ Validating :
        /\ \A w \in held[n] : CollOf(w) \in Named(n)
        /\ \A w \in merged[n] : CollOf(w) \notin Named(n)
        /\ rejected[n] = {}

\* Only a collection that the node claimed, or that declares a root and
\* carries no policy in the node's definition on a node with a validator, is ever held back or
\* rejected.
INV_UngovernedUntouched ==
    \A n \in Nodes : \A w \in (held[n] \cup rejected[n]) :
        \/ CollOf(w) \in Named(n)
        \/ (CollOf(w) \in (Rooted \ Policied(n)) /\ n \in Validating)

\* Access control takes precedence over a declared root: a composite of a
\* policied collection that the node did not claim never goes to the
\* validator and is never held for want of one.
INV_PolicyLeftToAcp ==
    \A n \in Nodes :
        \A w \in (accepted[n] \cup rejected[n] \cup held[n]) :
            CollOf(w) \in Policied(n) => CollOf(w) \in Named(n)
=============================================================================
