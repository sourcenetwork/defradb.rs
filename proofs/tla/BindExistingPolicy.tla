---- MODULE BindExistingPolicy ----
\* The story, in plain words.
\*
\* A governed collection has an active version with no policy and retained
\* documents. An authenticated caller binds a policy. Only a policy's author
\* or an identity holding the node add-dac-policy grant may bind it; a caller
\* that may not is refused and none of the steps below runs. The binding is one
\* transaction: every retained document is registered and the new version is
\* activated together, or neither happens.
\*
\* A retained document block still names the old version, whose record has no
\* policy. Serving that block must resolve the policy through the active
\* version of the same collection, never through the old version record.
\*
\* An empty bound collection may be deactivated. From that no-active state,
\* activating any version still cannot restore the policy-less version.
\*
\* What must never happen:
\*   1. a bound version becomes active before all retained documents are
\*      registered - INV_ActivationRegisters. However it becomes active: a
\*      changed version, a version a patch adds under a new ID, or a stored
\*      inactive version carrying the policy (one a pre-existing store or an
\*      import left) that is activated later;
\*   2. an old retained block is served as public while the active version is
\*      bound - INV_OldBlockUsesActivePolicy;
\*   3. the active version moves back to the policy-less version after the
\*      binding - INV_BindingStaysActive;
\*   4. a policy is bound by a caller who neither added it nor holds the
\*      grant, including one whose grant was revoked between the check and the
\*      commit - INV_BoundByAuthorized;
\*   5. a policy reaches readers before its binding commits, so an aborted or
\*      conflicted transaction leaves one a reader trusted -
\*      INV_PublishedIsCommitted.
\*
\* A binding is durable when its transaction commits and reaches the collection
\* cache afterwards, in commit order (Publish). A reader resolves a block's
\* policy from the snapshot it reads at (DB::effective_policy_for_version_in_txn),
\* so a committed binding governs it before the cache publishes. A reader that
\* resolved through the cache between the two would serve an old retained
\* block as public (MC_BindExistingPolicy_Red_ServeBeforePublish, with
\* ResolvesFromSnapshot off).
\*
\* A version that becomes active with a policy its collection's current version
\* does not carry takes one path whichever way it arrives
\* (DB::register_binding): its caller is authorized and every retained document
\* registered in the transaction that activates it.
\*
\* Rust: DB::patch_collection_with_txn, activates_stored_version and
\* refuse_unheld_policy in crates/database/db/src/definition/patch/mod.rs;
\* DB::store_new_version, DB::register_binding and
\* DB::register_retained_documents_for_binding
\* in crates/database/db/src/definition/patch/store.rs;
\* DB::effective_policy_for_version_in_txn in
\* crates/database/db/src/collection/ops/lookup.rs;
\* DB::stage_active_collection_version in
\* crates/database/db/src/collection/ops/version.rs; DbBlockClassifier::attribute
\* in crates/surfaces/p2p-adapter/src/read_gate.rs; and
\* load_authorized_block_signature in crates/database/db/src/block/verify.rs.
EXTENDS Naturals

CONSTANTS
  Old,               \* the active version before binding
  Bound,             \* the newly bound version
  NoActive,          \* the collection has no active version
  RegisterOnBind,    \* TRUE: registration commits with activation
  UseActivePolicy,   \* TRUE: serving old blocks reads the active policy
  RefusePolicyRemoval, \* TRUE: an old policy-less version cannot be reactivated
  HasDocuments,      \* TRUE: retained documents must be registered
  ChecksAttachment,  \* TRUE: binding needs the policy's author or the add-dac-policy grant
  ValidatesRead,     \* TRUE: the commit conflicts if that right changed after it was read
  AddedRegisters,    \* TRUE: a version a patch adds registers the documents when it binds
  StoredChecks,      \* TRUE: activating a stored version that carries the policy checks the right
  StoredRegisters,   \* TRUE: activating it registers the retained documents
  PublishesAtCommit, \* TRUE: the policy reaches readers when the commit lands, not before
  ResolvesFromSnapshot, \* TRUE: serving reads the binding from the reading transaction's
                        \* snapshot, so a committed binding applies before it is published
  MaxSteps           \* bounds the run

