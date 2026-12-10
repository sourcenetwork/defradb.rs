/-!
# One node-access decision, made by the core, for every surface

The story, in plain words. With node access control (NAC) on, a caller asks
the node to do something: read or write a document, open a subscription,
read a document over REST, or read a block's signed material. The request
may come through the embedded node, FFI, the CLI, HTTP or a subscription,
and may run on its own (autocommit) or in a transaction the caller opened.

Whichever way it comes, the database core decides it, once: it walks the
permissions the operation needs in Go's order and refuses with the first one
the caller lacks. The node's own identity holds every permission. An
autocommit request reads the grants as they are; a request in an explicit
transaction reads them as that transaction sees them, and its commit fails
if they changed since, so what lands was allowed at the moment it landed.

What must never happen: two surfaces, or autocommit and a transaction on the
same grants, answering differently; the node's own identity refused; a write
landing for a caller that no longer holds its permissions; a REST read or a
signed-block read decided in another order than Go's; a refused subscription
streaming anything but its refusal.

Rust owner: crates/database/db/src/access/nac.rs `DB::check_node_access_as`,
`DB::check_node_access_in_txn`, `DB::decide_node_permissions_in_txn` (the one
decision, Go's order in one evaluation); crates/engine/query/src/runner/executor.rs `check_nac`,
`permission_for_operation` (every runner asks the core);
crates/engine/query/src/rest/operations.rs `RestOperationsImpl::check_read_access`
(REST reads); crates/database/db/src/block/verify.rs
`authorized_signed_block_bytes_as`, `check_signature_access` (signed blocks);
crates/engine/query/src/subscription.rs `OpenFailure::Invalid` (a refused
subscription ends). The TLA+ model is proofs/tla/NodeAccessCore.tla.
-/

namespace NodeAccessCore

-- The node permissions this file needs to tell apart.
inductive Perm where
  -- `get-collection`
  | collectionGet
  -- `read-document`
  | documentRead
  -- `update-document`
  | documentUpdate
  -- `verify-signature`
  | signatureVerify
  -- any other node permission
  | other
  deriving DecidableEq, Repr

-- Who asks: the node's own identity, a named identity, or no one (the
-- wildcard, which holds only what everyone was granted).
inductive Caller where
  -- the node's own identity
  | node
  -- an identity with a DID, numbered
  | named (id : Nat)
  -- a request that names no identity
  | anonymous
  deriving DecidableEq, Repr

-- Where a request arrives.
inductive Surface where
  -- the embedded node, in process
  | embedded
  -- the C foreign-function interface
  | ffi
  -- the `defradb client` command line
  | cli
  -- the HTTP server
  | http
  deriving DecidableEq, Repr

-- How a request runs.
inductive Mode where
  -- on its own
  | autocommit
  -- in a transaction the caller opened first
  | explicitTxn
  deriving DecidableEq, Repr

-- The grants: for each caller and permission, whether NAC grants it.
abbrev Grants := Caller → Perm → Bool

-- What the core says a caller holds: the node holds everything, anyone else
-- what it was granted.
def holds (g : Grants) : Caller → Perm → Bool
  -- the node's own identity holds every permission (Go's `checkNodeAccess`)
  | .node, _ => true
  -- everyone else holds what NAC grants it
  | c, p => g c p

-- Walk the permissions in order and stop at the first one not held;
-- `none` means every one is held.
def firstMissing (h : Perm → Bool) : List Perm → Option Perm
  -- nothing left to check: allowed
  | [] => none
  -- held: go on; not held: this is the refusal
  | q :: qs => if h q then firstMissing h qs else some q

-- The core's one decision for caller `c` on grants `g`, walking `order`
-- (the operation's permissions in Go's order).
def decide (g : Grants) (c : Caller) (order : List Perm) : Option Perm :=
  -- the first permission, in order, that `c` does not hold
  firstMissing (holds g c) order

-- The grants a request's check reads: the committed ones for autocommit,
-- the transaction's view of them in an explicit transaction.
def view (committed snapshot : Grants) : Mode → Grants
  -- autocommit opens its transaction at the call and reads what is there
  | .autocommit => committed
  -- an explicit transaction reads what it sees
  | .explicitTxn => snapshot

-- What a request gets on surface `s` in mode `m`: the core's decision on
-- the grants it reads. No surface adds or skips a check.
def answer (_s : Surface) (m : Mode) (committed snapshot : Grants)
    (c : Caller) (order : List Perm) : Option Perm :=
  -- the surface only carries the request to the core
  decide (view committed snapshot m) c order

-- Every surface gets the same answer for the same request.
theorem same_answer_on_every_surface (s₁ s₂ : Surface) (m : Mode)
    (committed snapshot : Grants) (c : Caller) (order : List Perm) :
    answer s₁ m committed snapshot c order = answer s₂ m committed snapshot c order := by
  -- the surface does not take part in the decision
  rfl

-- A transaction that sees the committed grants answers as autocommit does.
theorem txn_answers_as_autocommit (s : Surface) (g : Grants) (c : Caller)
    (order : List Perm) :
    answer s .explicitTxn g g c order = answer s .autocommit g g c order := by
  -- both modes read the same grants, so the core decides the same
  rfl

-- The node's own identity is never refused, on any grants, in any order.
theorem node_always_allowed (g : Grants) (order : List Perm) :
    decide g .node order = none := by
  -- one permission at a time: each is held by the node
  induction order with
  -- nothing to check: allowed
  | nil => rfl
  -- the first is held, and the rest are allowed
  | cons q qs ih => simpa [decide, firstMissing, holds] using ih

