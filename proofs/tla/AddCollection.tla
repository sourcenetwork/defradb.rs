---- MODULE AddCollection ----
\* The story: a client sends SDL, text that describes one or more collections,
\* and asks the database to add them. The database does it once, in one place,
\* for every way in (HTTP, CLI, FFI, embedded, WASM).
\*
\* It checks five things in order, and stops at the first that fails:
\*   1. nac       the caller may change the node's collections;
\*   2. parse     the SDL is well-formed;
\*   3. validate  the collections it describes make a valid schema;
\*   4. author    every @policy's author is the caller, or the caller holds the
\*                node add-dac-policy grant;
\*   5. policy    every @policy names a real policy and resource (skipped on a
\*                node with no policy lookup; the model has one installed).
\* The code runs 4 and 5 per @policy, in the order the SDL names them: author
\* A, interface A, author B, interface B. The model runs every author check
\* before every interface check; with more than one @policy the first error
\* answered then depends on source order, which no invariant here sees.
\* Only when all five pass does it create the collections, and it creates them
\* in one transaction: every collection of the SDL exists afterwards, or none.
\*
\* Who acts: the caller's request moving through the checks, then the create.
\* Whether each check would pass, and whether the create itself would fail, is
\* decided up front and kept in the "ok" variables, so the model explores every
\* combination.
\*
\* What must never happen: a collection created although a check should have
\* refused the request; a request that ends with only some of its collections.
\*
\* Code it models (crates/database/db/src/collection/ops/add/mod.rs):
\*   DB::add_collection              the whole sequence, through DB::add_collection_with;
\*     what a collection that already exists does there is AddCollectionIfMissing.tla
\*   check_collection_patch          nac
\*   prepare_new_collections         parse, validate, author and policy (check_policies,
\*     which calls validate_policy_attachment and validate_resource_interface)
\*   create_collections_atomic       the all-or-nothing create: one transaction,
\*     stage_new_collections in it, then one commit (collection/ops/create.rs)
\*   crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::add_collection  the same checks inside a transaction
\*   crates/database/db/src/txn/registry/views.rs add_view_collections  an AddView's view collections in a
\*     transaction: nac (add-view) in it, then all or none, by its savepoint
\* DB::add_collection owns errors; add_collection_checked keeps this same sequence.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Colls,        \* the collections the SDL describes
  Enforced,     \* which checks the database really runs (a subset of Checks)
  CreateMode    \* "Atomic" (one transaction) | "OneByOne" (one create per collection)

\* The five checks, in the order they run.
Checks == <<"nac", "parse", "validate", "author", "policy">>

\* Two collections are enough to show a half-created SDL.
ASSUME Cardinality(Colls) >= 2
ASSUME Enforced \subseteq {"nac", "parse", "validate", "author", "policy"}
ASSUME CreateMode \in {"Atomic", "OneByOne"}

VARIABLES
  ok,       \* ok[c] says whether check c would pass for this request, and ok["create"] whether the create itself would succeed
  step,     \* how far the request got: 1..5 is the next check, 6 is the create, 7 is finished
  created,  \* the collections that exist because of this request
  refused   \* the request ended with an error

vars == <<ok, step, created, refused>>

\* Every name an "ok" answer is kept under.
Keys == {"nac", "parse", "validate", "author", "policy", "create"}

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ ok \in [Keys -> BOOLEAN]
  /\ step \in 1..7
  /\ created \subseteq Colls
  /\ refused \in BOOLEAN

\* Any mix of answers can arrive; nothing exists and nothing has run yet.
Init ==
  /\ ok \in [Keys -> BOOLEAN]
  /\ step = 1
  /\ created = {}
  /\ refused = FALSE

\* Check number `step`. A failing check that the database enforces ends the
\* request with an error. Otherwise the request moves on, even if the check
\* would have failed (that is the bug a RED configuration plants).
RunCheck ==
  /\ step \in 1..5
  /\ LET c == Checks[step] IN
     IF c \in Enforced /\ ~ok[c]
       THEN /\ refused' = TRUE /\ step' = 7
       ELSE /\ refused' = refused /\ step' = step + 1
  /\ UNCHANGED <<ok, created>>

\* Atomic create: one transaction makes every collection or none of them.
CreateAtomic ==
  /\ step = 6 /\ CreateMode = "Atomic"
  /\ step' = 7
  /\ IF ok["create"]
       THEN /\ created' = Colls /\ refused' = refused
       ELSE /\ created' = {} /\ refused' = TRUE
  /\ UNCHANGED ok

\* One-by-one create: each collection is its own commit, so one that lands
\* stays even if a later one fails.
CreateOne ==
  /\ step = 6 /\ CreateMode = "OneByOne"
  /\ created # Colls
  /\ \E c \in Colls \ created : created' = created \cup {c}
  /\ UNCHANGED <<ok, step, refused>>

\* One-by-one create, a later collection fails: the request ends with an error
\* and the ones already created stay.
CreateOneFails ==
  /\ step = 6 /\ CreateMode = "OneByOne"
  /\ ~ok["create"] /\ created # {} /\ created # Colls
  /\ refused' = TRUE /\ step' = 7
  /\ UNCHANGED <<ok, created>>

\* One-by-one create, every collection landed: the request is done.
CreateOneDone ==
  /\ step = 6 /\ CreateMode = "OneByOne"
  /\ created = Colls
  /\ step' = 7
  /\ UNCHANGED <<ok, created, refused>>

Next == RunCheck \/ CreateAtomic \/ CreateOne \/ CreateOneFails \/ CreateOneDone

\* A finished request stays finished.
Done == step = 7 /\ UNCHANGED vars

Spec == Init /\ [][Next \/ Done]_vars

\* No collection exists unless every check would have passed.
INV_NoCollectionUnlessAllChecksPass ==
  created # {} => (ok["nac"] /\ ok["parse"] /\ ok["validate"] /\ ok["author"] /\ ok["policy"])

\* A finished request leaves all of its collections or none of them.
INV_AllOrNone == step = 7 => (created = {} \/ created = Colls)
====