VARIABLES
  mayAttach,         \* the caller is the policy's author or holds add-dac-policy now
  epoch,             \* how many times the right has changed
  staged,            \* the binding transaction has read the right and staged its writes
  sawEpoch,          \* the epoch of the right the binding transaction read
  rightAtBind,       \* the right the caller held when the binding committed
  storedBound,       \* an inactive version carrying the policy is stored
  active,            \* the active version of the collection
  bound,             \* whether the policy has been bound
  registered,        \* whether all retained documents are registered
  served,            \* whether an old retained block has been served
  servedPolicy,      \* the policy the served old block carried
  published,         \* the binding's policy is in the collection cache readers resolve through
  steps              \* how many steps have run

\* What the binding transaction read and recorded about the right to attach.
attachVars == <<epoch, staged, sawEpoch, rightAtBind, storedBound>>

vars == <<mayAttach, attachVars, active, bound, registered, served, servedPolicy, published, steps>>

\* The policy an active version gives an old retained block.
PolicyOf(version) == IF version = Bound THEN "bound" ELSE "none"

\* Every variable has the kind of value it should.
TypeOK ==
  /\ mayAttach \in BOOLEAN
  /\ epoch \in 0..MaxSteps
  /\ staged \in BOOLEAN
  /\ sawEpoch \in 0..MaxSteps
  /\ rightAtBind \in BOOLEAN
  /\ storedBound \in BOOLEAN
  /\ active \in {Old, Bound, NoActive}
  /\ bound \in BOOLEAN
  /\ registered \in BOOLEAN
  /\ served \in BOOLEAN
  /\ servedPolicy \in {"none", "bound"}
  /\ steps \in 0..MaxSteps
  /\ published \in BOOLEAN

\* The collection starts policy-less with retained documents and no old block
\* has been served. A store may already hold an inactive version that carries
\* the policy: a patch under an older release could add one, and an import
\* restores whatever the backup held. A patch of this release refuses to add
\* one (DB::patch_collection_with_txn).
Init ==
  /\ mayAttach \in BOOLEAN
  /\ epoch = 0
  /\ staged = FALSE
  /\ sawEpoch = 0
  /\ rightAtBind = FALSE
  /\ storedBound \in BOOLEAN
  /\ active = Old
  /\ bound = FALSE
  /\ registered = FALSE
  /\ served = FALSE
  /\ servedPolicy = "none"
  /\ steps = 0
  /\ published = FALSE

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* The caller's right to attach the policy changes while a binding is in
\* flight: its grant is revoked, or given again.
Revoke ==
  /\ Step
  /\ mayAttach' = ~mayAttach
  /\ epoch' = epoch + 1
  /\ UNCHANGED <<staged, sawEpoch, rightAtBind, storedBound, active, bound, registered, served, servedPolicy, published>>

\* The transaction that makes a version active reads the caller's right to
\* attach the policy, as it reads the grant it commits on
\* (DB::validate_policy_binding), and stages its writes. The right is read as a
\* version of itself: the commit conflicts if the right has been changed since,
\* even if it has been changed back. A caller with no right is refused here when
\* the check is enforced.
Stage ==
  /\ Step
  /\ ChecksAttachment => mayAttach
  /\ active = Old
  /\ ~staged
  /\ staged' = TRUE
  /\ sawEpoch' = epoch
  /\ published' = IF PublishesAtCommit THEN published ELSE TRUE
  /\ UNCHANGED <<mayAttach, epoch, rightAtBind, storedBound, active, bound, registered, served, servedPolicy>>

\* The staged read still stands at the commit: the right has not changed since,
\* or the commit does not validate its reads.
ReadStands == ValidatesRead => epoch = sawEpoch

\* A patch changes the version to one that binds the policy. It commits in one
\* transaction: it activates the bound version and, when RegisterOnBind is on,
\* registers every retained document in that commit.
Bind ==
  /\ Step
  /\ staged
  /\ ReadStands
  /\ active = Old
  /\ active' = Bound
  /\ bound' = TRUE
  /\ rightAtBind' = mayAttach
  /\ registered' = IF HasDocuments THEN RegisterOnBind ELSE TRUE
  /\ UNCHANGED <<mayAttach, epoch, staged, sawEpoch, storedBound, served, servedPolicy, published>>

\* A patch adds an active version under a new ID that binds the policy
\* (DB::store_added_version). It is checked and registered as a changed version
\* is, when AddedRegisters is on.
BindAdded ==
  /\ Step
  /\ staged
  /\ ReadStands
  /\ active = Old
  /\ active' = Bound
  /\ bound' = TRUE
  /\ rightAtBind' = mayAttach
  /\ registered' = IF HasDocuments THEN AddedRegisters ELSE TRUE
  /\ UNCHANGED <<mayAttach, epoch, staged, sawEpoch, storedBound, served, servedPolicy, published>>