-- The check lets a caller through exactly when it holds everything listed.
theorem firstMissing_none_iff (h : Perm → Bool) (l : List Perm) :
    firstMissing h l = none ↔ ∀ q ∈ l, h q = true := by
  -- one permission at a time, along the list
  induction l with
  -- the empty list: allowed, and there is nothing to hold
  | nil => simp [firstMissing]
  -- one more permission: allowed iff it is held and the rest are allowed
  | cons q qs ih =>
    -- split on whether the first one is held
    by_cases hq : h q = true <;> simp [firstMissing, hq, ih]

-- A refusal names a permission on the list the caller lacks, and holds
-- every permission before it: Go's first missing one.
theorem refusal_is_first_missing (h : Perm → Bool) (l : List Perm) (q : Perm)
    (r : firstMissing h l = some q) :
    ∃ before after, l = before ++ q :: after ∧ h q = false ∧ ∀ p ∈ before, h p = true := by
  -- one permission at a time, along the list
  induction l with
  -- the empty list refuses nothing
  | nil => simp [firstMissing] at r
  -- one more permission: either it is the refusal or the rest refused
  | cons p ps ih =>
    -- split on whether the first one is held
    by_cases hp : h p = true
    -- held: the refusal came from the rest, and `p` joins the held prefix
    · simp [firstMissing, hp] at r
      obtain ⟨before, after, split, missing, held⟩ := ih r
      refine ⟨p :: before, after, by simp [split], missing, ?_⟩
      intro x hx
      -- `x` is `p`, which is held, or in the held prefix
      rcases List.mem_cons.1 hx with rfl | hx
      · exact hp
      · exact held x hx
    -- not held: `p` is the refusal, with nothing before it
    · simp [firstMissing, hp] at r
      subst r
      exact ⟨[], ps, rfl, by simpa using hp, by simp⟩

-- What a transaction reads is the grants at the revoke count it read at;
-- its commit succeeds only if no revoke committed since.
def commits (readAt commitAt : Nat) : Bool := readAt == commitAt

-- A write that lands holds, at the moment it lands, every permission it
-- needs: the decision it read was made on the grants still in force.
theorem landed_write_holds_at_commit (grantsAt : Nat → Grants) (c : Caller)
    (order : List Perm) (readAt commitAt : Nat)
    (allowed : decide (grantsAt readAt) c order = none)
    (landed : commits readAt commitAt = true) :
    ∀ p ∈ order, holds (grantsAt commitAt) c p = true := by
  -- the commit's version check says nothing changed since the read
  have same : readAt = commitAt := by simpa [commits] using landed
  -- so the grants read are the grants at commit, and all were held
  subst same
  exact (firstMissing_none_iff _ _).1 allowed

-- A REST document read: `get-collection` (Go's collection lookup), then
-- `read-document`.
def restRead : List Perm := [.collectionGet, .documentRead]

-- A REST reader without `get-collection` is refused `get-collection`,
-- whatever else it holds, as Go refuses it.
theorem rest_read_refused_get_collection_first (g : Grants) (c : Caller)
    (no : holds g c .collectionGet = false) :
    decide g c restRead = some .collectionGet := by
  -- the collection read is first and it is not held
  simp [decide, restRead, firstMissing, no]

-- The outcome of reading a block's signed material.
inductive SignedBlock where
  -- refused by NAC, naming the permission
  | notAuthorized (p : Perm)
  -- refused by document access control
  | documentRefused
  -- the block and its signature
  | material
  deriving DecidableEq, Repr

-- Reading signed block material: `verify-signature` first, then document
-- access control.
def signedBlock (g : Grants) (c : Caller) (documentAllows : Bool) : SignedBlock :=
  -- the node permission is checked before any block is read
  match decide g c [.signatureVerify] with
  -- refused: name the permission
  | some p => .notAuthorized p
  -- allowed: document access control decides
  | none => if documentAllows then .material else .documentRefused

-- A caller without `verify-signature` is refused it, whatever document
-- access control would say: no block is read for it.
theorem signed_block_needs_verify_signature (g : Grants) (c : Caller)
    (documentAllows : Bool) (no : holds g c .signatureVerify = false) :
    signedBlock g c documentAllows = .notAuthorized .signatureVerify := by
  -- the node check comes first and it refuses
  simp [signedBlock, decide, firstMissing, no]

-- What a subscription sends: an error, or a document.
inductive Sent (Doc : Type) where
  -- the refusal, naming the permission
  | refused (p : Perm)
  -- a document
  | doc (d : Doc)

-- A subscription's stream: a refused one sends its refusal and ends; an
-- allowed one sends the documents that arrive.
def stream {Doc : Type} (decision : Option Perm) (arrivals : List Doc) : List (Sent Doc) :=
  -- the decision is made once, when the subscription opens
  match decision with
  -- refused: the refusal is the only result
  | some p => [.refused p]
  -- allowed: every arrival is sent
  | none => arrivals.map .doc

-- A refused subscription sends its refusal and nothing else, however many
-- documents arrive.
theorem refused_stream_is_only_its_refusal {Doc : Type} (p : Perm) (arrivals : List Doc) :
    stream (some p) arrivals = [Sent.refused p] := by
  -- the refused branch ignores the arrivals
  rfl

end NodeAccessCore
