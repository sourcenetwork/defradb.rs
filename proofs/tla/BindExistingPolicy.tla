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
\*      registered - INV_ActivationRegisters;
\*   2. an old retained block is served as public while the active version is
\*      bound - INV_OldBlockUsesActivePolicy;
\*   3. the active version moves back to the policy-less version after the
\*      binding - INV_BindingStaysActive;
\*   4. a policy is bound by a caller who neither added it nor holds the
\*      grant - INV_BoundByAuthorized.
\*
\* Rust: DB::store_new_version and DB::register_retained_documents_for_binding
\* in crates/database/db/src/definition/patch/store.rs;
\* DB::effective_policy_for_version in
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
  MaxSteps           \* bounds the run

VARIABLES
  mayAttach,         \* the caller is the policy's author or holds add-dac-policy
  active,            \* the active version of the collection
  bound,             \* whether the policy has been bound
  registered,        \* whether all retained documents are registered
  served,            \* whether an old retained block has been served
  servedPolicy,      \* the policy the served old block carried
  steps              \* how many steps have run

vars == <<mayAttach, active, bound, registered, served, servedPolicy, steps>>

\* The policy an active version gives an old retained block.
PolicyOf(version) == IF version = Bound THEN "bound" ELSE "none"

\* Every variable has the kind of value it should.
TypeOK ==
  /\ mayAttach \in BOOLEAN
  /\ active \in {Old, Bound, NoActive}
  /\ bound \in BOOLEAN
  /\ registered \in BOOLEAN
  /\ served \in BOOLEAN
  /\ servedPolicy \in {"none", "bound"}
  /\ steps \in 0..MaxSteps

\* The collection starts policy-less with retained documents and no old block
\* has been served.
Init ==
  /\ mayAttach \in BOOLEAN
  /\ active = Old
  /\ bound = FALSE
  /\ registered = FALSE
  /\ served = FALSE
  /\ servedPolicy = "none"
  /\ steps = 0

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* Binding is one transaction: it activates the bound version and, when
\* RegisterOnBind is on, registers every retained document in that commit. The
\* transaction reads the caller's right to attach the policy first, as it reads
\* the grant it commits on (DB::validate_policy_binding), whether the version
\* is a changed one or an added one under a new ID.
Bind ==
  /\ Step
  /\ ChecksAttachment => mayAttach
  /\ active = Old
  /\ active' = Bound
  /\ bound' = TRUE
  /\ registered' = IF HasDocuments THEN RegisterOnBind ELSE TRUE
  /\ UNCHANGED <<mayAttach, served, servedPolicy>>

\* A peer asks for an old retained block after binding. Its serving policy is
\* the active version policy when UseActivePolicy is on, else the stale old
\* version record's policy.
ServeOldBlock ==
  /\ Step
  /\ active = Bound
  /\ served' = TRUE
  /\ servedPolicy' = IF UseActivePolicy THEN PolicyOf(active) ELSE PolicyOf(Old)
  /\ UNCHANGED <<mayAttach, active, bound, registered>>

\* An empty bound collection can be deactivated. A collection with retained
\* documents cannot, because that would discard its committed history.
DeactivateBound ==
  /\ Step
  /\ active = Bound
  /\ ~HasDocuments
  /\ active' = NoActive
  /\ UNCHANGED <<mayAttach, bound, registered, served, servedPolicy>>

\* An operator tries to reactivate the policy-less version after binding. The
\* version switch refuses it when RefusePolicyRemoval is on; the RED run turns
\* that guard off to show the collection becomes public again.
ActivateOld ==
  /\ Step
  /\ bound
  /\ active /= Old
  /\ ~RefusePolicyRemoval
  /\ active' = Old
  /\ UNCHANGED <<mayAttach, bound, registered, served, servedPolicy>>

\* A refused or unavailable switch leaves the collection unchanged while the
\* run advances toward its step bound.
Wait ==
  /\ Step
  /\ UNCHANGED <<mayAttach, active, bound, registered, served, servedPolicy>>

\* A run that reached its step bound stops with a stuttering step, so a green
\* run finishes without a deadlock.
Done == steps = MaxSteps /\ UNCHANGED vars

Next ==
  \/ Bind
  \/ ServeOldBlock
  \/ DeactivateBound
  \/ ActivateOld
  \/ Wait
  \/ Done

Spec == Init /\ [][Next]_vars

\* A policy is bound only by its author or an identity holding the grant.
INV_BoundByAuthorized == bound => mayAttach

\* No bound version is active before every retained document is registered.
INV_ActivationRegisters == active = Bound => registered

\* An old retained block served under a bound active version carries the
\* active binding, not the old version's policy-less record.
INV_OldBlockUsesActivePolicy == (active = Bound /\ served) => servedPolicy = "bound"

\* Once the policy is bound, the collection never returns to the policy-less
\* version. It may be bound again or deactivated, but never open.
INV_BindingStaysActive == bound => active /= Old

====