\* A stored inactive version that carries the policy is made the active one
\* (DB::stage_active_collection_version). With StoredChecks it is checked as a
\* binding is and its read is validated; with StoredRegisters it registers the
\* retained documents. Without them it opens the documents under a policy
\* nobody registered them under, or to a caller with no right to attach it.
ActivateStored ==
  /\ Step
  /\ storedBound
  /\ active = Old
  /\ StoredChecks => (staged /\ ReadStands)
  /\ active' = Bound
  /\ bound' = TRUE
  /\ storedBound' = FALSE
  /\ rightAtBind' = mayAttach
  /\ registered' = IF HasDocuments THEN StoredRegisters ELSE TRUE
  /\ UNCHANGED <<mayAttach, epoch, staged, sawEpoch, served, servedPolicy, published>>

\* The collection cache publishes the committed binding. The commit is durable
\* first; the cache is published afterwards, in commit order, by a callback
\* (OnCommit::OrderedAndWait), so a reader that resolves through the cache sees
\* the old version until it runs.
Publish ==
  /\ Step
  /\ bound
  /\ ~published
  /\ published' = TRUE
  /\ UNCHANGED <<mayAttach, attachVars, active, bound, registered, served, servedPolicy>>

\* A peer asks for an old retained block after binding. Its serving policy is
\* the active version policy when UseActivePolicy is on, else the stale old
\* version record's policy. The active policy is what the reading transaction's
\* snapshot holds when ResolvesFromSnapshot is on, and else what the cache holds:
\* none until the binding is published.
ServeOldBlock ==
  /\ Step
  /\ active = Bound
  /\ served' = TRUE
  /\ servedPolicy' =
       IF UseActivePolicy
       THEN (IF ResolvesFromSnapshot \/ published THEN PolicyOf(active) ELSE "none")
       ELSE PolicyOf(Old)
  /\ UNCHANGED <<mayAttach, attachVars, active, bound, registered, published>>

\* An empty bound collection can be deactivated. A collection with retained
\* documents cannot, because that would discard its committed history.
DeactivateBound ==
  /\ Step
  /\ active = Bound
  /\ ~HasDocuments
  /\ active' = NoActive
  /\ UNCHANGED <<mayAttach, attachVars, bound, registered, served, servedPolicy, published>>

\* An operator tries to reactivate the policy-less version after binding. The
\* version switch refuses it when RefusePolicyRemoval is on; the RED run turns
\* that guard off to show the collection becomes public again.
ActivateOld ==
  /\ Step
  /\ bound
  /\ active /= Old
  /\ ~RefusePolicyRemoval
  /\ active' = Old
  /\ UNCHANGED <<mayAttach, attachVars, bound, registered, served, servedPolicy, published>>

\* A refused or unavailable switch leaves the collection unchanged while the
\* run advances toward its step bound.
Wait ==
  /\ Step
  /\ UNCHANGED <<mayAttach, attachVars, active, bound, registered, served, servedPolicy, published>>

\* A run that reached its step bound stops with a stuttering step, so a green
\* run finishes without a deadlock.
Done == steps = MaxSteps /\ UNCHANGED vars

Next ==
  \/ Revoke
  \/ Stage
  \/ Bind
  \/ Publish
  \/ BindAdded
  \/ ActivateStored
  \/ ServeOldBlock
  \/ DeactivateBound
  \/ ActivateOld
  \/ Wait
  \/ Done

Spec == Init /\ [][Next]_vars

\* A policy is bound only if its author or an identity holding the grant
\* commits it: the right held when the binding commits, not only when it was read.
INV_BoundByAuthorized == bound => rightAtBind

\* No bound version is active before every retained document is registered.
INV_ActivationRegisters == active = Bound => registered

\* An old retained block served under a bound active version carries the
\* active binding, not the old version's policy-less record.
INV_OldBlockUsesActivePolicy == (active = Bound /\ served) => servedPolicy = "bound"

\* Once the policy is bound, the collection never returns to the policy-less
\* version. It may be bound again or deactivated, but never open.
INV_BindingStaysActive == bound => active /= Old

\* A binding reaches readers only when its commit lands: nothing a transaction
\* has staged but not committed is published, so an abort has nothing to
\* withdraw and an uncommitted policy never overrides a committed one.
INV_PublishedIsCommitted == published => bound

====
