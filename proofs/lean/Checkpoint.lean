import ProtocolStatement

/-!
The decisions of the committee log, as pure functions. proofs/tla/EpochLog.tla
models who calls them and in what order; this file owns what each call answers.

The story. A log is ONE GOVERNED DOCUMENT of a DefraDB collection, and a block of
the log is a composite block of that document. A block names its parent as the
single entry of its `heads`; its height is its `priority`, which is inside the
block. A block with no head sits on the log's root. Two blocks on one parent are
two heads of the document: a fork. Both merge.

Content and address. The address of a block (its CID) covers the slot of its
proposer's signature, so one content can arrive under several addresses. A block IS
its content digest: parents, forks, signed statements and the read all go by
content. Two addresses with one content are one block.

Who decides. One committee runs one epoch: weighted seats, the quorum of the one
quorum policy (`ProtocolStatement.quorumOf`), and an approval weight for handing
the log on. The first committee is in the root, which is part of the collection's
identity. A HANDOFF in a block ends its epoch and names the next rules. A committee
is told from every other by its IDENTITY: the root, or the content digest of the
handoff block that named it. A block carries that identity as its `base`. An epoch
NUMBER is written in a block too, but it is only checked and never trusted: two
rival handoffs name two committees with the same number.

Three kinds of signed thing. A seat's CHECKPOINT STATEMENT is (author, committee
identity, this log, priority, content digest). A CERTIFICATE document is a block
with the seats whose statements it links. A FINALIZATION document is the engine's
own certificate of a block, signed for this log, published with the bodies of the
blocks from just above an accepted block up to its own (its SEGMENT) by a seat that
will not checkpoint that block, or that has stopped.

What is decided here, with the model's name where it has one.
 - `handoffValid`, `checkpointCertified` (Counts): approval and certification by
   weight.
 - `forkProof` (ForkProof), `statementConflict`, `conflictingSeats`: are two blocks
   of one committee a proof against a seat that signed both, and which seats do
   two documents convict?
 - `ruleOf`, `committeeOf`: the rules along one chain of handoffs.
 - `epochStart` (BaseVia), `blockValid` (BlockOK), `segmentValid` (SegOK), `judge`
   (Judge): the validator's verdict on one document from its own bytes and the
   accepted blocks it names: accept, evidence, reject with a reason, or need those
   contents.
 - `finalFor` (Covered), `conflicts` (Rival), `present`, `maySign` (CanReserve),
   `mustPublish` (MustPublish): what a seat does with a block its engine finalized.
 - `readUpTo`, `read`, `readBelow`, `readAll` (ReadSet, Halted): what a reader is
   told, or that the log is halted, from what it merged and its anchor, by content.
 - `mayPin` (Pinnable), `pinTarget`: may a reader pin this block as its anchor?
 - `acpAdmits` (AcpAdmits): the access-control door. It parks; it never judges.

What must hold, and is proved below.
 - Weighing: an outsider or a repeated seat adds nothing; more signers never undo a
   decision; with every weight 1 it is a head count.
 - Blame needs a real conflict under ONE committee, and then weighs at least
   `2 * quorum - total`. Blocks of two committees, and any pair with a finalization
   document, blame nobody.
 - A record kept by the chain check is never convicted, by any judge that holds at
   least the blocks the seat held (`honest_never_convicted_later`), and a seat that
   signs by `maySign` keeps such a record.
 - The verdict waits for nothing but accepted blocks the document names, is decided
   once they are given, reads only their entries, and never changes afterwards.
 - Nothing merges on a claim. A document that merges names the epoch start and
   rules that every accepted block it names gives, so it carries the quorum of a
   committee an accepted block gives. A child of a terminal block belongs to the
   committee the handoff named whatever epoch number it writes, so a retired
   committee can add nothing at or above a block that ended its epoch.
 - A finalization document or a block with several heads is never accepted.
   Evidence of a broken rule convicts the document's signers; a finalization of
   valid blocks convicts nobody.
 - A seat shown two conflicting finalizations stops, in whichever order they and
   its reservation come, and then publishes every finalization it holds.
 - The read is linked from the anchor without a gap and holds no rule-breaking
   block; a halt has a cause in contents, and behind it a merged, authenticated
   document; a halt never ends; while the log is not halted a read only grows, and
   two readers never read different blocks at one place; rearranging the rows
   changes nothing; a row that stands on nothing above the anchor changes nothing;
   blocks at and under the anchor never leave a read.
 - A block that may be pinned ended its epoch and lies under a block that names it
   as its epoch start; a halted reader pins nothing.

What this assumes.
 - Content digests do not collide: a content digest commits to the block's heads,
   priority and epoch number, to the epoch start and rules it names and to its
   handoff. Where a theorem needs it, it is the hypothesis `OneBlockPerContent`.
 - Every signature and statement has already been verified for the committee the
   document names, and a signer is given as its seat number in THAT committee. A
   key that holds no seat there is not a signer. Keys themselves are not modelled.
 - The engine is not looked into.
 - A seat holds the body of every block its engine finalized.

Limits of this file, stated where they apply. The seat's record is every block it
reserved (the design keeps the highest; that the two agree is not proved). `judge`
is one step: it is handed the accepted entries, and that those entries are the ones
earlier verdicts left is the caller's loop, which is in the model and not here; so
the theorems about a reader's rows (`halt_is_authenticated`) take the node's rows
as `heldRows` of its documents, and the theorems about a retired committee are
stated on entries and on rows separately. A segment is a list of bodies in which
every head of a body is the block it hangs from or a body before it; a publisher
must choose the block it hangs from low enough for that. The read can shrink above
the anchor when a halt comes (`halted_reader_can_read_less`).

Nothing in Rust implements any of this yet. The verdict is the contract of
`MergeValidator` (crates/database/db/src/merge/governance/validator.rs): accept
and evidence are both `MergeVerdict::Accept` there (the document merges), reject is
`Reject`, and need is `Defer` awaiting field keys that say "an accepted block with
this content", one per content named. The cases this file prints are for the
functions that will implement it.

Printing the cases. `Checkpoint.main` takes a subcommand: `handoff-cases`,
`certified-cases`, `rule-cases`, `walk-cases`, `conflict-cases`, `record-cases`,
`signrun-cases`, `fork-cases`, `seat-cases`, `transfer-cases`, `committee-cases`,
`start-cases`, `block-cases`, `judge-cases`, `read-cases`, `acp-cases`.
ProtocolCases.lean is the program that calls it:
`lake env lean --run ProtocolCases.lean checkpoint judge-cases`. Its `coverage`
subcommand counts, for every decision, the printed cases that took each branch.
-/
namespace Checkpoint

open Lean
open ProtocolStatement (Committee wsum wsum_overlap wsum_filter_le Statement IsFork Vote
  certified voted voters wellFormed_bound)

/-- Why something is wrong. These are the reasons the decisions in this file give,
and no others. -/
inductive Reason where
  -- The block is off the chain of a block the seat already signed in this epoch.
  | rivalChain
  -- The signing seats of the committee the document names weigh less than its quorum.
  | noQuorum
  -- The block names an epoch start or rules that its parent does not give it.
  | wrongEpochStart
  -- The block has more than one head.
  | twoHeads
  -- The block's priority is not one above its parent's.
  | badPriority
  -- The block is not in the epoch its parent puts it in.
  | badEpoch
  -- A handoff names rules the quorum policy does not allow.
  | malformedRule
  -- A handoff lacks the approval weight of the committee it leaves.
  | unapproved
  -- The document's signatures were made for another log.
  | otherLog
  -- A finalization document's segment does not hang together from the block it names.
  | brokenSegment
  -- The seat has stopped in this epoch.
  | stopped
  -- The block, or a block of its epoch under it, breaks a rule.
  | invalidBlock
  deriving DecidableEq, Repr

/-- The one input a `Check` is waiting for. -/
inductive Missing where
  -- A block, by content digest: a link in a walk between two blocks.
  | block (content : Nat)
  -- The handoff that ends this epoch.
  | handoff (epoch : Nat)
  deriving DecidableEq, Repr

/-- An answer of one of three kinds. `accept` carries the answer. `reject` says why
it is wrong on its own content, for ever. `need` names the one input that is
missing; ask again when it is there. -/
inductive Check (α : Type) where
  -- Decided, with the answer.
  | accept (value : α)
  -- Wrong for ever, and why.
  | reject (reason : Reason)
  -- Undecided until this input is held.
  | need (input : Missing)
  deriving DecidableEq, Repr

/-- Change the answer inside an accept and leave the other two kinds alone. -/
def Check.map {α β : Type} (f : α → β) : Check α → Check β
  -- An accept keeps its kind and gets the new answer.
  | .accept value => .accept (f value)
  -- A reject keeps its reason.
  | .reject reason => .reject reason
  -- A need still names the same input.
  | .need input => .need input

/-- Both of two checks must pass. A reject from either wins, because it is final;
otherwise the first need is passed on; otherwise both accepted. -/
def Check.and : Check Unit → Check Unit → Check Unit
  -- A reject on the left is final.
  | .reject reason, _ => .reject reason
  -- So is one on the right.
  | _, .reject reason => .reject reason
  -- No reject: a missing input on the left is named first.
  | .need input, _ => .need input
  -- Then one on the right.
  | _, .need input => .need input
  -- Both accepted.
  | .accept _, .accept _ => .accept ()

/-- If both checks together accept, each of them accepted. -/
theorem Check.and_accept (x y : Check Unit) (h : x.and y = .accept ()) :
    x = .accept () ∧ y = .accept () := by
  -- Look at each kind of each answer; only accept with accept gives accept.
  cases x <;> cases y <;> simp [Check.and] at h ⊢

/-- If each check accepts, both together accept. -/
theorem Check.and_of_accept (x y : Check Unit) (hx : x = .accept ()) (hy : y = .accept ()) :
    x.and y = .accept () := by
  -- Put the two accepts in and read the last line of the definition.
  rw [hx, hy]; rfl

/-- If both checks together reject, one of them rejected, for that reason. -/
theorem Check.and_reject (x y : Check Unit) (reason : Reason) (h : x.and y = .reject reason) :
    x = .reject reason ∨ y = .reject reason := by
  -- Look at each kind of each answer; a reject comes only from a reject.
  cases x <;> cases y <;> simp_all [Check.and]

/-- If one of two checks rejects, both together reject. -/
theorem Check.and_rejects (x y : Check Unit)
    (h : (∃ reason, x = .reject reason) ∨ (∃ reason, y = .reject reason)) :
    ∃ reason, x.and y = .reject reason := by
  -- Look at each kind of each answer; a reject on either side wins.
  cases x <;> cases y <;> simp_all [Check.and]

/-- If both checks together need an input, one of them needed that input. -/
theorem Check.and_need (x y : Check Unit) (input : Missing) (h : x.and y = .need input) :
    x = .need input ∨ y = .need input := by
  -- Look at each kind of each answer; a need comes only from a need.
  cases x <;> cases y <;> simp_all [Check.and]

/-! ## Weighing seats -/

/-- The seats of the committee that appear among `keys`, each once, in seat order.
A number that is not a seat is dropped, and a seat listed twice is kept once. -/
def seatsAmong (c : Committee) (keys : List Nat) : List Nat :=
  -- Walk the seats, each once, and keep the ones that are listed.
  (List.range c.seats).filter fun seat => keys.contains seat

/-- The weight of the committee's seats that appear among `keys`. -/
def weightOf (c : Committee) (keys : List Nat) : Nat :=
  -- Add up the weights of the seats found.
  wsum c.weight (seatsAmong c keys)

/-- The decision the code makes: does a handoff out of committee `c` carry enough
approval? The seats of `c` among the approvers must weigh at least the approval
weight. An approval weight of zero approves nothing: a rule that asks nobody is not
a rule. -/
def handoffValid (c : Committee) (approvalWeight : Nat) (approvers : List Nat) : Bool :=
  -- The approval weight is set, and the approving seats weigh at least it.
  decide (1 ≤ approvalWeight ∧ approvalWeight ≤ weightOf c approvers)

/-- The decision the code makes: do these signers certify a checkpoint under
committee `c`? The seats of `c` among the signers must weigh at least the quorum. A
committee with no quorum set certifies nothing. -/
def checkpointCertified (c : Committee) (signers : List Nat) : Bool :=
  -- The quorum is set, and the signing seats weigh at least it.
  decide (0 < c.quorum ∧ c.quorum ≤ weightOf c signers)

/-- The weight depends only on which seats are listed, not on how the list is
written. -/
theorem weightOf_congr (c : Committee) (keys keys' : List Nat)
    (h : ∀ seat, seat < c.seats → keys.contains seat = keys'.contains seat) :
    weightOf c keys = weightOf c keys' := by
  -- Open the two definitions: the same walk over the seats with two tests.
  unfold weightOf seatsAmong
  -- The two tests agree on every seat, so they keep the same seats.
  rw [List.filter_congr (fun seat hs => h seat (List.mem_range.mp hs))]

/-- An outsider adds nothing: listing a number that is not a seat changes no
weight. -/
theorem outsider_adds_nothing (c : Committee) (x : Nat) (keys : List Nat)
    (h : c.seats ≤ x) : weightOf c (x :: keys) = weightOf c keys := by
  -- It is enough that every seat is listed in one exactly when in the other.
  apply weightOf_congr
  -- Take a seat.
  intro seat hs
  -- It is below the number of seats, so it is not the outsider.
  have hne : seat ≠ x := by omega
  -- So the longer list holds it exactly when the shorter one does.
  simp [List.contains_cons, hne]

/-- A repeated seat adds nothing: listing a number already listed changes no
weight. -/
theorem repeat_adds_nothing (c : Committee) (x : Nat) (keys : List Nat)
    (h : x ∈ keys) : weightOf c (x :: keys) = weightOf c keys := by
  -- It is enough that every seat is listed in one exactly when in the other.
  apply weightOf_congr
  -- Take a seat.
  intro seat _
  -- Either it is the repeated number or it is not.
  by_cases hx : seat = x
  -- It is: both lists hold it.
  · simp [hx, h]
  -- It is not: the extra entry does not matter.
  · simp [List.contains_cons, hx]

/-- An outsider among the approvers changes no handoff decision. -/
theorem handoff_ignores_outsider (c : Committee) (approvalWeight x : Nat)
    (approvers : List Nat) (h : c.seats ≤ x) :
    handoffValid c approvalWeight (x :: approvers) = handoffValid c approvalWeight approvers := by
  -- The decision reads the approvers only through their weight, which is unchanged.
  simp [handoffValid, outsider_adds_nothing c x approvers h]

/-- A repeated approver changes no handoff decision. -/
theorem handoff_ignores_repeat (c : Committee) (approvalWeight x : Nat)
    (approvers : List Nat) (h : x ∈ approvers) :
    handoffValid c approvalWeight (x :: approvers) = handoffValid c approvalWeight approvers := by
  -- The decision reads the approvers only through their weight, which is unchanged.
  simp [handoffValid, repeat_adds_nothing c x approvers h]

/-- Keeping more of a list never weighs less. -/
theorem wsum_filter_mono (w : Nat → Nat) (l : List Nat) (p q : Nat → Bool)
    (h : ∀ x, x ∈ l → p x = true → q x = true) :
    wsum w (l.filter p) ≤ wsum w (l.filter q) := by
  -- By induction on the list.
  induction l with
  -- Nothing to weigh in an empty list.
  | nil => simp [wsum]
  -- One more entry.
  | cons x xs ih =>
    -- The rest of the list obeys the same rule.
    have ih' := ih (fun y hy => h y (List.mem_cons_of_mem x hy))
    -- Is the entry kept by the first test?
    cases hp : p x with
    -- No: the left side skips it, and the right side adds its weight or nothing.
    | false => cases hq : q x <;> simp [List.filter_cons, hp, hq, wsum] <;> omega
    -- Yes: then the second test keeps it too, and both sides add its weight.
    | true =>
      -- The second test keeps what the first keeps.
      have hq : q x = true := h x (List.mem_cons_self x xs) hp
      -- Both sides add the same weight.
      simp [List.filter_cons, hp, hq, wsum]; omega

/-- More keys never weigh less. -/
theorem weightOf_mono (c : Committee) (keys keys' : List Nat)
    (h : ∀ x, x ∈ keys → x ∈ keys') : weightOf c keys ≤ weightOf c keys' := by
  -- Open the definitions: the same walk over the seats with two tests.
  unfold weightOf seatsAmong
  -- A seat listed in the smaller list is listed in the larger one.
  apply wsum_filter_mono
  -- Take a seat that the first test keeps.
  intro seat _ hk
  -- It is in the first list, so it is in the second.
  exact List.contains_iff_mem.mpr (h seat (List.contains_iff_mem.mp hk))

/-- More approvers never undo a handoff: a valid handoff stays valid when further
approvals arrive. -/
theorem handoffValid_mono (c : Committee) (approvalWeight : Nat) (approvers more : List Nat)
    (h : ∀ x, x ∈ approvers → x ∈ more)
    (hv : handoffValid c approvalWeight approvers = true) :
    handoffValid c approvalWeight more = true := by
  -- Read the two facts out of the decision.
  have ⟨h1, h2⟩ := of_decide_eq_true hv
  -- The larger list weighs at least as much.
  have hm := weightOf_mono c approvers more h
  -- So it still reaches the approval weight.
  exact decide_eq_true ⟨h1, by omega⟩

/-- More signers never undo a certificate. -/
theorem checkpointCertified_mono (c : Committee) (signers more : List Nat)
    (h : ∀ x, x ∈ signers → x ∈ more)
    (hv : checkpointCertified c signers = true) : checkpointCertified c more = true := by
  -- Read the two facts out of the decision.
  have ⟨h1, h2⟩ := of_decide_eq_true hv
  -- The larger list weighs at least as much.
  have hm := weightOf_mono c signers more h
  -- So it still reaches the quorum.
  exact decide_eq_true ⟨h1, by omega⟩

/-- Entries that each weigh 1 weigh as much as there are of them. -/
theorem wsum_ones (w : Nat → Nat) (l : List Nat) (h : ∀ x, x ∈ l → w x = 1) :
    wsum w l = l.length := by
  -- By induction on the list.
  induction l with
  -- An empty list weighs nothing and has no entries.
  | nil => rfl
  -- One more entry weighs 1 and adds one to the count.
  | cons x xs ih =>
    -- The rest weighs its length.
    have ih' := ih (fun y hy => h y (List.mem_cons_of_mem x hy))
    -- The entry weighs 1.
    have hx := h x (List.mem_cons_self x xs)
    -- Add the two.
    simp [wsum, hx, ih']; omega

/-- With every seat weighing 1, the weight is a head count of distinct seats. -/
theorem weightOf_head_count (c : Committee) (keys : List Nat)
    (h : ∀ seat, seat < c.seats → c.weight seat = 1) :
    weightOf c keys = (seatsAmong c keys).length := by
  -- Every seat found is a seat, so it weighs 1.
  apply wsum_ones
  -- Take one of the seats found.
  intro seat hs
  -- It came from the range of seats.
  exact h seat (List.mem_range.mp (List.mem_filter.mp hs).1)

/-- With every seat weighing 1, a handoff is decided by counting distinct approving
seats. -/
theorem handoff_is_head_count (c : Committee) (approvalWeight : Nat) (approvers : List Nat)
    (h : ∀ seat, seat < c.seats → c.weight seat = 1) :
    handoffValid c approvalWeight approvers
      = decide (1 ≤ approvalWeight ∧ approvalWeight ≤ (seatsAmong c approvers).length) := by
  -- Replace the weight by the head count.
  simp [handoffValid, weightOf_head_count c approvers h]

/-- No list of keys weighs more than the whole committee. -/
theorem weightOf_at_most_total (c : Committee) (keys : List Nat) :
    weightOf c keys ≤ c.total :=
  -- The seats found are some of the seats.
  wsum_filter_le c.weight (List.range c.seats) fun seat => keys.contains seat

/-- A checkpoint's signers written as votes for ProtocolStatement.lean: each signer
votes for the block's content, as the claim, in one slot of one epoch. -/
def checkpointVotes (epoch slot claim : Nat) (signers : List Nat) : List Vote :=
  -- One vote per listed signer.
  signers.map fun seat => ⟨seat, epoch, slot, claim⟩

/-- A seat voted among a checkpoint's votes exactly when it is listed as a signer. -/
theorem voted_checkpointVotes (epoch slot claim : Nat) (signers : List Nat) (seat : Nat) :
    voted (checkpointVotes epoch slot claim signers) epoch slot claim seat
      = signers.contains seat := by
  -- By induction on the signers.
  induction signers with
  -- Nobody signed: no vote, and nobody listed.
  | nil => rfl
  -- One more signer: its vote matches exactly when it is the seat asked about.
  | cons x xs ih =>
    -- Open the vote test on both sides.
    simp only [voted, checkpointVotes, List.map_cons, List.any_cons, List.contains_cons] at ih ⊢
    -- The rest agrees by induction; the head compares the two seats in either order.
    rw [ih]; simp [BEq.comm]

/-- A checkpoint is certified exactly when ProtocolStatement's `certified` says its
signers, written as votes for the block's content, certify that content. So this is
the same decision, and that file's theorems about certificates apply to it. -/
theorem checkpointCertified_eq_certified (c : Committee) (epoch slot claim : Nat)
    (signers : List Nat) :
    checkpointCertified c signers
      = certified c epoch slot claim (checkpointVotes epoch slot claim signers) := by
  -- The seats that voted are the seats listed.
  have hv : voters c epoch slot claim (checkpointVotes epoch slot claim signers)
      = seatsAmong c signers := by
    -- Both walk the seats; the two tests agree on every seat.
    unfold voters seatsAmong
    exact List.filter_congr fun seat _ => voted_checkpointVotes epoch slot claim signers seat
  -- With the same seats the two decisions are the same sentence.
  simp [checkpointCertified, certified, weightOf, hv]

/-- A heavy seat decides alone. With weights 3 and 1 and the policy's quorum 3, seat
0 certifies a checkpoint by itself and seat 1 by itself certifies nothing. -/
theorem heavy_seat_certifies_alone :
    checkpointCertified ⟨[3, 1], 3⟩ [0] = true ∧ checkpointCertified ⟨[3, 1], 3⟩ [1] = false := by
  -- Run the two computations.
  decide

/-! ## Blocks and ancestry -/

/-- A block of the log, as far as ancestry needs it. It is a composite block of the
governed document. Its identity is `content`, the digest of the block without its
proposer's signature; its address is not here because nothing may depend on it. Its
committee is known by `base`, never by the epoch number. -/
structure Block where
  -- The content digest: the block's name.
  content : Nat
  -- The epoch number it writes. Nothing trusts it: it is only checked.
  epoch : Nat
  -- Its priority: one above its parent's. This is the block's height.
  priority : Nat
  -- The content digests it builds on. One entry: its parent. None: it sits on the
  -- root. More than one: it breaks a rule.
  heads : List Nat
  -- The block that started its epoch, as the block names it: the content digest of
  -- the handoff block that named its committee, or none for the log's root. This is
  -- the IDENTITY of its committee. Two committees with the same weights are told
  -- apart by it, and an epoch number is never used for that.
  base : Option Nat
  deriving DecidableEq, Repr

/-- The parent a block names: its one head. A block with no head sits on the root
and has none. A block with several heads names no parent. -/
def Block.parent (b : Block) : Option Nat :=
  match b.heads with
  -- Exactly one head: that is the parent.
  | [head] => some head
  -- None or several: no parent.
  | _ => none

/-- The block with this content among the blocks held (the VIEW), if any. -/
def blockOf (view : List Block) (content : Nat) : Option Block :=
  -- The first block held under that content digest.
  view.find? fun b => b.content == content

/-- A block found under a content digest has that content. -/
theorem blockOf_content (view : List Block) (content : Nat) (b : Block)
    (h : blockOf view content = some b) : b.content = content := by
  -- What `find?` returns passes its test.
  have := List.find?_some h
  -- The test compares the content digest.
  simpa using this

/-- Where a walk down parent links ends. -/
inductive Walk where
  -- It took every step and stands on the block with this content.
  | reached (content : Nat)
  -- The epoch's chain does not go that far down: a parent is in another epoch (the
  -- epoch started above) or is not exactly one lower (a broken link).
  | ended
  -- A parent on the way is not held: this is its content.
  | missing (content : Nat)
  deriving DecidableEq, Repr

/-- Walk `steps` parent links down from `cur`, staying inside its epoch: among the
blocks that name the same epoch start. -/
def descend (view : List Block) : Nat → Block → Walk
  -- No steps left: this is the block.
  | 0, cur => .reached cur.content
  -- One more step: look at the parent.
  | steps + 1, cur =>
    match cur.parent with
    -- No parent named: the block sits on the root, and the chain ends.
    | none => .ended
    | some head =>
      match blockOf view head with
      -- The parent is not held: name it.
      | none => .missing head
      -- The parent is held.
      | some p =>
        -- Same epoch start and exactly one lower: keep walking from it.
        if p.base = cur.base ∧ p.priority + 1 = cur.priority then descend view steps p
        -- Otherwise the epoch's chain ends here.
        else .ended

/-- Is `lo` on the epoch chain under `hi`? Walk from `hi` down to `lo`'s priority and
compare contents. Used only with `lo` not higher than `hi`. -/
def below (view : List Block) (lo hi : Block) : Check Bool :=
  -- Walk down as many steps as the priorities differ.
  match descend view (hi.priority - lo.priority) hi with
  -- A block was reached: it is `lo` or it is a rival at `lo`'s priority.
  | .reached content => .accept (content == lo.content)
  -- The chain ends above `lo`'s priority: `lo` is not under `hi`.
  | .ended => .accept false
  -- A linking block is missing: an ancestor of `hi`.
  | .missing content => .need (.block content)

/-- Are two blocks of one epoch on one chain: is one the other or an ancestor of it
inside the epoch? It never rejects, and it needs nothing but a missing ancestor of
the higher block. -/
def sameChain (view : List Block) (x y : Block) : Check Bool :=
  -- Walk from the higher one down to the lower one.
  if x.priority ≤ y.priority then below view x y else below view y x

/-- The order of the two blocks does not matter. -/
theorem sameChain_comm (view : List Block) (x y : Block) :
    sameChain view x y = sameChain view y x := by
  -- Open the definition on both sides.
  unfold sameChain
  -- Which of the two is not higher than the other?
  by_cases h1 : x.priority ≤ y.priority <;> by_cases h2 : y.priority ≤ x.priority
  -- Both: the priorities are equal, no steps are walked, and the contents are compared.
  · have e1 : y.priority - x.priority = 0 := by omega
    have e2 : x.priority - y.priority = 0 := by omega
    -- Comparing two numbers gives the same answer in either order.
    simp [h1, h2, below, e1, e2, descend, BEq.comm]
  -- Only the first: both sides walk from `y` down to `x`.
  · simp [h1, h2]
  -- Only the second: both sides walk from `x` down to `y`.
  · simp [h1, h2]
  -- Neither: impossible for two numbers.
  · omega

/-- A block is on one chain with itself. -/
theorem sameChain_self (view : List Block) (x : Block) : sameChain view x x = .accept true := by
  -- No steps are walked and the content equals itself.
  simp [sameChain, below, descend]

/-- Two blocks at one priority are on one chain exactly when their contents are equal,
and no linking block is needed to say so. -/
theorem sameChain_same_priority (view : List Block) (x y : Block) (h : x.priority = y.priority) :
    sameChain view x y = .accept (y.content == x.content) := by
  -- No steps are walked, so the answer is the comparison of the two contents.
  simp [sameChain, below, descend, h]

/-- The chain check never rejects. -/
theorem sameChain_never_rejects (view : List Block) (x y : Block) (reason : Reason) :
    sameChain view x y ≠ .reject reason := by
  -- A walk from a higher block to a lower one never answers with a reject.
  have hbelow : ∀ lo hi : Block, below view lo hi ≠ .reject reason := by
    intro lo hi
    -- Each of the walk's three ends becomes a yes, a no or a need.
    unfold below
    cases descend view (hi.priority - lo.priority) hi <;> simp
  -- So neither does the check, whichever block is higher.
  unfold sameChain
  by_cases hh : x.priority ≤ y.priority
  · simp only [hh, if_true]; exact hbelow x y
  · simp only [hh, if_false]; exact hbelow y x

/-- The only thing the chain check ever needs is a block. -/
theorem sameChain_needs_a_block (view : List Block) (x y : Block) (input : Missing)
    (h : sameChain view x y = .need input) : ∃ content, input = .block content := by
  -- The same for a walk from a named higher block to a named lower one.
  have hbelow : ∀ lo hi : Block, below view lo hi = .need input →
      ∃ content, input = .block content := by
    intro lo hi hb
    -- Only a walk that stopped at a missing parent gives a need, naming that parent.
    unfold below at hb
    cases hd : descend view (hi.priority - lo.priority) hi with
    | reached content => simp [hd] at hb
    | ended => simp [hd] at hb
    | missing content => simp [hd] at hb; exact ⟨content, hb.symm⟩
  -- Whichever block is higher.
  unfold sameChain at h
  by_cases hh : x.priority ≤ y.priority
  · simp only [hh, if_true] at h; exact hbelow x y h
  · simp only [hh, if_false] at h; exact hbelow y x h

/-! ## The seat's rule: sign on one chain per epoch -/

/-- Does block `b` agree with one block the seat has signed? A signed block of
another epoch says nothing about `b`. One of the same epoch must be on one chain
with `b`. -/
def agrees (view : List Block) (recorded b : Block) : Check Unit :=
  -- Another epoch: no constraint.
  if recorded.base ≠ b.base then .accept ()
  else
    -- The same epoch: are the two on one chain?
    match sameChain view recorded b with
    -- Yes: `b` extends or repeats what was signed.
    | .accept true => .accept ()
    -- No: `b` is on a rival chain.
    | .accept false => .reject .rivalChain
    -- `sameChain` never rejects; kept so the function covers every case.
    | .reject reason => .reject reason
    -- A linking block is missing.
    | .need input => .need input

/-- The decision the code makes before a seat signs a checkpoint of block `b`.
`view` is the blocks the seat holds; `record` is its durable record, the blocks it
has signed (content, epoch, priority and heads of each). Accept: `b` is on one chain
with every recorded block of its epoch. Reject, with reason `rivalChain`: `b`
conflicts with a recorded block. Need: only ever a block, and only an ancestor that
links the higher of `b` and a recorded block down to the lower one
(`recordAgrees_needs_only_a_block`). It never asks for the offered block, for a recorded
block, for a handoff or for a checkpoint. -/
def recordAgrees (view : List Block) : List Block → Block → Check Unit
  -- Nothing recorded: nothing to disagree with.
  | [], _ => .accept ()
  -- Check the first recorded block and the rest.
  | recorded :: rest, b => (agrees view recorded b).and (recordAgrees view rest b)

/-- An agreement with a block of the same epoch means the two are on one chain. -/
theorem agrees_accept_same_epoch (view : List Block) (recorded b : Block)
    (he : recorded.base = b.base) (h : agrees view recorded b = .accept ()) :
    sameChain view recorded b = .accept true := by
  -- Open the agreement: the epochs are equal.
  simp only [agrees, he, ne_eq, not_true_eq_false, if_false] at h
  -- Look at what the chain check said; only "yes" gives an accept.
  cases hc : sameChain view recorded b with
  -- A decided answer: true is the claim, false would have been a reject.
  | accept value => cases value <;> simp [hc] at h ⊢
  -- A reject would have been a reject.
  | reject reason => simp [hc] at h
  -- A need would have been a need.
  | need input => simp [hc] at h

/-- Blocks on one chain agree. -/
theorem agrees_of_sameChain (view : List Block) (recorded b : Block)
    (h : sameChain view recorded b = .accept true) : agrees view recorded b = .accept () := by
  -- Whatever the epochs, the answer is an accept.
  by_cases he : recorded.base = b.base <;> simp [agrees, he, h]

/-- The only reason an agreement is ever refused is a rival chain. -/
theorem agrees_reject_reason (view : List Block) (recorded b : Block) (reason : Reason)
    (h : agrees view recorded b = .reject reason) : reason = .rivalChain := by
  -- Are the two in one epoch?
  by_cases he : recorded.base = b.base
  -- Yes: look at what the chain check said.
  · simp only [agrees, he, ne_eq, not_true_eq_false, if_false] at h
    cases hc : sameChain view recorded b with
    -- A decided answer: a "no" is the rival chain; a "yes" is no reject.
    | accept value => cases value <;> simp [hc] at h; exact h.symm
    -- The chain check never rejects.
    | reject other => exact absurd hc (sameChain_never_rejects view recorded b other)
    -- A need is no reject.
    | need input => simp [hc] at h
  -- No: the answer was an accept, not a reject.
  · simp [agrees, he] at h

/-- If the whole record agrees, each recorded block agrees. -/
theorem recordAgrees_accept (view : List Block) (record : List Block) (b : Block)
    (h : recordAgrees view record b = .accept ()) :
    ∀ recorded, recorded ∈ record → agrees view recorded b = .accept () := by
  -- By induction on the record.
  induction record with
  -- An empty record has no entries.
  | nil => intro recorded hr; cases hr
  -- One more entry.
  | cons first rest ih =>
    -- Both the first entry and the rest accepted.
    have ⟨h1, h2⟩ := Check.and_accept _ _ h
    -- Take an entry: it is the first or one of the rest.
    intro recorded hr
    cases List.mem_cons.mp hr with
    -- The first.
    | inl he => rw [he]; exact h1
    -- One of the rest.
    | inr hm => exact ih h2 recorded hm

/-- If each recorded block agrees, the whole record agrees. -/
theorem recordAgrees_of_forall (view : List Block) (record : List Block) (b : Block)
    (h : ∀ recorded, recorded ∈ record → agrees view recorded b = .accept ()) :
    recordAgrees view record b = .accept () := by
  -- By induction on the record.
  induction record with
  -- An empty record agrees.
  | nil => rfl
  -- One more entry: it agrees, and so does the rest.
  | cons first rest ih =>
    exact Check.and_of_accept _ _ (h first (List.mem_cons_self first rest))
      (ih fun recorded hr => h recorded (List.mem_cons_of_mem first hr))

/-- The only reason `recordAgrees` ever rejects is a rival chain. -/
theorem recordAgrees_reject_reason (view : List Block) (record : List Block) (b : Block)
    (reason : Reason) (h : recordAgrees view record b = .reject reason) : reason = .rivalChain := by
  -- By induction on the record.
  induction record with
  -- An empty record accepts.
  | nil => simp [recordAgrees] at h
  -- One more entry: the reject came from it or from the rest.
  | cons first rest ih =>
    cases Check.and_reject _ _ reason h with
    -- From the first entry: an agreement refused.
    | inl h1 => exact agrees_reject_reason view first b reason h1
    -- From the rest: by induction.
    | inr h2 => exact ih h2

/-- If one recorded block conflicts, `recordAgrees` rejects, whatever else is missing. -/
theorem recordAgrees_rejects (view : List Block) (record : List Block) (b recorded : Block)
    (hr : recorded ∈ record) (h : agrees view recorded b = .reject .rivalChain) :
    recordAgrees view record b = .reject .rivalChain := by
  -- First: some reject comes out.
  have some : ∃ reason, recordAgrees view record b = .reject reason := by
    -- By induction on the record.
    induction record with
    -- An empty record has no entries.
    | nil => cases hr
    -- One more entry: the conflict is the first entry or in the rest.
    | cons first rest ih =>
      cases List.mem_cons.mp hr with
      -- The first: a reject on the left.
      | inl he => exact Check.and_rejects _ _ (Or.inl ⟨.rivalChain, by rw [← he]; exact h⟩)
      -- In the rest: a reject on the right.
      | inr hm => exact Check.and_rejects _ _ (Or.inr (ih hm))
  -- And the only reason there is, is the rival chain.
  have ⟨reason, hreason⟩ := some
  rw [hreason, recordAgrees_reject_reason view record b reason hreason]

/-- `recordAgrees` never needs anything but a block: a missing link between the offered
block and a recorded one. -/
theorem recordAgrees_needs_only_a_block (view : List Block) (record : List Block) (b : Block)
    (input : Missing) (h : recordAgrees view record b = .need input) :
    ∃ content, input = .block content := by
  -- By induction on the record.
  induction record with
  -- An empty record accepts.
  | nil => simp [recordAgrees] at h
  -- One more entry: the need came from it or from the rest.
  | cons first rest ih =>
    cases Check.and_need _ _ input h with
    -- From the first entry.
    | inl h1 =>
      -- Are the two in one epoch?
      by_cases he : first.base = b.base
      -- Yes: the need came from the chain check, which only needs blocks.
      · simp only [agrees, he, ne_eq, not_true_eq_false, if_false] at h1
        cases hc : sameChain view first b with
        | accept value => cases value <;> simp [hc] at h1
        | reject reason => simp [hc] at h1
        | need other =>
          simp [hc] at h1
          exact sameChain_needs_a_block view first b input (by rw [hc, h1])
      -- No: the answer was an accept, not a need.
      · simp [agrees, he] at h1
    -- From the rest: by induction.
    | inr h2 => exact ih h2

/-- A block at an already-signed priority of the same epoch, with another content, is
rejected: whatever else is held or missing, the seat will not sign it. -/
theorem rival_at_signed_priority_is_rejected (view : List Block) (record : List Block)
    (signed b : Block) (hr : signed ∈ record)
    (he : signed.base = b.base) (hh : signed.priority = b.priority)
    (hd : signed.content ≠ b.content) : recordAgrees view record b = .reject .rivalChain := by
  -- The recorded block and `b` are at one priority with two contents: not one chain.
  have hc : sameChain view signed b = .accept false := by
    rw [sameChain_same_priority view signed b hh]
    -- The content comparison is false, in either order.
    have hne : b.content ≠ signed.content := fun e => hd e.symm
    simp [hne]
  -- So `b` disagrees with that recorded block, and one disagreement rejects.
  exact recordAgrees_rejects view record b signed hr (by simp [agrees, he, hc])

/-- What an honest seat has signed, newest first, is an HONEST RUN: each block was
signed only after `recordAgrees` accepted it against the record of everything signed
before it. The record is exactly the blocks signed. -/
def HonestRun (view : List Block) : List Block → Prop
  -- Having signed nothing is honest.
  | [] => True
  -- The earlier signatures were honest, and this one passed the check against them.
  | b :: earlier => HonestRun view earlier ∧ recordAgrees view earlier b = .accept ()

/-- What the seat does when offered block `b`: sign it and record it if `recordAgrees`
accepts, and otherwise change nothing. `signed` is newest first. -/
def sign (view : List Block) (signed : List Block) (b : Block) : List Block :=
  -- Sign only on an accept.
  if recordAgrees view signed b = .accept () then b :: signed else signed

/-- The blocks a seat ends up having signed when offered these blocks in this
order, starting from an empty record. -/
def signAll (view : List Block) (offers : List Block) : List Block :=
  -- Take the offers one at a time.
  offers.foldl (sign view) []

/-- One step of the seat keeps its run honest. -/
theorem sign_honest (view : List Block) (signed : List Block) (b : Block)
    (h : HonestRun view signed) : HonestRun view (sign view signed b) := by
  -- Open the step.
  unfold sign
  -- Did the check accept?
  by_cases hm : recordAgrees view signed b = .accept ()
  -- Yes: the new block was accepted against the record so far.
  · simp only [hm, if_true]; exact ⟨h, hm⟩
  -- No: nothing changed.
  · simp only [hm, if_false]; exact h

/-- Whatever is offered, in whatever order, the seat's run is honest. -/
theorem signAll_honest (view : List Block) (offers : List Block) :
    HonestRun view (signAll view offers) := by
  -- A stronger statement: starting from any honest run, the offers keep it honest.
  have general : ∀ (offers signed : List Block), HonestRun view signed →
      HonestRun view (offers.foldl (sign view) signed) := by
    -- By induction on the offers.
    intro offers
    induction offers with
    -- No offers: nothing changes.
    | nil => intro signed h; exact h
    -- One more offer: one honest step, then the rest.
    | cons b rest ih => intro signed h; exact ih (sign view signed b) (sign_honest view signed b h)
  -- Start from the empty run, which is honest.
  exact general offers [] trivial

/-- Any two blocks of one epoch in an honest run are on one chain. This is the
record doing its work. -/
theorem honest_on_one_chain (view : List Block) (signed : List Block)
    (h : HonestRun view signed) (a b : Block) (ha : a ∈ signed) (hb : b ∈ signed)
    (he : a.base = b.base) : sameChain view a b = .accept true := by
  -- By induction on the run.
  induction signed with
  -- An empty run has no blocks.
  | nil => cases ha
  -- Each of the two blocks is the newest or an earlier one.
  | cons n earlier ih =>
    -- The newest block agreed with every earlier one when it was signed.
    have hnew := recordAgrees_accept view earlier n h.2
    cases List.mem_cons.mp ha with
    | inl ea =>
      cases List.mem_cons.mp hb with
      -- Both are the newest: a block is on one chain with itself.
      | inl eb => rw [ea, eb]; exact sameChain_self view n
      -- `a` is the newest and `b` earlier: the check at signing, turned around.
      | inr mb =>
        rw [sameChain_comm, ea]
        exact agrees_accept_same_epoch view b n (by rw [← ea]; exact he.symm) (hnew b mb)
    | inr ma =>
      cases List.mem_cons.mp hb with
      -- `b` is the newest and `a` earlier: the check at signing.
      | inl eb =>
        rw [eb]
        exact agrees_accept_same_epoch view a n (by rw [← eb]; exact he) (hnew a ma)
      -- Both earlier: by induction.
      | inr mb => exact ih h.1 ma mb

/-- A seat that signs only when `recordAgrees` accepts, and records what it signs, never
has two signed blocks with different contents at one priority of one epoch. -/
theorem honest_one_content_per_priority (view : List Block) (signed : List Block)
    (h : HonestRun view signed) (a b : Block) (ha : a ∈ signed) (hb : b ∈ signed)
    (he : a.base = b.base) (hh : a.priority = b.priority) : a.content = b.content := by
  -- The two are on one chain.
  have hc := honest_on_one_chain view signed h a b ha hb he
  -- At one priority that means the contents are equal.
  rw [sameChain_same_priority view a b hh] at hc
  have hd : b.content = a.content := by simpa using hc
  exact hd.symm

/-- Replay: a block the seat has already signed is accepted again. Signing the same
checkpoint twice is always allowed. -/
theorem replay_is_accepted (view : List Block) (signed : List Block)
    (h : HonestRun view signed) (b : Block) (hb : b ∈ signed) :
    recordAgrees view signed b = .accept () := by
  -- It must agree with every recorded block.
  apply recordAgrees_of_forall
  -- Take one, `a`.
  intro a ha
  -- Is `a` in the epoch of `b`?
  by_cases he : a.base = b.base
  -- Yes: the two are on one chain, as any two signed blocks are.
  · exact agrees_of_sameChain view a b (honest_on_one_chain view signed h a b ha hb he)
  -- No: another epoch constrains nothing.
  · simp [agrees, he]

/-! ## Fork proofs -/

/-- The decision the code makes for two blocks whose checkpoints one seat signed:
are they a proof that the seat signed two chains under one committee? Two blocks
are under one committee when they name the same epoch start (`base`), whatever
epoch numbers they write. `accept true`: yes, neither is the other or an ancestor
of it inside the epoch. `accept false`: no.
`need`: a block linking the higher one down to the lower one's priority is missing.
It never rejects. Two blocks at one priority need no linking blocks, and with dense
checkpoints that is the only kind of proof this version needs. -/
def forkProof (view : List Block) (a b : Block) : Check Bool :=
  -- Different committees are never a fork: the rule is one chain per committee.
  if a.base ≠ b.base then .accept false
  -- One epoch: a fork exactly when they are not on one chain.
  else (sameChain view a b).map fun same => !same

/-- The order of the two blocks does not matter. -/
theorem forkProof_comm (view : List Block) (a b : Block) :
    forkProof view a b = forkProof view b a := by
  -- Open the definition and turn the chain check around.
  unfold forkProof
  rw [sameChain_comm view a b]
  -- The epoch test is the same in either order.
  by_cases he : a.base = b.base
  -- One epoch: the same line on both sides.
  · simp [he]
  -- Two epochs, in either order: a plain no on both sides.
  · have hne : ¬ b.base = a.base := fun e => he e.symm
    simp [he, hne]

/-- A block shown twice is no proof: replaying a signature convicts nobody. -/
theorem replay_is_no_fork (view : List Block) (a : Block) : forkProof view a a = .accept false := by
  -- A block is on one chain with itself.
  simp [forkProof, sameChain_self, Check.map]

/-- Blocks under different committees are never a fork proof, even with one epoch
number: what a key signed under a retired committee, or a rival one, cannot be
turned against a seat of another. -/
theorem other_epoch_is_no_fork (view : List Block) (a b : Block) (h : a.base ≠ b.base) :
    forkProof view a b = .accept false := by
  -- The first line of the definition.
  simp [forkProof, h]

/-- Two different blocks at one priority of one epoch are a fork proof from the two
blocks alone: whatever is held, and with no linking block. -/
theorem same_priority_is_fork (view : List Block) (a b : Block) (he : a.base = b.base)
    (hh : a.priority = b.priority) (hd : a.content ≠ b.content) :
    forkProof view a b = .accept true := by
  -- The contents differ in either order.
  have hne : b.content ≠ a.content := fun e => hd e.symm
  -- At one priority the chain check compares the contents.
  simp [forkProof, he, sameChain_same_priority view a b hh, Check.map, hne]

/-- A fork proof never rejects: it says yes, no, or names a missing block. -/
theorem forkProof_never_rejects (view : List Block) (a b : Block) (reason : Reason) :
    forkProof view a b ≠ .reject reason := by
  -- Are the two in one epoch?
  by_cases he : a.base = b.base
  -- Yes: the chain check's answer is turned around, and it was not a reject.
  · cases hc : sameChain view a b with
    | accept value => simp [forkProof, he, hc, Check.map]
    | reject other => exact absurd hc (sameChain_never_rejects view a b other)
    | need input => simp [forkProof, he, hc, Check.map]
  -- No: the answer is a plain no.
  · simp [forkProof, he]

/-- The honest seat is never convicted. If `recordAgrees` accepted every signature a seat
made, no two of its signed blocks are a fork proof: the answer for every pair is a
plain no, with nothing missing. This is the theorem the durable record exists for. -/
theorem honest_never_convicted (view : List Block) (signed : List Block)
    (h : HonestRun view signed) (a b : Block) (ha : a ∈ signed) (hb : b ∈ signed) :
    forkProof view a b = .accept false := by
  -- Are the two in one epoch?
  by_cases he : a.base = b.base
  -- Yes: they are on one chain, so they are no fork.
  · simp [forkProof, he, honest_on_one_chain view signed h a b ha hb he, Check.map]
  -- No: different epochs are never a fork.
  · exact other_epoch_is_no_fork view a b he

/-- Whatever a seat is offered, in whatever order, what it ends up having signed
holds no fork proof. -/
theorem signAll_never_convicted (view : List Block) (offers : List Block) (a b : Block)
    (ha : a ∈ signAll view offers) (hb : b ∈ signAll view offers) :
    forkProof view a b = .accept false :=
  -- The seat's run is honest, and an honest run is never convicted.
  honest_never_convicted view _ (signAll_honest view offers) a b ha hb

/-- The identity of a committee as one number, for the `epoch` field of a statement:
0 for the committee in the log's root, and one more than the content digest of the
handoff block for a committee a handoff named. A statement is signed under a
committee, not under an epoch number. -/
def startCode : Option Nat → Nat
  -- The root's committee.
  | none => 0
  -- The committee the handoff block with this digest named.
  | some handoff => handoff + 1

/-- Different committees have different codes. -/
theorem startCode_inj (x y : Option Nat) (h : startCode x = startCode y) : x = y := by
  -- Take each identity apart: the root is 0, a handoff is its digest plus one.
  cases x <;> cases y <;> simp [startCode] at h ⊢
  -- Two handoffs with equal codes have equal digests.
  exact h

/-- A seat's checkpoint signature as a statement of ProtocolStatement.lean: the seat
is the author, the committee's identity fills the epoch field, the log is the domain,
the priority is the position and the content is what it says. -/
def checkpointStatement (seat log : Nat) (b : Block) : Statement :=
  -- One position per priority of the log under each committee.
  ⟨seat, startCode b.base, log, b.priority, b.content⟩

/-- A fork in ProtocolStatement's sense between two checkpoint statements of one
seat is a fork proof here, whatever is held. -/
theorem statement_fork_is_fork_proof (view : List Block) (seat log : Nat) (a b : Block)
    (h : IsFork (checkpointStatement seat log a) (checkpointStatement seat log b)) :
    forkProof view a b = .accept true :=
  -- Same committee, same priority, different contents.
  same_priority_is_fork view a b (startCode_inj _ _ h.2.1) h.2.2.2.1 h.2.2.2.2

/-- Seat numbers do not cross committees. Two checkpoint statements under different
committees are never a fork in ProtocolStatement's sense, even with the same seat
number, the same epoch number written in the blocks, the same priority and different
contents: seat 0 of one roster and seat 0 of a rival roster are not one signer. -/
theorem rival_roster_statements_never_fork (seat log : Nat) (a b : Block)
    (h : a.base ≠ b.base) :
    ¬ IsFork (checkpointStatement seat log a) (checkpointStatement seat log b) := by
  -- A fork needs the same epoch field, which is the committee's identity.
  intro f
  exact h (startCode_inj _ _ f.2.1)

/-- An honest seat's checkpoint signatures are never a fork in ProtocolStatement's
sense either. -/
theorem honest_statements_never_fork (view : List Block) (signed : List Block)
    (h : HonestRun view signed) (seat log : Nat) (a b : Block) (ha : a ∈ signed)
    (hb : b ∈ signed) :
    ¬ IsFork (checkpointStatement seat log a) (checkpointStatement seat log b) := by
  -- Such a fork would be a fork proof.
  intro f
  have yes := statement_fork_is_fork_proof view seat log a b f
  -- But an honest run has none.
  rw [honest_never_convicted view signed h a b ha hb] at yes
  -- A no is not a yes.
  cases yes

/-! ## Seats to blame for two checkpoints -/

/-- The seats of the committee that signed both of two checkpoints, each once, in
seat order. Signing two checkpoints is ordinary: this is not yet blame. -/
def sharedSeats (c : Committee) (signersA signersB : List Nat) : List Nat :=
  -- Walk the seats, each once, and keep the ones listed in both.
  (List.range c.seats).filter fun seat => signersA.contains seat && signersB.contains seat

/-- The statement half of the blame decision (`conflictingSeats` below is the whole
of it): which seats do two CERTIFICATES of one committee convict? The seats that
signed both, but only when the two blocks really conflict: different contents and a
fork proof. One checkpoint compared with itself, two checkpoints of one
block, and two blocks on one chain blame nobody. `need` names a block the fork
proof is waiting for. -/
def statementConflict (c : Committee) (view : List Block) (a : Block) (signersA : List Nat)
    (b : Block) (signersB : List Nat) : Check (List Nat) :=
  -- The same block twice is no conflict.
  if a.content = b.content then .accept []
  -- Two blocks: blame the shared seats exactly when the blocks are a fork proof.
  else (forkProof view a b).map fun fork =>
    if fork then sharedSeats c signersA signersB else []

/-- Two checkpoints of one block blame nobody, whoever signed them. A certificate
compared with itself is the plainest case. -/
theorem same_block_blames_nobody (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB : List Nat) (h : a.content = b.content) :
    statementConflict c view a signersA b signersB = .accept [] := by
  -- The first line of the definition.
  simp [statementConflict, h]

/-- Two checkpoints on one chain blame nobody: every honest seat signs both. -/
theorem one_chain_blames_nobody (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB : List Nat) (h : forkProof view a b = .accept false) :
    statementConflict c view a signersA b signersB = .accept [] := by
  -- Whether or not the contents are equal, the answer is nobody.
  by_cases hd : a.content = b.content <;> simp [statementConflict, hd, h, Check.map]

/-- Every seat blamed is a seat, signed both checkpoints, and the two blocks have
different contents and are a fork proof. -/
theorem conflicting_signed_both (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB seats : List Nat) (seat : Nat)
    (h : statementConflict c view a signersA b signersB = .accept seats) (hs : seat ∈ seats) :
    a.content ≠ b.content ∧ forkProof view a b = .accept true
      ∧ seat < c.seats ∧ seat ∈ signersA ∧ seat ∈ signersB := by
  -- Are the contents equal?
  by_cases hd : a.content = b.content
  -- Yes: nobody is blamed, so `seat` is not.
  · simp [statementConflict, hd] at h
    rw [h] at hs; cases hs
  -- No: look at the fork proof.
  · simp only [statementConflict, hd, if_false] at h
    cases hf : forkProof view a b with
    -- A reject or a need blames nobody: there is no list at all.
    | reject reason => simp [hf, Check.map] at h
    | need input => simp [hf, Check.map] at h
    -- Decided.
    | accept fork =>
      cases fork with
      -- No fork: the list is empty, so `seat` is not in it.
      | false => simp [hf, Check.map] at h; rw [h] at hs; cases hs
      -- A fork: the list is the shared seats.
      | true =>
        simp [hf, Check.map] at h
        rw [← h] at hs
        -- A shared seat is in the range of seats and passes both tests.
        have ⟨hr, ht⟩ := List.mem_filter.mp hs
        simp at ht
        exact ⟨hd, rfl, List.mem_range.mp hr, ht.1, ht.2⟩

/-- The arithmetic of two certificates: the seats that signed both of two certified
checkpoints weigh at least twice the quorum less the committee's weight. -/
theorem shared_seats_weight (c : Committee) (signersA signersB : List Nat)
    (hA : checkpointCertified c signersA = true)
    (hB : checkpointCertified c signersB = true) :
    2 * c.quorum ≤ c.total + wsum c.weight (sharedSeats c signersA signersB) := by
  -- Each certificate is a quorum of weight.
  have a := (of_decide_eq_true hA).2
  have b := (of_decide_eq_true hB).2
  -- Weigh the two signer tests over the range of seats (ProtocolStatement's lemma).
  have o := wsum_overlap c.weight (List.range c.seats)
    (fun seat => signersA.contains seat) (fun seat => signersB.contains seat)
  -- Open the names so the three facts speak of the same sums.
  unfold weightOf seatsAmong at a b
  unfold sharedSeats Committee.total
  -- Arithmetic.
  omega

/-- Accountability for checkpoints. If two blocks with different contents are a fork
proof and both are certified under one committee, the seats blamed are the seats
that signed both, and they weigh at least twice the quorum less the committee's
weight. It holds for every committee, however many seats lie. -/
theorem two_checkpoints_convict (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB : List Nat) (hne : a.content ≠ b.content)
    (hfork : forkProof view a b = .accept true)
    (hA : checkpointCertified c signersA = true)
    (hB : checkpointCertified c signersB = true) :
    statementConflict c view a signersA b signersB = .accept (sharedSeats c signersA signersB)
      ∧ 2 * c.quorum ≤ c.total + wsum c.weight (sharedSeats c signersA signersB) := by
  -- The blame is the shared seats, and their weight is the arithmetic above.
  exact ⟨by simp [statementConflict, hne, hfork, Check.map],
    shared_seats_weight c signersA signersB hA hB⟩

/-- The dense case, which needs no walk and no view: two certified checkpoints of
different blocks at one priority of one epoch convict the seats that signed both. -/
theorem rival_checkpoints_convict (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB : List Nat) (he : a.base = b.base) (hh : a.priority = b.priority)
    (hne : a.content ≠ b.content)
    (hA : checkpointCertified c signersA = true)
    (hB : checkpointCertified c signersB = true) :
    statementConflict c view a signersA b signersB = .accept (sharedSeats c signersA signersB)
      ∧ 2 * c.quorum ≤ c.total + wsum c.weight (sharedSeats c signersA signersB) :=
  -- Two contents at one priority are a fork proof from the blocks alone.
  two_checkpoints_convict c view a b signersA signersB hne
    (same_priority_is_fork view a b he hh hne) hA hB

/-- Agreement for checkpoints. If the seats that signed both weigh at most `f` and
the committee's weight plus `f` is less than twice the quorum, two checkpoints are
never both certified. Used for conflicting blocks; the arithmetic holds for any. -/
theorem one_certified_checkpoint (c : Committee) (f : Nat) (signersA signersB : List Nat)
    (hf : wsum c.weight (sharedSeats c signersA signersB) ≤ f)
    (hq : c.total + f < 2 * c.quorum)
    (hA : checkpointCertified c signersA = true) :
    checkpointCertified c signersB = false := by
  -- Suppose the second were certified too.
  cases hB : checkpointCertified c signersB with
  -- It is not: done.
  | false => rfl
  -- It is: the two certificates share more weight than `f` allows.
  | true =>
    -- The arithmetic gives the lower bound.
    have a := shared_seats_weight c signersA signersB hA hB
    -- Which contradicts the two bounds.
    omega

/-- Agreement under the quorum policy. In a well-formed committee, if the seats that
signed two checkpoints weigh under a third of the total, the two are never both
certified: lying weight under a third cannot certify a rival block. -/
theorem one_certified_checkpoint_wellFormed (c : Committee) (f : Nat)
    (signersA signersB : List Nat) (hw : c.wellFormed = true)
    (hf : wsum c.weight (sharedSeats c signersA signersB) ≤ f) (hthird : 3 * f < c.total)
    (hA : checkpointCertified c signersA = true) :
    checkpointCertified c signersB = false :=
  -- The policy gives the bound the arithmetic asks for.
  one_certified_checkpoint c f signersA signersB hf (wellFormed_bound c f hw hthird) hA

/-- The two kinds of document. -/
inductive Kind where
  -- A block with the seats whose checkpoint statements it links.
  | certificate
  -- The engine's own finalization certificate of a block.
  | finalization
  deriving DecidableEq, Repr

/-- The decision the code makes: which seats do two documents convict? Only two
CERTIFICATES can convict by the seats they share, because a checkpoint statement is
a promise: `statementConflict` then answers. If either document is a finalization
the answer is nobody, whatever the blocks and the signers: an honest seat's engine
may sign finalizations of two conflicting blocks, so sharing them proves nothing.
`c` must be the committee both blocks name; blocks naming different committees
convict nobody (`rival_rosters_blame_nobody`). -/
def conflictingSeats (c : Committee) (view : List Block) (kindA : Kind) (a : Block)
    (signersA : List Nat) (kindB : Kind) (b : Block) (signersB : List Nat) : Check (List Nat) :=
  match kindA, kindB with
  -- Two certificates: the seats whose statements conflict.
  | .certificate, .certificate => statementConflict c view a signersA b signersB
  -- A finalization on either side: nobody.
  | _, _ => .accept []

/-- Two certificates are judged by their statements. -/
theorem conflictingSeats_certificates (c : Committee) (view : List Block) (a b : Block)
    (signersA signersB : List Nat) :
    conflictingSeats c view .certificate a signersA .certificate b signersB
      = statementConflict c view a signersA b signersB := by
  -- The first line of the definition.
  rfl

/-- Two finalization documents convict nobody by the seats they share, and neither
does a finalization against a certificate: whatever the two blocks are, however they
conflict, and whoever signed both. This is a statement about the very function that
convicts for certificates; `finalizations_would_convict` below runs it on a pair
that convicts as certificates. -/
theorem conflicting_finalizations_convict_nobody (c : Committee) (view : List Block)
    (kindA kindB : Kind) (a b : Block) (signersA signersB : List Nat)
    (h : kindA = .finalization ∨ kindB = .finalization) :
    conflictingSeats c view kindA a signersA kindB b signersB = .accept [] := by
  -- Take the two kinds apart; only two certificates reach the statements.
  cases kindA <;> cases kindB <;> simp [conflictingSeats] at h ⊢

/-- Blocks that name different committees convict nobody, whatever seats are listed
on both: a seat number of one committee is not that seat number of another. -/
theorem rival_rosters_blame_nobody (c : Committee) (view : List Block) (kindA kindB : Kind)
    (a b : Block) (signersA signersB : List Nat) (h : a.base ≠ b.base) :
    conflictingSeats c view kindA a signersA kindB b signersB = .accept [] := by
  -- Different committees are never a fork proof, and no fork proof blames nobody.
  have none := one_chain_blames_nobody c view a b signersA signersB
    (other_epoch_is_no_fork view a b h)
  -- Whatever the kinds, the answer is nobody.
  cases kindA <;> cases kindB <;> simp [conflictingSeats, none]

/-! ## Answers do not change when more blocks are held -/

/-- View `larger` holds everything `view` holds, under the same contents. With
contents that do not collide, receiving more blocks gives exactly this. -/
def Extends (view larger : List Block) : Prop :=
  -- Whatever a lookup found before, it finds now.
  ∀ content b, blockOf view content = some b → blockOf larger content = some b

/-- A walk that did not stop at a missing block ends the same way when more blocks
are held. -/
theorem descend_stable (view larger : List Block) (h : Extends view larger) :
    ∀ (steps : Nat) (cur : Block), (∀ content, descend view steps cur ≠ .missing content) →
      descend larger steps cur = descend view steps cur
  -- No steps: the walk stands on the block itself in both.
  | 0, _, _ => rfl
  -- One more step.
  | steps + 1, cur, hn => by
    -- Does the block name a parent?
    cases hc : cur.parent with
    -- No: the chain ends here in both views.
    | none => simp [descend, hc]
    | some head =>
      -- Was the parent held in the smaller view?
      cases hp : blockOf view head with
      -- No: the walk stopped at a missing block, which was ruled out.
      | none => exact absurd (by simp [descend, hc, hp]) (hn head)
      -- Yes: the larger view holds the same parent.
      | some p =>
        have hp' : blockOf larger head = some p := h _ _ hp
        -- Both walks take the same branch.
        simp only [descend, hc, hp, hp'] at hn ⊢
        -- Does the link hold?
        by_cases hl : p.base = cur.base ∧ p.priority + 1 = cur.priority
        -- Yes: both keep walking, and the rest agrees by induction.
        · simp only [hl, and_self, if_true] at hn ⊢
          exact descend_stable view larger h steps p hn
        -- No: both end here.
        · simp only [hl, if_false]

/-- A chain check that did not stop at a missing block gives the same answer when
more blocks are held. -/
theorem sameChain_stable (view larger : List Block) (h : Extends view larger) (x y : Block)
    (hn : ∀ input, sameChain view x y ≠ .need input) :
    sameChain larger x y = sameChain view x y := by
  -- The same for a walk from a named higher block to a named lower one.
  have hbelow : ∀ lo hi : Block, (∀ input, below view lo hi ≠ .need input) →
      below larger lo hi = below view lo hi := by
    intro lo hi hb
    -- The walk underneath did not stop at a missing block either.
    have hd : ∀ content, descend view (hi.priority - lo.priority) hi ≠ .missing content := by
      intro content e
      exact hb (.block content) (by simp [below, e])
    -- So it ends the same way, and the rest is the same.
    simp only [below, descend_stable view larger h _ hi hd]
  -- Open the definition: the same branch on the priorities in both views.
  unfold sameChain at hn ⊢
  by_cases hh : x.priority ≤ y.priority
  · simp only [hh, if_true] at hn ⊢; exact hbelow x y hn
  · simp only [hh, if_false] at hn ⊢; exact hbelow y x hn

/-- A fork proof once decided stays decided: a yes stays a yes and a no stays a no
when more blocks are held. -/
theorem forkProof_stable (view larger : List Block) (h : Extends view larger) (a b : Block)
    (answer : Bool) (hv : forkProof view a b = .accept answer) :
    forkProof larger a b = .accept answer := by
  -- Open the definition in both views.
  unfold forkProof at hv ⊢
  -- Are the two in one epoch?
  by_cases he : a.base = b.base
  -- Yes: the chain check did not stop at a missing block, so it is unchanged.
  · simp only [he, ne_eq, not_true_eq_false, if_false] at hv ⊢
    have hn : ∀ input, sameChain view a b ≠ .need input := by
      intro input e
      simp [e, Check.map] at hv
    rw [sameChain_stable view larger h a b hn]; exact hv
  -- No: the answer never looked at the view.
  · simp only [he, ne_eq, not_false_eq_true, if_true] at hv ⊢; exact hv

/-- An agreement or a refusal with one recorded block, once given, is the same when
more blocks are held. -/
theorem agrees_stable (view larger : List Block) (h : Extends view larger)
    (recorded b : Block) (hn : ∀ input, agrees view recorded b ≠ .need input) :
    agrees larger recorded b = agrees view recorded b := by
  -- Are the two in one epoch?
  by_cases he : recorded.base = b.base
  -- Yes: the chain check did not stop at a missing block, so it is unchanged.
  · have hs : ∀ input, sameChain view recorded b ≠ .need input := by
      intro input e
      exact hn input (by simp [agrees, he, e])
    simp only [agrees, sameChain_stable view larger h recorded b hs]
  -- No: another epoch constrains nothing in either view.
  · simp [agrees, he]

/-- A permission to sign stays a permission when more blocks are held. -/
theorem recordAgrees_accept_stable (view larger : List Block) (h : Extends view larger)
    (record : List Block) (b : Block) (hv : recordAgrees view record b = .accept ()) :
    recordAgrees larger record b = .accept () := by
  -- Each recorded block must still agree.
  apply recordAgrees_of_forall
  intro recorded hr
  -- It agreed before, which is not a need, so the answer is unchanged.
  have ha := recordAgrees_accept view record b hv recorded hr
  rw [agrees_stable view larger h recorded b (by intro input e; rw [ha] at e; cases e)]
  exact ha

/-- A refusal to sign stays a refusal when more blocks are held: no block that
arrives later can make a rival chain acceptable. -/
theorem recordAgrees_reject_stable (view larger : List Block) (h : Extends view larger)
    (record : List Block) (b : Block) (reason : Reason)
    (hv : recordAgrees view record b = .reject reason) :
    recordAgrees larger record b = .reject reason := by
  -- The only reason is a rival chain.
  have hreason := recordAgrees_reject_reason view record b reason hv
  -- Some recorded block refused in the smaller view.
  have found : ∃ recorded, recorded ∈ record ∧ agrees view recorded b = .reject .rivalChain := by
    -- By induction on the record.
    rw [hreason] at hv
    clear hreason
    induction record with
    -- An empty record accepts.
    | nil => simp [recordAgrees] at hv
    -- One more entry: the reject came from it or from the rest.
    | cons first rest ih =>
      cases Check.and_reject _ _ _ hv with
      | inl h1 => exact ⟨first, List.mem_cons_self first rest, h1⟩
      | inr h2 =>
        have ⟨recorded, hm, hr⟩ := ih h2
        exact ⟨recorded, List.mem_cons_of_mem first hm, hr⟩
  -- That refusal is not a need, so it is unchanged in the larger view.
  have ⟨recorded, hm, hr⟩ := found
  have hl : agrees larger recorded b = .reject .rivalChain := by
    rw [agrees_stable view larger h recorded b (by intro input e; rw [hr] at e; cases e)]
    exact hr
  -- And one refusal rejects the whole record.
  rw [hreason]
  exact recordAgrees_rejects larger record b recorded hm hl

/-- An honest run is still an honest run when judged with more blocks held. -/
theorem honestRun_stable (view larger : List Block) (h : Extends view larger)
    (signed : List Block) (hr : HonestRun view signed) : HonestRun larger signed := by
  -- By induction on the run.
  induction signed with
  -- Having signed nothing is honest.
  | nil => trivial
  -- The earlier run by induction; the newest signature is still permitted.
  | cons b earlier ih => exact ⟨ih hr.1, recordAgrees_accept_stable view larger h _ b hr.2⟩

/-- The honest seat is never convicted by a judge who holds more blocks than the
seat did when it signed. -/
theorem honest_never_convicted_later (view larger : List Block) (h : Extends view larger)
    (signed : List Block) (hr : HonestRun view signed) (a b : Block) (ha : a ∈ signed)
    (hb : b ∈ signed) : forkProof larger a b = .accept false :=
  -- The run is honest in the judge's view too.
  honest_never_convicted larger signed (honestRun_stable view larger h signed hr) a b ha hb

/-! ## The committee of an epoch -/

/-- The rules in force in one epoch: its committee (seats, weights, quorum) and the
weight of approvals a handoff out of it needs. -/
structure Rule where
  -- The seats, their weights and the quorum.
  committee : Committee
  -- The approval weight for the handoff that ends this epoch.
  approval : Nat
  deriving DecidableEq, Repr

/-- Rules the policy allows: the committee follows the quorum policy, and the
approval weight is at least 1 and no more than the whole committee weighs, so a
handoff is neither free nor impossible. -/
def Rule.wellFormed (r : Rule) : Bool :=
  -- A well-formed committee, and an approval weight that can be reached.
  r.committee.wellFormed && decide (1 ≤ r.approval) && decide (r.approval ≤ r.committee.total)

/-- A handoff: the rules of the next epoch, and the seats of the current committee
that approved it. -/
structure Handoff where
  -- What the next epoch runs under.
  next : Rule
  -- Who approved, as seat numbers of the committee being left.
  approvers : List Nat
  deriving DecidableEq, Repr

/-- The decision the code makes on one handoff out of the rules `current`: the rules
of the next epoch, or why there is none. It never needs an input. -/
def handoffVerdict (current : Rule) (handoff : Handoff) : Check Rule :=
  -- The rules it names must be ones the policy allows.
  if handoff.next.wellFormed = false then .reject .malformedRule
  -- And it must carry the approval the current rules ask for.
  else if handoffValid current.committee current.approval handoff.approvers = false
  then .reject .unapproved
  -- Then the next epoch runs under the rules it names.
  else .accept handoff.next

/-- An accepted handoff names well-formed rules and carries the approval weight of
the rules it leaves. -/
theorem handoffVerdict_accept (current : Rule) (handoff : Handoff) (next : Rule)
    (h : handoffVerdict current handoff = .accept next) :
    handoff.next = next ∧ next.wellFormed = true
      ∧ handoffValid current.committee current.approval handoff.approvers = true := by
  -- Open the definition and look at the two tests.
  unfold handoffVerdict at h
  cases hw : handoff.next.wellFormed <;>
    cases hv : handoffValid current.committee current.approval handoff.approvers <;>
    simp [hw, hv] at h
  -- Both passed: the accepted rules are the ones named.
  exact ⟨h, by rw [← h]; exact hw, rfl⟩

/-- A handoff verdict never needs an input. -/
theorem handoffVerdict_never_needs (current : Rule) (handoff : Handoff) (input : Missing) :
    handoffVerdict current handoff ≠ .need input := by
  -- Each of the three lines of the definition is an accept or a reject.
  unfold handoffVerdict
  cases handoff.next.wellFormed <;>
    cases handoffValid current.committee current.approval handoff.approvers <;> simp

/-- The rules in force in epoch `epoch`. `root` is the rule written in the log's
root, for epoch 0. `handoffs` are the handoffs held, in epoch order: entry `i` ends
epoch `i` and names the rules of epoch `i + 1`. Each handoff is judged against the
rules it leaves. Reject: the root or a handoff below `epoch` is malformed or
unapproved, so there is no such epoch. Need: the handoff of the lowest epoch below
`epoch` that is not held. -/
def ruleOf (root : Rule) (handoffs : List Handoff) : Nat → Check Rule
  -- Epoch 0 runs under the root, if the root follows the policy.
  | 0 => if root.wellFormed = false then .reject .malformedRule else .accept root
  -- A later epoch: first the rules of the epoch before it.
  | epoch + 1 =>
    match ruleOf root handoffs epoch with
    -- They are known.
    | .accept current =>
      match handoffs[epoch]? with
      -- The handoff that ends that epoch is not held: ask for it.
      | none => .need (.handoff epoch)
      -- It is held: judge it against the current rules.
      | some handoff => handoffVerdict current handoff
    -- The root or an earlier handoff was invalid: so is everything after it.
    | .reject reason => .reject reason
    -- An earlier handoff is missing: that is still the one to fetch.
    | .need input => .need input

/-- The decision the code makes: the committee of an epoch. -/
def committeeOf (root : Rule) (handoffs : List Handoff) (epoch : Nat) : Check Committee :=
  -- The committee part of the rules in force.
  (ruleOf root handoffs epoch).map fun rule => rule.committee

/-- Epoch 0 runs under a well-formed root's committee whatever handoffs are held. -/
theorem committeeOf_zero (root : Rule) (handoffs : List Handoff) (h : root.wellFormed = true) :
    committeeOf root handoffs 0 = .accept root.committee := by
  -- The first line of the definition, with the root's test passed.
  simp [committeeOf, ruleOf, h, Check.map]

/-- The rules of an epoch depend only on the handoffs of the epochs below it: two
lists that agree on their first `epoch` entries give the same answer. -/
theorem ruleOf_depends_only_on_earlier (root : Rule) (handoffs handoffs' : List Handoff) :
    ∀ epoch, handoffs.take epoch = handoffs'.take epoch →
      ruleOf root handoffs epoch = ruleOf root handoffs' epoch
  -- Epoch 0 reads no handoff.
  | 0, _ => rfl
  -- A later epoch.
  | epoch + 1, h => by
    -- The lists agree on one entry fewer as well.
    have hless : handoffs.take epoch = handoffs'.take epoch := by
      have := congrArg (List.take epoch) h
      simpa [List.take_take] using this
    -- And on the entry that ends the epoch before.
    have hentry : handoffs[epoch]? = handoffs'[epoch]? := by
      have := congrArg (fun l => l[epoch]?) h
      simpa [List.getElem?_take] using this
    -- The answer reads only those two things.
    simp only [ruleOf, ruleOf_depends_only_on_earlier root handoffs handoffs' epoch hless, hentry]

/-- The committee of an epoch depends only on the handoffs of the epochs below it.
A handoff of that epoch or a later one, held or not, valid or not, changes
nothing. -/
theorem committeeOf_depends_only_on_earlier (root : Rule) (handoffs handoffs' : List Handoff)
    (epoch : Nat) (h : handoffs.take epoch = handoffs'.take epoch) :
    committeeOf root handoffs epoch = committeeOf root handoffs' epoch := by
  -- The rules are the same, so their committee part is.
  simp [committeeOf, ruleOf_depends_only_on_earlier root handoffs handoffs' epoch h]

/-- Later handoffs do not change an earlier epoch's committee: holding more of the
log never rewrites who decided before. -/
theorem committeeOf_ignores_later (root : Rule) (handoffs later : List Handoff) (epoch : Nat)
    (h : epoch ≤ handoffs.length) :
    committeeOf root (handoffs ++ later) epoch = committeeOf root handoffs epoch := by
  -- The two lists agree on their first `epoch` entries.
  apply committeeOf_depends_only_on_earlier
  -- Taking that many entries never reaches the appended part.
  exact List.take_append_of_le_length h

/-- An invalid root or handoff ends the log's committees: every later epoch is
rejected for the same reason. -/
theorem ruleOf_reject_persists (root : Rule) (handoffs : List Handoff) (epoch : Nat)
    (reason : Reason) (h : ruleOf root handoffs epoch = .reject reason) :
    ruleOf root handoffs (epoch + 1) = .reject reason := by
  -- The next epoch first asks for this one's rules, and passes the reject on.
  simp [ruleOf, h]

/-- A new epoch exists only by a handoff the committee it leaves approved: if epoch
`epoch + 1` has rules, the handoff that ends `epoch` is held, names those rules, and
carries the approval weight of the rules of `epoch`. -/
theorem ruleOf_step (root : Rule) (handoffs : List Handoff) (epoch : Nat) (next : Rule)
    (h : ruleOf root handoffs (epoch + 1) = .accept next) :
    ∃ current handoff, ruleOf root handoffs epoch = .accept current
      ∧ handoffs[epoch]? = some handoff ∧ handoff.next = next
      ∧ handoffValid current.committee current.approval handoff.approvers = true := by
  -- Open one step of the definition.
  simp only [ruleOf] at h
  -- What were the rules of the epoch before?
  cases hc : ruleOf root handoffs epoch with
  -- Rejected: then so is this epoch, not accepted.
  | reject reason => simp [hc] at h
  -- Missing: then so is this epoch.
  | need input => simp [hc] at h
  -- Known.
  | accept current =>
    -- Is the handoff held?
    cases hh : handoffs[epoch]? with
    -- No: this epoch would be a need.
    | none => simp [hc, hh] at h
    -- Yes: its verdict was an accept, so it names the rules and was approved.
    | some handoff =>
      simp only [hc, hh] at h
      have ⟨hn, _, hv⟩ := handoffVerdict_accept current handoff next h
      exact ⟨current, handoff, rfl, rfl, hn, hv⟩

/-- Every rule accepted for an epoch follows the policy: a well-formed committee and
a reachable approval weight. So the bound of `wellFormed_bound` holds in every
epoch that exists. -/
theorem ruleOf_wellFormed (root : Rule) (handoffs : List Handoff) (epoch : Nat) (rule : Rule)
    (h : ruleOf root handoffs epoch = .accept rule) : rule.wellFormed = true := by
  -- Epoch 0 or a later one.
  cases epoch with
  -- Epoch 0: the root was tested.
  | zero =>
    cases hw : root.wellFormed <;> simp [ruleOf, hw] at h
    rw [← h]; exact hw
  -- A later epoch: the handoff that made it was tested.
  | succ epoch =>
    simp only [ruleOf] at h
    cases hc : ruleOf root handoffs epoch with
    | reject reason => simp [hc] at h
    | need input => simp [hc] at h
    | accept current =>
      cases hh : handoffs[epoch]? with
      | none => simp [hc, hh] at h
      | some handoff =>
        simp only [hc, hh] at h
        exact (handoffVerdict_accept current handoff rule h).2.1

/-- The only thing the committee of an epoch ever waits for is the handoff of an
epoch below it. -/
theorem ruleOf_needs_an_earlier_handoff (root : Rule) (handoffs : List Handoff) :
    ∀ (epoch : Nat) (input : Missing), ruleOf root handoffs epoch = .need input →
      ∃ earlier, earlier < epoch ∧ input = .handoff earlier
  -- Epoch 0 never waits.
  | 0, input, h => by
    cases hw : root.wellFormed <;> simp [ruleOf, hw] at h
  -- A later epoch.
  | epoch + 1, input, h => by
    simp only [ruleOf] at h
    cases hc : ruleOf root handoffs epoch with
    -- The epoch before was rejected: no need comes out.
    | reject reason => simp [hc] at h
    -- The epoch before was waiting: the same input, which is below it, by induction.
    | need other =>
      simp [hc] at h
      have ⟨earlier, hlt, he⟩ := ruleOf_needs_an_earlier_handoff root handoffs epoch other hc
      exact ⟨earlier, by omega, by rw [← h, he]⟩
    -- The epoch before is known.
    | accept current =>
      cases hh : handoffs[epoch]? with
      -- Its handoff is missing: that is the input, and it is below this epoch.
      | none => simp [hc, hh] at h; exact ⟨epoch, by omega, h.symm⟩
      -- Its handoff is held: a handoff verdict never waits.
      | some handoff =>
        simp only [hc, hh] at h
        exact absurd h (handoffVerdict_never_needs current handoff input)


/-! ## The verdict on a document of the log -/

/-- A block as it travels: the fields ancestry needs, and the handoff it carries if
it ends its epoch. -/
structure Body where
  -- Content, epoch number, priority, heads and the epoch start it names.
  block : Block
  -- The handoff it carries, if any.
  handoff : Option Handoff
  deriving DecidableEq, Repr

/-- A document of the log as the validator is handed it. Everything but `address`
is committed by the block's content digest or verified before the verdict. A
finalization document also names the accepted block its SEGMENT hangs from and
carries the segment: the bodies of the blocks from just above that block up to, and
not including, its own block, lowest first. A certificate leaves both empty. -/
structure Document where
  -- The address (CID) it arrived under. The verdict does not read it.
  address : Nat
  -- A certificate or a finalization.
  kind : Kind
  -- The log its signatures were made for (the signing namespace).
  log : Nat
  -- The block it is about. The block names the start of its epoch (`base`).
  block : Block
  -- The handoff the block carries, if it ends its epoch.
  handoff : Option Handoff
  -- The rules of its epoch as the document claims them: the committee it NAMES.
  rule : Rule
  -- The seats, of the committee it names, whose verified signatures it carries.
  signers : List Nat
  -- A finalization: the accepted block its segment hangs from; none is the root.
  hangsFrom : Option Nat
  -- A finalization: the bodies between that block and its own, lowest first.
  segment : List Body
  deriving DecidableEq, Repr

/-- The document's own block with its handoff. -/
def Document.body (doc : Document) : Body :=
  -- The two parts together.
  ⟨doc.block, doc.handoff⟩

/-- What an accepted block tells the verdict on a document that names it, and the
reader: its content and parent, its epoch number and priority, the epoch start and
rules it named (which were checked), and the next epoch's rules if it ended its
epoch. This is the whole of one input. -/
structure Accepted where
  -- The block's content digest.
  content : Nat
  -- Its parent's content digest; none when it sits on the root.
  parent : Option Nat
  -- The epoch number it wrote.
  epoch : Nat
  -- Its priority.
  priority : Nat
  -- The block that started its epoch; none is the root. Its committee's identity.
  base : Option Nat
  -- The rules of its epoch.
  rule : Rule
  -- The next epoch's rules, when the block carried a valid handoff.
  next : Option Rule
  deriving DecidableEq, Repr

/-- The validator's answer. `accept`: a valid certified block; it merges and can be
built on. `evidence`: it merges and is kept, but is never built on; `broken` is the
first rule it shows broken, or none for a finalization of valid blocks; `convicts`
are the seats it convicts. `reject`: wrong for ever. `need`: no verdict until there
is an accepted block for each of these content digests. -/
inductive Verdict where
  -- Merge as a block of the log, and remember this entry for its children.
  | accept (entry : Accepted)
  -- Merge as evidence.
  | evidence (broken : Option Reason) (convicts : List Nat)
  -- Quarantine.
  | reject (reason : Reason)
  -- Leave unmerged until every one of these contents is an accepted block.
  | need (contents : List Nat)
  deriving DecidableEq, Repr

/-- Does a verdict merge the document: accept or evidence? -/
def Verdict.merges : Verdict → Bool
  -- A valid block merges.
  | .accept _ => true
  -- Evidence merges too.
  | .evidence _ _ => true
  -- A reject and a need do not.
  | _ => false

/-- The epoch start and the rules a block must name, read off ONE of its heads and
nothing else (BaseVia in the model). On the root: the root and its rules. On a head
that ended its epoch: that head and the rules its handoff named. Otherwise:
whatever the head named. The child is not an argument: no field of it, and in
particular not the epoch number it writes, can keep it under a retired committee. -/
def epochStart (root : Rule) : Option Accepted → Option Nat × Rule
  -- No head: the log starts at the root.
  | none => (none, root)
  | some head =>
    match head.next with
    -- The head ended its epoch: everything on it belongs to the committee it named.
    | some next => (some head.content, next)
    -- The head did not end its epoch: the same start and rules.
    | none => (head.base, head.rule)

/-- Does the block sit wrongly on its parent? On the root it must have priority 1
and epoch number 0. On a parent it must be one priority higher, with the next epoch
number if the parent ended its epoch and the parent's if it did not. -/
def stepBroken (parent : Option Accepted) (b : Block) : Option Reason :=
  match parent with
  -- On the root.
  | none =>
    if b.priority ≠ 1 then some .badPriority
    else if b.epoch ≠ 0 then some .badEpoch
    else none
  -- On a parent.
  | some p =>
    if b.priority ≠ p.priority + 1 then some .badPriority
    else if b.epoch ≠ (if p.next.isSome then p.epoch + 1 else p.epoch) then some .badEpoch
    else none

/-- Does the handoff a block carries break a rule under the block's rules? -/
def handoffBroken (rule : Rule) : Option Handoff → Option Reason
  -- No handoff: nothing to break.
  | none => none
  | some handoff =>
    match handoffVerdict rule handoff with
    -- Malformed next rules, or too little approval.
    | .reject reason => some reason
    -- A good handoff.
    | _ => none

/-- The first rule a block breaks, if any, looking at the block, the rules of its
epoch and the entries of its heads only (`heads` holds one entry per head, or the
one entry `none` for a block that sits on the root): one head at most, the step from
the parent, then the handoff. -/
def bodyBroken (rule : Rule) (heads : List (Option Accepted)) (x : Body) : Option Reason :=
  -- More than one head.
  if 2 ≤ x.block.heads.length then some .twoHeads
  else
    match heads with
    -- One parent, or the root.
    | [head] =>
      match stepBroken head x.block with
      -- The step from the parent is wrong.
      | some reason => some reason
      -- The step is right: the handoff, if any, must stand.
      | none => handoffBroken rule x.handoff
    -- Any other number of entries is not one parent.
    | _ => some .twoHeads

/-- The decision the code makes: does the block follow the rules (BlockOK in the
model)? One head at most, priority one above the parent's, the right epoch number,
and a handoff that stands. -/
def blockValid (rule : Rule) (heads : List (Option Accepted)) (x : Body) : Bool :=
  -- No rule is broken.
  (bodyBroken rule heads x).isNone

/-- The seats a document convicts when it shows a broken rule: the seats of the
committee it names among its signers. The verdict uses this only after that
committee was found to be the one an accepted block gives. -/
def convicted (doc : Document) : List Nat :=
  -- Each seat once; an outsider is nobody.
  seatsAmong doc.rule.committee doc.signers

/-- What an accepted document leaves for its children and the reader. It does not
mention the address or the signers. -/
def entryOf (doc : Document) : Accepted :=
  -- The block's own fields, what it named, and its handoff's rules.
  ⟨doc.block.content, doc.block.parent, doc.block.epoch, doc.block.priority, doc.block.base,
    doc.rule, doc.handoff.map fun handoff => handoff.next⟩

/-- The entry of the accepted block with this content among the entries handed to
the verdict, if there is one. -/
def entryFor (accepted : List Accepted) (content : Nat) : Option Accepted :=
  -- The first entry under that content digest.
  accepted.find? fun entry => entry.content == content

/-- An entry found under a content digest has that content. -/
theorem entryFor_content (accepted : List Accepted) (content : Nat) (entry : Accepted)
    (h : entryFor accepted content = some entry) : entry.content = content := by
  -- What `find?` returns passes its test.
  have := List.find?_some h
  -- The test compares the content digest.
  simpa using this

/-- The heads of a block as the rules look at them: the root alone for a block with
no head, otherwise the entry of each head. -/
def headsOf : List Accepted → List (Option Accepted)
  -- No head: it sits on the root.
  | [] => [none]
  -- Each head's entry.
  | first :: more => (first :: more).map some

/-- An entry among the heads' entries is one of the heads the rules look at. -/
theorem mem_headsOf (entries : List Accepted) (entry : Accepted) (h : entry ∈ entries) :
    some entry ∈ headsOf entries := by
  -- The list is not empty, so it is mapped entry by entry.
  cases entries with
  | nil => cases h
  | cons first more => exact List.mem_map.mpr ⟨entry, h, rfl⟩

/-- The entry a body of a segment leaves for the bodies above it, inside the check
of that segment only. It is never an accepted block. -/
def bodyEntry (rule : Rule) (x : Body) : Accepted :=
  -- The body's own fields under the segment's rules.
  ⟨x.block.content, x.block.parent, x.block.epoch, x.block.priority, x.block.base, rule,
    x.handoff.map fun handoff => handoff.next⟩

/-- Is one body of a segment linked rightly to what is known under it? It must name
the segment's epoch start; every head it has must be the block the segment hangs
from or a body lower in the segment; and each such head must give exactly the
segment's epoch start and rules (so nothing is built on a body that ended the
epoch). A body with no head is right only in a segment that hangs from the root. -/
def linkOk (root : Rule) (start : Option Nat × Rule) (onRoot : Bool) (known : List Accepted)
    (x : Body) : Bool :=
  -- It names the segment's epoch start.
  decide (x.block.base = start.1) &&
    (match x.block.heads with
    -- No head: it sits on the root, so the segment must hang from the root.
    | [] => onRoot
    -- Each head is known and gives the segment's start and rules.
    | first :: more => (first :: more).all fun head =>
      match entryFor known head with
      | some entry => decide (epochStart root (some entry) = start)
      | none => false)

/-- Are all bodies linked rightly, lowest first, each against the block the segment
hangs from and the bodies before it? -/
def segmentOk (root : Rule) (start : Option Nat × Rule) (onRoot : Bool) :
    List Accepted → List Body → Bool
  -- No bodies left.
  | _, [] => true
  -- This body, then the rest with this one known.
  | known, x :: rest =>
    linkOk root start onRoot known x
      && segmentOk root start onRoot (bodyEntry start.2 x :: known) rest

/-- Is every body of a segment named as a head by a body after it or by the block
on top? Then the segment carries nothing but blocks under that block (Seg in the
model). Without this a publisher could add an unrelated body that breaks a rule and
have the signers of a valid finalization convicted for it. -/
def namedAbove (top : Body) : List Body → Bool
  -- No bodies left.
  | [] => true
  -- This body is a head of one above it; then the rest.
  | x :: rest =>
    (rest ++ [top]).any (fun above => above.block.heads.contains x.block.content)
      && namedAbove top rest

/-- Content `low` is under content `high` through the heads of `bodies`: some body
with content `high` names `low` as a head, or names a block that `low` is under. -/
inductive UnderIn (bodies : List Body) : Nat → Nat → Prop
  -- A body names it as a head.
  | head (above : Body) (low : Nat) : above ∈ bodies → low ∈ above.block.heads →
      UnderIn bodies low above.block.content
  -- It is a head of a body that is under `high`.
  | step (above : Body) (low high : Nat) : above ∈ bodies → low ∈ above.block.heads →
      UnderIn bodies above.block.content high → UnderIn bodies low high

/-- Being under a block through some bodies holds through more bodies too. -/
theorem UnderIn.mono {bodies more : List Body} {low high : Nat}
    (sub : ∀ x, x ∈ bodies → x ∈ more) (h : UnderIn bodies low high) :
    UnderIn more low high := by
  -- Follow the same heads.
  induction h with
  | head above low mem named => exact .head above low (sub above mem) named
  | step above low high mem named _ ih => exact .step above low high (sub above mem) named ih

/-- A segment whose bodies are all named above carries only blocks under the block
on top: each body is reached from it through the heads of the segment's bodies. -/
theorem namedAbove_under (top : Body) (segment : List Body)
    (h : namedAbove top segment = true) :
    ∀ x, x ∈ segment → UnderIn (segment ++ [top]) x.block.content top.block.content := by
  induction segment with
  -- No bodies.
  | nil => intro x mem; cases mem
  | cons first rest ih =>
    -- The first body is named above, and the rest are.
    simp only [namedAbove, Bool.and_eq_true, List.any_eq_true] at h
    obtain ⟨⟨above, aboveMem, named⟩, restNamed⟩ := h
    -- Named heads are members.
    have named' : first.block.content ∈ above.block.heads := by simpa using named
    -- The bodies above the first are among all the bodies.
    have sub : ∀ y, y ∈ rest ++ [top] → y ∈ first :: rest ++ [top] :=
      fun y mem => List.mem_cons_of_mem first mem
    -- The rest is under the top through the bodies above the first.
    have lower := fun y mem => (ih restNamed y mem).mono sub
    intro x mem
    rcases List.mem_cons.mp mem with rfl | mem
    · -- The first body: the one that names it is the top or a body under the top.
      rcases List.mem_append.mp aboveMem with inRest | isTop
      · exact .step above _ _ (sub above aboveMem) named' (lower above inRest)
      · have : above = top := by simpa using isTop
        subst this
        exact .head above _ (sub above aboveMem) named'
    · exact lower x mem

/-- The decision the code makes on a finalization document's segment (SegOK in the
model): do the bodies it carries, and its own block, hang together from the
accepted block `hung` (none for the root), all in the one epoch that a child of
that block belongs to, and is every body it carries under its own block? Every
epoch link is checked. Then the committee the document names is the committee an
accepted block gives, and nothing outside the finalized chain is judged. -/
def segmentValid (root : Rule) (hung : Option Accepted) (doc : Document) : Bool :=
  -- The start a child of `hung` belongs to; then every body and the block itself.
  segmentOk root (epochStart root hung) hung.isNone hung.toList (doc.segment ++ [doc.body])
    -- Nothing is carried but blocks under the finalized block.
    && namedAbove doc.body doc.segment

/-- A valid segment carries only blocks under the finalized block. -/
theorem segmentValid_only_ancestors (root : Rule) (hung : Option Accepted) (doc : Document)
    (h : segmentValid root hung doc = true) :
    ∀ x, x ∈ doc.segment →
      UnderIn (doc.segment ++ [doc.body]) x.block.content doc.block.content := by
  -- The second half of the decision.
  simp only [segmentValid, Bool.and_eq_true] at h
  exact namedAbove_under doc.body doc.segment h.2

/-- The entries of a body's heads among what is known under it, as the rules look
at them. -/
def headEntries (known : List Accepted) (x : Body) : List (Option Accepted) :=
  match x.block.heads with
  -- No head: the root.
  | [] => [none]
  -- The entry of each head that is known.
  | first :: more => ((first :: more).filterMap (entryFor known)).map some

/-- The first rule broken by a body of a segment, lowest first, each judged against
the bodies under it. Used on a segment that hangs together. -/
def segmentBroken (rule : Rule) : List Accepted → List Body → Option Reason
  -- No bodies left: nothing is broken.
  | _, [] => none
  | known, x :: rest =>
    match bodyBroken rule (headEntries known x) x with
    -- This body breaks a rule.
    | some reason => some reason
    -- It does not: look at the rest with this one known.
    | none => segmentBroken rule (bodyEntry rule x :: known) rest

/-- The verdict on a certified certificate once the entry of every head is at hand
(`entries`; none for a block on the root). Reject unless EVERY head gives the epoch
start and rules the document names. From there on the committee is authenticated.
A broken rule (several heads among them): evidence against the signers. Otherwise
accept. -/
def settleCertificate (root : Rule) (entries : List Accepted) (doc : Document) : Verdict :=
  -- Every head must give the start and rules the document names.
  if (headsOf entries).all (fun head =>
      decide (epochStart root head = (doc.block.base, doc.rule))) = false then
    .reject .wrongEpochStart
  else
    match bodyBroken doc.rule (headsOf entries) doc.body with
    -- Certified by the committee in force, and the block breaks a rule.
    | some reason => .evidence (some reason) (convicted doc)
    -- A valid certified block.
    | none => .accept (entryOf doc)

/-- The verdict on a certified finalization document once the entry of the block
its segment hangs from is at hand (`hung`; none for the root). Reject if it names
another start or rules than a child of that block has, or if its segment does not
hang together. Otherwise evidence: against its signers if a block of the segment
or its own block breaks a rule, against nobody if all are valid. -/
def settleFinalization (root : Rule) (hung : Option Accepted) (doc : Document) : Verdict :=
  -- The start and rules it names must be the ones the accepted block gives.
  if epochStart root hung ≠ (doc.block.base, doc.rule) then .reject .wrongEpochStart
  -- Its segment must hang together.
  else if segmentValid root hung doc = false then .reject .brokenSegment
  else
    match segmentBroken doc.rule hung.toList (doc.segment ++ [doc.body]) with
    -- The engine finalized a block that breaks a rule, or a block above one.
    | some reason => .evidence (some reason) (convicted doc)
    -- The engine's certificate of valid blocks: kept, never built on, no blame.
    | none => .evidence none []

/-- The verdict once every named input is at hand. -/
def settle (root : Rule) (entries : List Accepted) (doc : Document) : Verdict :=
  match doc.kind with
  -- A certificate is read against the entries of its heads.
  | .certificate => settleCertificate root entries doc
  -- A finalization against the one block its segment hangs from.
  | .finalization => settleFinalization root entries.head? doc

/-- The inputs a document names, each the content digest of a block that must be
ACCEPTED before there is a verdict: for a certificate every head of its block; for
a finalization document the block its segment hangs from. -/
def inputs (doc : Document) : List Nat :=
  match doc.kind with
  -- Every head; none for a block on the root.
  | .certificate => doc.block.heads
  -- The block under the segment; none when it hangs from the root.
  | .finalization => doc.hangsFrom.toList

/-- The named inputs that have no accepted block yet. -/
def missing (accepted : List Accepted) (doc : Document) : List Nat :=
  -- Keep the inputs with no entry.
  (inputs doc).filter fun content => (entryFor accepted content).isNone

/-- The entries of the named inputs that are at hand, in the order named. -/
def given (accepted : List Accepted) (doc : Document) : List Accepted :=
  -- Look each one up.
  (inputs doc).filterMap (entryFor accepted)

/-- What is wrong with a document on its own bytes, before anything is read: the
log's root rules are not allowed by the policy (then nothing is a document of this
log); it was signed for another log; the rules it names are not allowed by the
policy; or its signers do not carry the quorum weight of the committee it names.
This test can only reject. The committee here is a CLAIM. -/
def gate (log : Nat) (root : Rule) (doc : Document) : Option Reason :=
  -- A root the policy does not allow certifies nothing.
  if root.wellFormed = false then some .malformedRule
  -- Signed for another log.
  else if doc.log ≠ log then some .otherLog
  -- The rules it names are not ones the policy allows.
  else if doc.rule.wellFormed = false then some .malformedRule
  -- Too little weight for the committee it names.
  else if checkpointCertified doc.rule.committee doc.signers = false then some .noQuorum
  -- Nothing wrong on its own bytes.
  else none

/-- The decision the validator makes on a document when it is merged (Judge in the
model). Its inputs are this log's name, the root's rules, the document, and
`accepted`: entries of accepted blocks, of which only those under the content
digests the document names are read. In the model's order: reject on its own bytes
(`gate`); no verdict while a named input has no accepted block; then `settle`,
which rejects a wrong epoch start and only after that can answer evidence or
accept. The function has no other argument: no other document, no order of
arrival, no anchor, no evidence against a signer and no access-control state, so
none of those can change a verdict. -/
def judge (log : Nat) (root : Rule) (accepted : List Accepted) (doc : Document) : Verdict :=
  match gate log root doc with
  -- Wrong on its own bytes.
  | some reason => .reject reason
  | none =>
    -- Every named input is an accepted block: decide. Otherwise wait for the rest.
    if missing accepted doc = [] then settle root (given accepted doc) doc
    else .need (missing accepted doc)

/-- Every way the verdict on a certificate can go, with what made it go so. -/
theorem settleCertificate_cases (root : Rule) (entries : List Accepted) (doc : Document) :
    settleCertificate root entries doc = .reject .wrongEpochStart
      ∨ ((headsOf entries).all (fun head =>
            decide (epochStart root head = (doc.block.base, doc.rule))) = true
          ∧ ((∃ reason, bodyBroken doc.rule (headsOf entries) doc.body = some reason
                ∧ settleCertificate root entries doc = .evidence (some reason) (convicted doc))
            ∨ (bodyBroken doc.rule (headsOf entries) doc.body = none
                ∧ settleCertificate root entries doc = .accept (entryOf doc)))) := by
  -- Open the definition and take its tests one at a time.
  unfold settleCertificate
  -- The epoch start, then the rules.
  cases ha : (headsOf entries).all (fun head =>
      decide (epochStart root head = (doc.block.base, doc.rule))) <;>
    cases hb : bodyBroken doc.rule (headsOf entries) doc.body <;> simp

/-- Every way the verdict on a finalization document can go, with what made it go
so. -/
theorem settleFinalization_cases (root : Rule) (hung : Option Accepted) (doc : Document) :
    settleFinalization root hung doc = .reject .wrongEpochStart
      ∨ settleFinalization root hung doc = .reject .brokenSegment
      ∨ (epochStart root hung = (doc.block.base, doc.rule) ∧ segmentValid root hung doc = true
          ∧ ((∃ reason, settleFinalization root hung doc = .evidence (some reason) (convicted doc))
            ∨ settleFinalization root hung doc = .evidence none [])) := by
  -- Open the definition and take its tests one at a time.
  unfold settleFinalization
  -- The epoch start.
  by_cases hs : epochStart root hung = (doc.block.base, doc.rule)
  -- Right: the segment, then the rules along it.
  · cases hv : segmentValid root hung doc <;>
      cases hb : segmentBroken doc.rule hung.toList (doc.segment ++ [doc.body]) <;> simp [hs]
  -- Wrong: a reject.
  · simp [hs]

/-- Every way `judge` can answer, with what made it answer so. -/
theorem judge_cases (log : Nat) (root : Rule) (accepted : List Accepted) (doc : Document) :
    (∃ reason, gate log root doc = some reason ∧ judge log root accepted doc = .reject reason)
      ∨ (gate log root doc = none ∧ missing accepted doc ≠ []
          ∧ judge log root accepted doc = .need (missing accepted doc))
      ∨ (gate log root doc = none ∧ missing accepted doc = []
          ∧ judge log root accepted doc = settle root (given accepted doc) doc) := by
  -- Open the definition: the document's own bytes, then the inputs.
  unfold judge
  cases hg : gate log root doc with
  | some reason => simp
  | none => by_cases hm : missing accepted doc = [] <;> simp [hm]

/-- A document that passes the test on its own bytes is in a log whose root follows
the policy, was signed for this log, names rules the policy allows, and carries the
quorum weight of the committee it names. -/
theorem gate_none (log : Nat) (root : Rule) (doc : Document) (h : gate log root doc = none) :
    root.wellFormed = true ∧ doc.log = log ∧ doc.rule.wellFormed = true
      ∧ checkpointCertified doc.rule.committee doc.signers = true := by
  -- Open the definition and take its four tests apart.
  unfold gate at h
  cases hr : root.wellFormed <;> cases hw : doc.rule.wellFormed <;>
    cases hq : checkpointCertified doc.rule.committee doc.signers <;>
    by_cases hl : doc.log = log <;> simp [hr, hw, hq, hl] at h ⊢

/-- With every named input at hand the verdict never waits. -/
theorem settle_never_needs (root : Rule) (entries : List Accepted) (doc : Document)
    (contents : List Nat) : settle root entries doc ≠ .need contents := by
  -- Take the two kinds; each of their answers is a reject, evidence or an accept.
  unfold settle
  cases doc.kind with
  | certificate =>
    rcases settleCertificate_cases root entries doc with h | ⟨_, ⟨_, _, h⟩ | ⟨_, h⟩⟩ <;>
      simp only [h] <;> simp
  | finalization =>
    rcases settleFinalization_cases root entries.head? doc with h | h | ⟨_, _, ⟨_, h⟩ | h⟩ <;>
      simp only [h] <;> simp

/-- When nothing is missing, every named input has an entry. -/
theorem missing_nil (accepted : List Accepted) (doc : Document) (h : missing accepted doc = [])
    (content : Nat) (hc : content ∈ inputs doc) : ∃ entry, entryFor accepted content = some entry := by
  -- The filter kept nothing, so this input did not pass its test.
  have keep := List.filter_eq_nil_iff.mp h content hc
  -- The test was "has no entry".
  cases he : entryFor accepted content with
  | none => simp [he] at keep
  | some entry => exact ⟨entry, rfl⟩

/-- Needs only named inputs. The verdict waits for nothing but accepted blocks under
content digests the document itself names (its block's heads, or the block its
segment hangs from), and names exactly those that have none yet. -/
theorem judge_needs_only_named_inputs (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (contents : List Nat) (h : judge log root accepted doc = .need contents) :
    contents = missing accepted doc ∧ contents ≠ []
      ∧ ∀ content, content ∈ contents →
          content ∈ inputs doc ∧ entryFor accepted content = none := by
  -- Of the three ways to answer, only the second is a need.
  rcases judge_cases log root accepted doc with ⟨reason, _, e⟩ | ⟨_, hm, e⟩ | ⟨_, _, e⟩
  -- A reject is not a need.
  · rw [e] at h; cases h
  -- The need names the missing inputs.
  · rw [e] at h
    have hc : contents = missing accepted doc := (Verdict.need.inj h).symm
    refine ⟨hc, by rw [hc]; exact hm, ?_⟩
    -- Each of them is a named input with no entry.
    intro content hmem
    rw [hc] at hmem
    have ⟨hin, hnone⟩ := List.mem_filter.mp hmem
    exact ⟨hin, by simpa using hnone⟩
  -- A settled verdict never waits.
  · rw [e] at h; exact absurd h (settle_never_needs root _ doc contents)

/-- Decided once given. When every named input has an accepted block, the verdict is
not a need. A block on the root and a segment that hangs from the root name no
input and are decided at once. -/
theorem judge_decided_once_given (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document)
    (h : ∀ content, content ∈ inputs doc → ∃ entry, entryFor accepted content = some entry)
    (contents : List Nat) : judge log root accepted doc ≠ .need contents := by
  -- Suppose it were a need: it would name an input with no entry.
  intro hn
  have ⟨_, hne, all⟩ := judge_needs_only_named_inputs log root accepted doc contents hn
  -- The list is not empty, so take its first content.
  cases contents with
  | nil => exact hne rfl
  | cons first more =>
    have ⟨hin, hnone⟩ := all first (List.mem_cons_self first more)
    -- But that input has an entry.
    have ⟨entry, he⟩ := h first hin
    rw [he] at hnone; cases hnone

/-- Mapping a list through two functions that agree on its entries gives one list. -/
theorem filterMap_agree {α β : Type} (f g : α → Option β) :
    ∀ l : List α, (∀ x, x ∈ l → f x = g x) → l.filterMap f = l.filterMap g
  -- Nothing to map.
  | [], _ => rfl
  -- The first entry agrees, and so does the rest.
  | x :: xs, h => by
    have hx := h x (List.mem_cons_self x xs)
    have ih := filterMap_agree f g xs (fun y hy => h y (List.mem_cons_of_mem x hy))
    simp [List.filterMap_cons, hx, ih]

/-- Depends only on those entries. Two nodes whose accepted blocks give the same
entry (or none) under every content digest the document names give the same
verdict, whatever else either holds: other documents, sibling heads, evidence,
later epochs, a different arrival order, an anchor, access-control state. -/
theorem judge_depends_only_on_named_entries (log : Nat) (root : Rule)
    (accepted accepted' : List Accepted) (doc : Document)
    (h : ∀ content, content ∈ inputs doc → entryFor accepted content = entryFor accepted' content) :
    judge log root accepted doc = judge log root accepted' doc := by
  -- The same inputs are missing.
  have hm : missing accepted doc = missing accepted' doc := by
    unfold missing
    apply List.filter_congr
    intro content hc
    rw [h content hc]
  -- And the same entries are at hand.
  have hg : given accepted doc = given accepted' doc :=
    filterMap_agree _ _ _ h
  -- So every line of the definition reads the same.
  simp [judge, hm, hg]

/-- Verdict final. A verdict that is not a need is final at a node: accept, evidence
and reject alike, for a block on the root, a block with one head, a block with
several heads and a finalization document. Whatever the node accepts later, as long
as the entries it already has stay as they are, the answer is the same; evidence
never turns into an accept and an accept never turns into evidence. -/
theorem verdict_is_final (log : Nat) (root : Rule) (accepted later : List Accepted)
    (doc : Document)
    (keeps : ∀ content entry, entryFor accepted content = some entry →
      entryFor later content = some entry)
    (decided : ∀ contents, judge log root accepted doc ≠ .need contents) :
    judge log root later doc = judge log root accepted doc := by
  -- Take the three ways the first verdict was reached.
  rcases judge_cases log root accepted doc with ⟨reason, hg, e⟩ | ⟨_, _, e⟩ | ⟨_, hm, _⟩
  -- A reject on its own bytes reads no entry at all.
  · rw [e]; simp [judge, hg]
  -- A need was ruled out.
  · exact absurd e (decided _)
  -- Settled: every named input had an entry, and the later node has the same ones.
  · apply Eq.symm
    apply judge_depends_only_on_named_entries
    intro content hc
    have ⟨entry, he⟩ := missing_nil accepted doc hm content hc
    rw [he, keeps content entry he]

/-- The address a document arrived under changes nothing: one content under two
addresses gets one verdict. -/
theorem judge_ignores_address (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (address : Nat) :
    judge log root accepted { doc with address := address } = judge log root accepted doc := by
  -- No line of the definition reads the address.
  rfl

/-- A document is AUTHENTICATED against the accepted blocks: every input it names
has an entry, and each of those entries (or the root, when it names none) gives
exactly the epoch start and the rules the document names. -/
def Authenticated (root : Rule) (accepted : List Accepted) (doc : Document) : Prop :=
  -- Naming no input: it must name the root's start and rules.
  (inputs doc = [] → epochStart root none = (doc.block.base, doc.rule))
    -- Each named input gives the start and rules it names.
    ∧ ∀ content, content ∈ inputs doc → ∃ entry, entryFor accepted content = some entry
        ∧ epochStart root (some entry) = (doc.block.base, doc.rule)

/-- Nothing merges before it is authenticated. A document that merges, as an
accepted block or as evidence, passed the test on its own bytes AND names the epoch
start and rules that every accepted block it names gives. So the committee whose
quorum it carries is one an accepted block gives, never only its own claim. -/
theorem merged_is_authenticated (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (h : (judge log root accepted doc).merges = true) :
    gate log root doc = none ∧ Authenticated root accepted doc := by
  -- Take the three ways to answer; only a settled verdict merges.
  rcases judge_cases log root accepted doc with ⟨reason, _, e⟩ | ⟨_, _, e⟩ | ⟨hg, hm, e⟩
  · rw [e] at h; cases h
  · rw [e] at h; cases h
  · refine ⟨hg, ?_⟩
    rw [e] at h
    -- Every named input has an entry, and that entry is among the ones at hand.
    have have_entry := missing_nil accepted doc hm
    unfold settle at h
    -- Take the two kinds of document.
    cases hk : doc.kind with
    | certificate =>
      rw [hk] at h
      simp only at h
      -- A certificate that merged passed the test on every head.
      rcases settleCertificate_cases root (given accepted doc) doc with r | ⟨all, _⟩
      · rw [r] at h; cases h
      · have each := List.all_eq_true.mp all
        constructor
        -- No head: the root is the one head looked at.
        · intro none_named
          have empty : given accepted doc = [] := by simp [given, none_named]
          have := each none (by rw [empty]; simp [headsOf])
          exact of_decide_eq_true this
        -- A head: its entry is among those looked at.
        · intro content hc
          have ⟨entry, he⟩ := have_entry content hc
          have mem : entry ∈ given accepted doc := List.mem_filterMap.mpr ⟨content, hc, he⟩
          exact ⟨entry, he, of_decide_eq_true (each (some entry) (mem_headsOf _ entry mem))⟩
    | finalization =>
      rw [hk] at h
      simp only at h
      -- A finalization document that merged named the start its hang point gives.
      rcases settleFinalization_cases root (given accepted doc).head? doc with r | r | ⟨start, _, _⟩
      · rw [r] at h; cases h
      · rw [r] at h; cases h
      · -- Does it hang from the root or from a block?
        cases hf : doc.hangsFrom with
        | none =>
          have empty : given accepted doc = [] := by simp [given, inputs, hk, hf]
          rw [empty] at start
          exact ⟨fun _ => start, by intro content hc; simp [inputs, hk, hf] at hc⟩
        | some under =>
          have named : under ∈ inputs doc := by simp [inputs, hk, hf]
          have ⟨entry, he⟩ := have_entry under named
          have one : given accepted doc = [entry] := by simp [given, inputs, hk, hf, he]
          rw [one] at start
          constructor
          · intro none_named; rw [none_named] at named; cases named
          · intro content hc
            have same : content = under := by simpa [inputs, hk, hf] using hc
            rw [same]
            exact ⟨entry, he, start⟩

/-- Evidence carries the quorum of the committee an ACCEPTED block gives. If the
verdict is evidence, then for every input the document names there is an accepted
entry, and the document's signers carry the quorum weight of the committee that
entry gives its children (not merely of the committee the document claims); a
document naming no input carries the quorum of the root's committee. -/
theorem evidence_carries_accepted_quorum (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (broken : Option Reason) (convicts : List Nat)
    (h : judge log root accepted doc = .evidence broken convicts) :
    (inputs doc = [] → checkpointCertified root.committee doc.signers = true)
      ∧ ∀ content, content ∈ inputs doc → ∃ entry, entryFor accepted content = some entry
          ∧ checkpointCertified (epochStart root (some entry)).2.committee doc.signers = true := by
  -- Evidence merges, so the document is authenticated and certified as claimed.
  have ⟨hg, onRoot, onEntry⟩ := merged_is_authenticated log root accepted doc (by rw [h]; rfl)
  have certified := (gate_none log root doc hg).2.2.2
  constructor
  -- On the root: the rules it names are the root's.
  · intro none_named
    have start := onRoot none_named
    simp only [epochStart, Prod.mk.injEq] at start
    rw [start.2]; exact certified
  -- On an entry: the rules it names are the ones that entry gives.
  · intro content hc
    have ⟨entry, he, start⟩ := onEntry content hc
    exact ⟨entry, he, by rw [start]; exact certified⟩

/-- The claim alone never merges anything. While some block the document names is
not accepted, the verdict is a reject or a need, however much weight of the
committee it names has signed: so such a document can halt no reader and convict
nobody. -/
theorem unauthenticated_never_merges (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (content : Nat) (hc : content ∈ inputs doc)
    (hn : entryFor accepted content = none) : (judge log root accepted doc).merges = false := by
  -- If it merged, every named input would have an entry.
  cases hm : (judge log root accepted doc).merges with
  | false => rfl
  | true =>
    have ⟨_, _, onEntry⟩ := merged_is_authenticated log root accepted doc hm
    have ⟨entry, he, _⟩ := onEntry content hc
    rw [he] at hn; cases hn

/-- An accept is a certificate that passed every test, and leaves the entry made of
its own fields. -/
theorem judge_accept (log : Nat) (root : Rule) (accepted : List Accepted) (doc : Document)
    (entry : Accepted) (h : judge log root accepted doc = .accept entry) :
    entry = entryOf doc ∧ doc.kind = .certificate
      ∧ bodyBroken doc.rule (headsOf (given accepted doc)) doc.body = none
      ∧ gate log root doc = none ∧ Authenticated root accepted doc := by
  -- An accept merges, so the document is authenticated.
  have ⟨hg, auth⟩ := merged_is_authenticated log root accepted doc (by rw [h]; rfl)
  -- Only a settled verdict is an accept.
  rcases judge_cases log root accepted doc with ⟨reason, _, e⟩ | ⟨_, _, e⟩ | ⟨_, _, e⟩
  · rw [e] at h; cases h
  · rw [e] at h; cases h
  · rw [e] at h
    unfold settle at h
    -- Take the two kinds of document.
    cases hk : doc.kind with
    | certificate =>
      rw [hk] at h
      simp only at h
      -- Of a certificate's three answers only the last is an accept.
      rcases settleCertificate_cases root (given accepted doc) doc with r | ⟨_, ⟨_, _, r⟩ | ⟨hb, r⟩⟩
      · rw [r] at h; cases h
      · rw [r] at h; cases h
      · rw [r] at h
        exact ⟨(Verdict.accept.inj h).symm, rfl, hb, hg, auth⟩
    | finalization =>
      rw [hk] at h
      simp only at h
      -- A finalization document is never an accept.
      rcases settleFinalization_cases root (given accepted doc).head? doc with
        r | r | ⟨_, _, ⟨_, r⟩ | r⟩ <;> rw [r] at h <;> cases h

/-- A finalization document is never accepted as a block, whatever it carries. -/
theorem finalization_never_accepted (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (hk : doc.kind = .finalization) (entry : Accepted) :
    judge log root accepted doc ≠ .accept entry := by
  -- An accept is a certificate.
  intro h
  have := (judge_accept log root accepted doc entry h).2.1
  rw [hk] at this; cases this

/-- A block with more than one head is never accepted, whoever signed it and
whatever its heads are. -/
theorem several_heads_never_accepted (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (hh : 2 ≤ doc.block.heads.length) (entry : Accepted) :
    judge log root accepted doc ≠ .accept entry := by
  -- An accept breaks no rule, and several heads is the first rule looked at.
  intro h
  have hb := (judge_accept log root accepted doc entry h).2.2.1
  simp [bodyBroken, Document.body, hh] at hb

/-- Whom evidence names. Evidence of a broken rule convicts exactly the seats of the
document's (authenticated) committee among its signers. Evidence of no broken rule
is a finalization document of valid blocks and convicts nobody. -/
theorem evidence_names_whom (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (broken : Option Reason) (convicts : List Nat)
    (h : judge log root accepted doc = .evidence broken convicts) :
    (∃ reason, broken = some reason ∧ convicts = convicted doc)
      ∨ (broken = none ∧ convicts = [] ∧ doc.kind = .finalization) := by
  -- Only a settled verdict is evidence.
  rcases judge_cases log root accepted doc with ⟨reason, _, e⟩ | ⟨_, _, e⟩ | ⟨_, _, e⟩
  · rw [e] at h; cases h
  · rw [e] at h; cases h
  · rw [e] at h
    unfold settle at h
    -- Take the two kinds of document.
    cases hk : doc.kind with
    | certificate =>
      rw [hk] at h
      simp only at h
      -- A certificate is evidence only of a broken rule.
      rcases settleCertificate_cases root (given accepted doc) doc with r | ⟨_, ⟨reason, _, r⟩ | ⟨_, r⟩⟩
      · rw [r] at h; cases h
      · rw [r] at h; cases h; exact Or.inl ⟨reason, rfl, rfl⟩
      · rw [r] at h; cases h
    | finalization =>
      rw [hk] at h
      simp only at h
      -- A finalization document is evidence of a broken rule or of none.
      rcases settleFinalization_cases root (given accepted doc).head? doc with
        r | r | ⟨_, _, ⟨reason, r⟩ | r⟩
      · rw [r] at h; cases h
      · rw [r] at h; cases h
      · rw [r] at h; cases h; exact Or.inl ⟨reason, rfl, rfl⟩
      · rw [r] at h; cases h; exact Or.inr ⟨rfl, rfl, rfl⟩

/-- An accepted block names the start its parent gives. The entry an accept leaves
for a block with one head carries that head as its parent, and the epoch start and
rules that the head's accepted entry gives its children. Chains of accepted entries
are therefore linked epoch by epoch, by digest. -/
theorem accept_names_its_start (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (entry : Accepted) (head : Nat) (hh : doc.block.heads = [head])
    (h : judge log root accepted doc = .accept entry) :
    entry.parent = some head ∧ ∃ parent, entryFor accepted head = some parent
      ∧ (entry.base, entry.rule) = epochStart root (some parent) := by
  -- An accept is a certificate, authenticated, and leaves its own fields.
  have ⟨he, hk, _, _, _, onEntry⟩ := judge_accept log root accepted doc entry h
  -- Its one head is its one named input.
  have named : head ∈ inputs doc := by simp [inputs, hk, hh]
  have ⟨parent, hp, start⟩ := onEntry head named
  -- The entry's fields are the document's.
  rw [he]
  exact ⟨by simp [entryOf, Block.parent, hh], parent, hp, start.symm⟩

/-- A block that breaks no rule carries no handoff that breaks one. -/
theorem bodyBroken_none_handoff (rule : Rule) (heads : List (Option Accepted)) (x : Body)
    (h : bodyBroken rule heads x = none) : handoffBroken rule x.handoff = none := by
  -- Open the definition: the head count, the one parent, the step, then the handoff.
  unfold bodyBroken at h
  by_cases hl : 2 ≤ x.block.heads.length
  -- Several heads would be a broken rule.
  · simp [hl] at h
  · simp only [hl, if_false] at h
    cases heads with
    -- No parent entry would be a broken rule.
    | nil => simp at h
    | cons head tail =>
      cases tail with
      -- Two parent entries would be a broken rule.
      | cons second more => simp at h
      | nil =>
        -- One parent: the step is right, and what is left is the handoff.
        cases hs : stepBroken head x.block with
        | some reason => simp [hs] at h
        | none => simpa [hs] using h

/-- The verdict checks the policy on every rule it lets in. An accept means the
root's rules follow the quorum policy, the rules the accepted block is under follow
it, and so do the rules its handoff names, if it has one. So every entry the
verdict leaves carries only rules the policy allows. -/
theorem accepted_rules_are_well_formed (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (entry : Accepted) (h : judge log root accepted doc = .accept entry) :
    root.wellFormed = true ∧ entry.rule.wellFormed = true
      ∧ ∀ next, entry.next = some next → next.wellFormed = true := by
  -- An accept passed the test on its own bytes and breaks no rule.
  have ⟨he, _, hb, hg, _⟩ := judge_accept log root accepted doc entry h
  have facts := gate_none log root doc hg
  have handoff_ok := bodyBroken_none_handoff _ _ _ hb
  rw [he]
  refine ⟨facts.1, facts.2.2.1, ?_⟩
  -- The next rules come from the handoff, which was judged.
  intro next hn
  cases hh : doc.handoff with
  | none => simp [entryOf, hh] at hn
  | some handoff =>
    simp only [entryOf, hh, Option.map_some', Option.some.injEq] at hn
    simp only [Document.body, hh, handoffBroken] at handoff_ok
    -- A handoff that breaks no rule was accepted, and names well-formed rules.
    cases hv : handoffVerdict doc.rule handoff with
    | reject reason => simp [hv] at handoff_ok
    | need input => exact absurd hv (handoffVerdict_never_needs doc.rule handoff input)
    | accept named =>
      have ⟨same, formed, _⟩ := handoffVerdict_accept doc.rule handoff named hv
      rw [← hn, same]; exact formed

/-! ## A retired committee -/

/-- A child of a block that ended its epoch belongs to the committee the handoff
named, whatever epoch number the child writes. If a document that names the
accepted terminal block `terminal` (as a head, or as the block its segment hangs
from) merges, then it names `terminal` as its epoch start and the handoff's rules
as its rules, and its signers carry the quorum of the NEW committee. -/
theorem child_of_terminal_takes_named_committee (log : Nat) (root : Rule)
    (accepted : List Accepted) (doc : Document) (terminal : Accepted) (next : Rule)
    (ht : terminal.next = some next) (hin : terminal.content ∈ inputs doc)
    (he : entryFor accepted terminal.content = some terminal)
    (hm : (judge log root accepted doc).merges = true) :
    doc.block.base = some terminal.content ∧ doc.rule = next
      ∧ checkpointCertified next.committee doc.signers = true := by
  -- A merged document is authenticated against the entry of every input.
  have ⟨hg, _, onEntry⟩ := merged_is_authenticated log root accepted doc hm
  have ⟨entry, he', start⟩ := onEntry terminal.content hin
  -- The entry is the terminal block's.
  rw [he] at he'
  cases he'
  -- A terminal block gives itself and the handoff's rules.
  simp only [epochStart, ht, Prod.mk.injEq] at start
  refine ⟨start.1.symm, start.2.symm, ?_⟩
  -- And the document is certified under the rules it names.
  rw [start.2]; exact (gate_none log root doc hg).2.2.2

/-- The retired committee cannot build on its own handoff. A document on an accepted
terminal block whose signers do not carry the quorum of the committee the handoff
named does not merge: not as a block and not as evidence, whatever epoch number,
epoch start and rules it writes. So it can neither be read nor halt a reader. -/
theorem retired_committee_cannot_build_on_handoff (log : Nat) (root : Rule)
    (accepted : List Accepted) (doc : Document) (terminal : Accepted) (next : Rule)
    (ht : terminal.next = some next) (hin : terminal.content ∈ inputs doc)
    (he : entryFor accepted terminal.content = some terminal)
    (hq : checkpointCertified next.committee doc.signers = false) :
    (judge log root accepted doc).merges = false := by
  -- If it merged it would carry the new committee's quorum.
  cases hm : (judge log root accepted doc).merges with
  | false => rfl
  | true =>
    have := (child_of_terminal_takes_named_committee log root accepted doc terminal next
      ht hin he hm).2.2
    rw [hq] at this; cases this

/-- An entry is ABOVE the anchor: it names the epoch start and rules that the
anchor, or an entry above the anchor, gives its children. The entries of accepted
blocks on the anchor are of this kind (`accept_names_its_start`). -/
inductive Above (root : Rule) (anchor : Accepted) : Accepted → Prop where
  -- A child of the anchor.
  | child (entry : Accepted) :
    (entry.base, entry.rule) = epochStart root (some anchor) → Above root anchor entry
  -- A child of an entry above the anchor.
  | step (parent entry : Accepted) : Above root anchor parent →
    (entry.base, entry.rule) = epochStart root (some parent) → Above root anchor entry

/-- Above a terminal anchor every entry is under a committee named at or after the
anchor: its epoch start is the anchor itself or a terminal block above the anchor. -/
theorem above_names_later_start (root : Rule) (anchor : Accepted) (next : Rule)
    (ht : anchor.next = some next) (entry : Accepted) (h : Above root anchor entry) :
    entry.base = some anchor.content
      ∨ ∃ terminal, Above root anchor terminal ∧ entry.base = some terminal.content := by
  -- Go up the chain from the anchor.
  induction h with
  -- A child of the anchor names the anchor.
  | child entry start =>
    simp only [epochStart, ht, Prod.mk.injEq] at start
    exact Or.inl start.1
  -- A child of an entry above: did that entry end its epoch?
  | step parent entry above start ih =>
    cases hn : parent.next with
    -- Yes: the child names it.
    | some rule =>
      simp only [epochStart, hn, Prod.mk.injEq] at start
      exact Or.inr ⟨parent, above, start.1⟩
    -- No: the child names what it named.
    | none =>
      simp only [epochStart, hn, Prod.mk.injEq] at start
      rw [start.1]; exact ih

/-- No document of a retired committee merges at or above the anchor. Let the
anchor be an accepted block that ended its epoch. Any document that merges and
names the anchor, or an entry above the anchor, as an input names as its
committee's identity the anchor itself or a terminal block above the anchor, never
the start of the anchor's own epoch or of an earlier one, and carries the quorum of
the committee that input gives. The epoch number it writes plays no part. -/
theorem merged_above_anchor_is_under_later_committee (log : Nat) (root : Rule)
    (accepted : List Accepted) (doc : Document) (anchor : Accepted) (next : Rule)
    (ht : anchor.next = some next) (head : Accepted)
    (hh : head = anchor ∨ Above root anchor head) (hin : head.content ∈ inputs doc)
    (he : entryFor accepted head.content = some head)
    (hm : (judge log root accepted doc).merges = true) :
    (doc.block.base = some anchor.content
        ∨ ∃ terminal, Above root anchor terminal ∧ doc.block.base = some terminal.content)
      ∧ checkpointCertified (epochStart root (some head)).2.committee doc.signers = true := by
  -- A merged document is authenticated against the entry of this input.
  have ⟨hg, _, onEntry⟩ := merged_is_authenticated log root accepted doc hm
  have ⟨entry, he', start⟩ := onEntry head.content hin
  rw [he] at he'
  cases he'
  -- So the entry it would leave is above the anchor.
  have above : Above root anchor (entryOf doc) := by
    cases hh with
    | inl same => rw [same] at start; exact Above.child _ start.symm
    | inr up => exact Above.step head _ up start.symm
  -- And an entry above a terminal anchor names a later start.
  refine ⟨above_names_later_start root anchor next ht _ above, ?_⟩
  rw [start]; exact (gate_none log root doc hg).2.2.2

/-- A document that merges carries the quorum of the committee an ACCEPTED block
gives: for every input it names there is an accepted entry, and its signers carry
the quorum weight of the committee that entry gives its children; a document naming
no input carries the quorum of the root's committee. -/
theorem merged_carries_accepted_quorum (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (h : (judge log root accepted doc).merges = true) :
    (inputs doc = [] → checkpointCertified root.committee doc.signers = true)
      ∧ ∀ content, content ∈ inputs doc → ∃ entry, entryFor accepted content = some entry
          ∧ checkpointCertified (epochStart root (some entry)).2.committee doc.signers = true := by
  -- The document is authenticated and certified as claimed.
  have ⟨hg, onRoot, onEntry⟩ := merged_is_authenticated log root accepted doc h
  have certified := (gate_none log root doc hg).2.2.2
  constructor
  -- On the root: the rules it names are the root's.
  · intro none_named
    have start := onRoot none_named
    simp only [epochStart, Prod.mk.injEq] at start
    rw [start.2]; exact certified
  -- On an entry: the rules it names are the ones that entry gives.
  · intro content hc
    have ⟨entry, he, start⟩ := onEntry content hc
    exact ⟨entry, he, by rw [start]; exact certified⟩

/-! ## The access-control door -/

/-- The decision the access-control door makes: does the node's copy of the
committee (`projection`, made from the handoffs it accepted) list one of the
document's signers? A document that is not admitted is PARKED and offered again
later. The door is node-local and changes with time, so it must never judge. -/
def acpAdmits (projection : List Nat) (doc : Document) : Bool :=
  -- Some signer is listed.
  doc.signers.any fun signer => projection.contains signer

/-- What happens to a document at a node: parked at the door (none), or judged. This
is the only place the door and the verdict meet, and `judge` is not handed the
projection: it has no such argument, so by construction the door is never an input
to the verdict. -/
def atDoor (projection : List Nat) (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) : Option Verdict :=
  -- Admitted: the pure verdict. Not admitted: no verdict at all.
  if acpAdmits projection doc then some (judge log root accepted doc) else none

/-- The door only parks: it gives no verdict, or the verdict `judge` gives. It never
rejects and never turns an answer into another. -/
theorem door_only_parks (projection : List Nat) (log : Nat) (root : Rule)
    (accepted : List Accepted) (doc : Document) :
    atDoor projection log root accepted doc = none
      ∨ atDoor projection log root accepted doc = some (judge log root accepted doc) := by
  -- The two lines of the definition.
  cases h : acpAdmits projection doc <;> simp [atDoor, h]

/-- Two nodes with different access-control states never give different verdicts:
if both let the document through, both give the same one. -/
theorem door_never_splits (projection projection' : List Nat) (log : Nat) (root : Rule)
    (accepted : List Accepted) (doc : Document) (verdict verdict' : Verdict)
    (h : atDoor projection log root accepted doc = some verdict)
    (h' : atDoor projection' log root accepted doc = some verdict') : verdict = verdict' := by
  -- Each is the verdict `judge` gives.
  rcases door_only_parks projection log root accepted doc with e | e <;> rw [e] at h
  · cases h
  · rcases door_only_parks projection' log root accepted doc with e' | e' <;> rw [e'] at h'
    · cases h'
    · cases h; cases h'; rfl

/-! ## The seat: finalizations shown, the stop, signing and publishing -/

/-- Is some answer a yes? A yes anywhere wins. Otherwise the first answer that is
not a plain no (a need) is passed on. Otherwise no. -/
def anyYes : List (Check Bool) → Check Bool
  -- No answers: no.
  | [] => .accept false
  | answer :: rest =>
    match answer with
    -- A yes.
    | .accept true => .accept true
    -- A no: look at the rest.
    | .accept false => anyYes rest
    -- Undecided: a yes among the rest still wins; otherwise pass this on.
    | other =>
      match anyYes rest with
      | .accept true => .accept true
      | _ => other

/-- A yes among the answers makes the whole a yes. -/
theorem anyYes_of_mem : ∀ answers : List (Check Bool), .accept true ∈ answers →
    anyYes answers = .accept true
  -- An empty list has no yes.
  | [], h => by cases h
  | answer :: rest, h => by
    -- The yes is the first answer or among the rest.
    cases List.mem_cons.mp h with
    | inl first => rw [← first]; rfl
    | inr later =>
      -- Among the rest: the rest is a yes, whatever the first answer is.
      have ih := anyYes_of_mem rest later
      cases answer with
      | accept value => cases value <;> simp [anyYes, ih]
      | reject reason => simp [anyYes, ih]
      | need input => simp [anyYes, ih]

/-- A yes comes only from a yes among the answers. -/
theorem anyYes_yes : ∀ answers : List (Check Bool), anyYes answers = .accept true →
    .accept true ∈ answers
  -- An empty list answers no.
  | [], h => by simp [anyYes] at h
  | answer :: rest, h => by
    -- Look at the first answer.
    cases answer with
    | accept value =>
      cases value with
      -- A yes: here it is.
      | true => exact List.mem_cons_self _ _
      -- A no: the yes came from the rest.
      | false => exact List.mem_cons_of_mem _ (anyYes_yes rest (by simpa [anyYes] using h))
    -- Undecided: the whole is a yes only if the rest is.
    | reject reason =>
      cases hr : anyYes rest with
      | accept value =>
        cases value with
        | true => exact List.mem_cons_of_mem _ (anyYes_yes rest hr)
        | false => simp [anyYes, hr] at h
      | reject other => simp [anyYes, hr] at h
      | need input => simp [anyYes, hr] at h
    | need input =>
      cases hr : anyYes rest with
      | accept value =>
        cases value with
        | true => exact List.mem_cons_of_mem _ (anyYes_yes rest hr)
        | false => simp [anyYes, hr] at h
      | reject other => simp [anyYes, hr] at h
      | need other => simp [anyYes, hr] at h

/-- What a seat keeps. `record` is durable: the blocks it reserved (signed or about
to sign), newest first. `shown` is what its engine showed it as final and it still
holds. `stopped` is durable and written with the record: the epoch starts (the
committees' identities) in which the seat stopped. -/
structure Seat where
  -- The blocks reserved, newest first.
  record : List Block
  -- The blocks whose finalization the seat holds.
  shown : List Block
  -- The epochs, by their start, in which the seat signs no more.
  stopped : List (Option Nat)
  deriving DecidableEq, Repr

/-- Has the seat stopped in the epoch that starts at `base`? -/
def Seat.stoppedIn (seat : Seat) (base : Option Nat) : Bool :=
  -- The start is on its list.
  seat.stopped.contains base

/-- Does the seat hold the finalization of this block? -/
def Seat.holds (seat : Seat) (b : Block) : Bool :=
  -- The block is among those shown.
  seat.shown.contains b

/-- The decision the code makes (Covered in the model): is block `b` final for a
seat that holds finalizations of the blocks `shown`? Yes when one of them is `b` or
a block of the same epoch above `b` on its chain. Need: a block linking a shown
block down to `b` is not held. -/
def finalFor (view : List Block) (shown : List Block) (b : Block) : Check Bool :=
  -- Ask each shown block of the same epoch that is not lower than `b`.
  anyYes (shown.map fun c =>
    if c.base = b.base ∧ b.priority ≤ c.priority then below view b c else .accept false)

/-- The decision the code makes when a seat is shown a finalization (Rival in the
model): does block `b` conflict with something the seat knows of in the epoch, a
block it reserved or a finalization it holds, reserved or not? Yes when one of them
is a fork proof with `b`. This is the STOP TRIGGER, and it does not depend on
whether the receipt or the reservation came first. -/
def conflicts (view : List Block) (record shown : List Block) (b : Block) : Check Bool :=
  -- A fork proof with any block reserved or shown.
  anyYes ((record ++ shown).map fun c => forkProof view c b)

/-- What the seat keeps after its engine shows it block `b` as final (Present in
the model): it holds the finalization, and if `b` conflicts with what it knew it
stops for `b`'s epoch, in the same durable write. -/
def present (view : List Block) (seat : Seat) (b : Block) : Seat :=
  -- The record is untouched; the block is held; the stop is added on a conflict.
  ⟨seat.record, b :: seat.shown,
    if conflicts view seat.record seat.shown b = .accept true then b.base :: seat.stopped
    else seat.stopped⟩

/-- Why a seat waits before signing. -/
inductive Waiting where
  -- Its engine has not shown the block, or a block of the epoch above it, as final.
  | notFinal
  -- The block's parent is neither reserved nor the start of the epoch: the seat
  -- signs bottom-up, one block at a time.
  | parentUnsigned
  -- A block that links two blocks is not held.
  | input (missing : Missing)
  deriving DecidableEq, Repr

/-- The seat's answer on signing a block. -/
inductive Sign where
  -- Reserve it, then release the statement.
  | sign
  -- Not yet, and why.
  | wait (why : Waiting)
  -- Never this block, and why.
  | stop (why : Reason)
  deriving DecidableEq, Repr

/-- Is the block's parent reserved, or the start of its epoch? A block with no head
must be in the root's epoch. A block with several heads needs each of them so. -/
def dense (record : List Block) (b : Block) : Bool :=
  match b.heads with
  -- On the root: the first block of the root's epoch.
  | [] => b.base == none
  -- Each head is the epoch start or a reserved block.
  | first :: more => (first :: more).all fun head =>
    b.base == some head || record.any fun reserved => reserved.content == head

/-- The decision the code makes before a seat reserves block `b` (CanReserve in the
model). `valid` says that `b` follows the rules (`blockValid`). Stop: the seat has
stopped in `b`'s epoch; `b` breaks a rule; `b` is on a rival chain of the record.
Wait: `b` is not final for the seat yet; its parent is not reserved; a linking
block is not held. Sign: none of those. -/
def maySign (view : List Block) (seat : Seat) (valid : Bool) (b : Block) : Sign :=
  -- A stopped seat signs nothing more in the epoch.
  if seat.stoppedIn b.base then .stop .stopped
  -- A block that breaks a rule is never signed.
  else if valid = false then .stop .invalidBlock
  else
    match finalFor view seat.shown b with
    -- Final for the seat.
    | .accept true =>
      -- Bottom-up: the parent first.
      if dense seat.record b = false then .wait .parentUnsigned
      else
        match recordAgrees view seat.record b with
        -- On one chain with everything reserved in the epoch.
        | .accept _ => .sign
        -- A rival of the record.
        | .reject reason => .stop reason
        -- A linking block is missing.
        | .need input => .wait (.input input)
    -- Not shown as final.
    | .accept false => .wait .notFinal
    -- `finalFor` never rejects; kept so the function covers every case.
    | .reject reason => .stop reason
    -- A linking block is missing.
    | .need input => .wait (.input input)

/-- A seat signs only when every condition holds: it has not stopped in the epoch,
the block is valid and final for it, its parent is reserved, and it is on one chain
with the record. -/
theorem maySign_sign (view : List Block) (seat : Seat) (valid : Bool) (b : Block)
    (h : maySign view seat valid b = .sign) :
    seat.stoppedIn b.base = false ∧ valid = true ∧ finalFor view seat.shown b = .accept true
      ∧ dense seat.record b = true ∧ recordAgrees view seat.record b = .accept () := by
  -- Take the tests of the definition one at a time; every other branch is no `sign`.
  cases hs : seat.stoppedIn b.base with
  | true => simp [maySign, hs] at h
  | false =>
    cases valid with
    | false => simp [maySign, hs] at h
    | true =>
      cases hf : finalFor view seat.shown b with
      | reject reason => simp [maySign, hs, hf] at h
      | need input => simp [maySign, hs, hf] at h
      | accept value =>
        cases value with
        | false => simp [maySign, hs, hf] at h
        | true =>
          cases hd : dense seat.record b with
          | false => simp [maySign, hs, hf, hd] at h
          | true =>
            cases hr : recordAgrees view seat.record b with
            | accept value => exact ⟨rfl, rfl, rfl, rfl, rfl⟩
            | reject reason => simp [maySign, hs, hf, hd, hr] at h
            | need input => simp [maySign, hs, hf, hd, hr] at h

/-- A seat that has stopped in an epoch signs nothing more in it. -/
theorem stopped_signs_nothing (view : List Block) (seat : Seat) (valid : Bool) (b : Block)
    (h : seat.stoppedIn b.base = true) : maySign view seat valid b = .stop .stopped := by
  -- The first line of the definition.
  simp [maySign, h]

/-- A block that breaks a rule is never signed. -/
theorem invalid_never_signed (view : List Block) (seat : Seat) (b : Block) :
    maySign view seat false b ≠ .sign := by
  -- A signature needs a valid block.
  intro h
  have := (maySign_sign view seat false b h).2.1
  cases this

/-- A block is signed only after the engine showed it, or a block of its epoch above
it, as final: a seat with no finalization signs nothing, however high the block and
whatever is missing. -/
theorem unshown_never_signed (view : List Block) (seat : Seat) (valid : Bool) (b : Block)
    (h : seat.shown = []) : maySign view seat valid b ≠ .sign := by
  -- A signature needs the block to be final for the seat.
  intro hs
  have final := (maySign_sign view seat valid b hs).2.2.1
  -- With nothing shown the answer is a plain no.
  simp [finalFor, h, anyYes] at final

/-- What the seat keeps after deciding on block `b`: the block is reserved when
`maySign` says sign, and nothing changes otherwise. -/
def reserve (view : List Block) (seat : Seat) (valid : Bool) (b : Block) : Seat :=
  -- Reserve only on `sign`.
  if maySign view seat valid b = .sign then ⟨b :: seat.record, seat.shown, seat.stopped⟩ else seat

/-- Reserving by `maySign` keeps the record an honest run, so everything proved of
an honest run holds of it: one chain per epoch, and never a fork proof. -/
theorem reserve_keeps_honest (view : List Block) (seat : Seat) (valid : Bool) (b : Block)
    (h : HonestRun view seat.record) : HonestRun view (reserve view seat valid b).record := by
  -- Did the seat sign?
  by_cases hs : maySign view seat valid b = .sign
  -- Yes: the block passed the chain check against the record.
  · simp only [reserve, hs, if_true]
    exact ⟨h, (maySign_sign view seat valid b hs).2.2.2.2⟩
  -- No: the record is as it was.
  · simp only [reserve, hs, if_false]; exact h

/-- A fork proof is between two blocks of one epoch. -/
theorem fork_same_base (view : List Block) (a b : Block) (h : forkProof view a b = .accept true) :
    a.base = b.base := by
  -- Blocks of different epochs are never a fork proof.
  cases Decidable.em (a.base = b.base) with
  | inl same => exact same
  | inr other => rw [other_epoch_is_no_fork view a b other] at h; cases h

/-- A conflict stops the seat: after being shown a block that conflicts with what it
knew, the seat has stopped in that block's epoch. -/
theorem conflict_stops (view : List Block) (seat : Seat) (b : Block)
    (h : conflicts view seat.record seat.shown b = .accept true) :
    (present view seat b).stoppedIn b.base = true := by
  -- The stop is added, and it is the first entry of the list.
  simp [present, Seat.stoppedIn, h]

/-- The stop is for ever: being shown more blocks never removes it. -/
theorem stop_is_forever (view : List Block) (seat : Seat) (b : Block) (base : Option Nat)
    (h : seat.stoppedIn base = true) : (present view seat b).stoppedIn base = true := by
  -- The list of stops only grows.
  unfold Seat.stoppedIn at h ⊢
  have mem : base ∈ seat.stopped := by simpa using h
  by_cases hc : conflicts view seat.record seat.shown b = .accept true <;>
    simp [present, hc, mem]

/-- Held conflict stops. A seat shown a block that is a fork proof with a block it
reserved, or with a finalization it already holds, stops in that epoch: two
conflicting finalizations are the trigger by themselves. -/
theorem held_conflict_stops (view : List Block) (seat : Seat) (a b : Block)
    (ha : a ∈ seat.record ∨ a ∈ seat.shown) (hf : forkProof view a b = .accept true) :
    (present view seat b).stoppedIn b.base = true := by
  -- The fork proof with `a` is among the answers asked, so the answer is a yes.
  apply conflict_stops
  apply anyYes_of_mem
  exact List.mem_map.mpr ⟨a, List.mem_append.mpr ha, hf⟩

/-- Receipt before reservation does not hide a conflict. Shown two blocks that are a
fork proof, in either order and before reserving anything, the seat has stopped in
their epoch. -/
theorem conflicting_finalizations_stop_in_either_order (view : List Block) (seat : Seat)
    (a b : Block) (hf : forkProof view a b = .accept true) :
    (present view (present view seat a) b).stoppedIn b.base = true
      ∧ (present view (present view seat b) a).stoppedIn a.base = true := by
  constructor
  -- First `a`, then `b`: `a` is held when `b` is shown.
  · exact held_conflict_stops view (present view seat a) a b
      (Or.inr (by simp [present])) hf
  -- First `b`, then `a`: the fork proof reads the same in either order.
  · exact held_conflict_stops view (present view seat b) b a
      (Or.inr (by simp [present])) (by rw [forkProof_comm]; exact hf)

/-- The decision the code makes (MustPublish in the model): must the seat publish
the engine's finalization of block `b` as a document? Yes when it holds it and
either the block, or a block of its epoch under it, breaks a rule (`sound` is
false), or the seat has stopped in that epoch. A stopped seat publishes EVERY
finalization it holds in the epoch, the one for a valid block it signed too: a
reader halts on the pair, and neither alone shows a conflict. -/
def mustPublish (seat : Seat) (sound : Bool) (b : Block) : Bool :=
  -- Held, and unsound or in a stopped epoch.
  seat.holds b && (!sound || seat.stoppedIn b.base)

/-- A finalization of a block that breaks a rule, or of a block above one, is
published by every seat that holds it. -/
theorem invalid_is_published (seat : Seat) (b : Block) (h : seat.holds b = true) :
    mustPublish seat false b = true := by
  -- Held and unsound.
  simp [mustPublish, h]

/-- Once stopped, a seat publishes every finalization it holds in the epoch,
whether the block is valid or not and whether it signed it or not. -/
theorem stopped_publishes_every_held (seat : Seat) (sound : Bool) (b : Block)
    (hh : seat.holds b = true) (hs : seat.stoppedIn b.base = true) :
    mustPublish seat sound b = true := by
  -- Held and in a stopped epoch.
  simp [mustPublish, hh, hs]

/-- A seat that has not stopped keeps the finalization of a sound block to itself:
it will checkpoint that block instead. -/
theorem running_seat_publishes_only_invalid (seat : Seat) (b : Block)
    (hs : seat.stoppedIn b.base = false) : mustPublish seat true b = false := by
  -- Sound and not stopped.
  simp [mustPublish, hs]

/-- A seat publishes only finalizations it holds. -/
theorem unheld_is_not_published (seat : Seat) (sound : Bool) (b : Block)
    (h : seat.holds b = false) : mustPublish seat sound b = false := by
  -- Not held.
  simp [mustPublish, h]

/-- A refusal does not stay silent, and the block the seat signed is published with
it. If a seat reserved block `a`, holds its finalization, and is then shown a block
`b` that is a fork proof with `a`, it must publish BOTH finalizations: the one of
`b` it refuses and the one of the valid block `a` it signed. (An earlier version of
this file proved that a signed valid block is never published; with the stop rule
of the model that is false: `signed_block_is_published_after_a_stop` below runs
it.) -/
theorem stopped_seat_publishes_both (view : List Block) (seat : Seat) (a b : Block)
    (hheld : seat.holds a = true) (hf : forkProof view a b = .accept true) :
    mustPublish (present view seat b) true a = true
      ∧ mustPublish (present view seat b) true b = true := by
  -- The seat stops in `b`'s epoch, which is `a`'s epoch too.
  have held_a : a ∈ seat.shown := by simpa [Seat.holds] using hheld
  have stop := held_conflict_stops view seat a b (Or.inr held_a) hf
  have same := fork_same_base view a b hf
  constructor
  -- `a` is still held, in the stopped epoch.
  · apply stopped_publishes_every_held
    · simp [Seat.holds, present, held_a]
    · rw [same]; exact stop
  -- `b` is held now, in the stopped epoch.
  · apply stopped_publishes_every_held
    · simp [Seat.holds, present]
    · exact stop

/-- A duty to publish does not go away when the engine shows more blocks. -/
theorem mustPublish_persists (view : List Block) (seat : Seat) (sound : Bool) (b c : Block)
    (h : mustPublish seat sound b = true) : mustPublish (present view seat c) sound b = true := by
  -- Take the duty apart: held, and unsound or stopped.
  simp only [mustPublish, Bool.and_eq_true, Bool.or_eq_true] at h ⊢
  have held : b ∈ seat.shown := by simpa [Seat.holds] using h.1
  refine ⟨by simp [Seat.holds, present, held], ?_⟩
  -- Unsound stays unsound; a stop is for ever.
  cases h.2 with
  | inl unsound => exact Or.inl unsound
  | inr stopped => exact Or.inr (stop_is_forever view seat c b.base stopped)

/-! ## The read -/

/-- One row of what a reader looks at: a block that a merged document shows, by
content. It has no address: one content under two addresses gives equal rows. -/
structure Held where
  -- The content digest of the block.
  content : Nat
  -- The heads of the block.
  heads : List Nat
  -- The epoch start the block names: its committee's identity.
  base : Option Nat
  -- A document for it was accepted as a valid certified block.
  accepted : Bool
  -- It was accepted with a handoff: it ended its epoch.
  terminal : Bool
  -- It is shown by evidence of a broken rule.
  broken : Bool
  deriving DecidableEq, Repr

/-- The row of a block with the three marks given. -/
def rowOf (accepted terminal broken : Bool) (b : Block) : Held :=
  -- The block's content, heads and epoch start, and the marks.
  ⟨b.content, b.heads, b.base, accepted, terminal, broken⟩

/-- The rows a judged document gives the reader. An accepted certificate: its block,
accepted, terminal if it carried a handoff. A certificate kept as evidence: its
block, marked broken. A finalization document: every body of its segment and its
own block, none accepted, all marked broken if a block among them breaks a rule;
this is how its block hangs from the accepted block under its segment. A rejected
or waiting document gives nothing: it is not merged. -/
def rowsOf (verdict : Verdict) (doc : Document) : List Held :=
  match verdict with
  -- A valid certified block.
  | .accept entry => [rowOf true entry.next.isSome false doc.block]
  | .evidence broken _ =>
    match doc.kind with
    -- A certified block that breaks a rule.
    | .certificate => [rowOf false false broken.isSome doc.block]
    -- The engine's finalization: the path it carries.
    | .finalization =>
      (doc.segment ++ [doc.body]).map fun x => rowOf false false broken.isSome x.block
  -- Not merged.
  | .reject _ => []
  -- Not merged yet.
  | .need _ => []

/-- The rows of everything a node merged: each document judged against the node's
accepted blocks. -/
def heldRows (log : Nat) (root : Rule) (accepted : List Accepted) (docs : List Document) :
    List Held :=
  -- The rows of each document, in any order.
  docs.flatMap fun doc => rowsOf (judge log root accepted doc) doc

/-- The address a document arrived under changes none of its rows. -/
theorem rows_ignore_address (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) (address : Nat) :
    rowsOf (judge log root accepted { doc with address := address })
        { doc with address := address }
      = rowsOf (judge log root accepted doc) doc := by
  -- Neither the verdict nor the rows read the address.
  rfl

/-- Every row comes from a document that merged. -/
theorem row_comes_from_merged (log : Nat) (root : Rule) (accepted : List Accepted)
    (docs : List Document) (x : Held) (h : x ∈ heldRows log root accepted docs) :
    ∃ doc, doc ∈ docs ∧ (judge log root accepted doc).merges = true
      ∧ x ∈ rowsOf (judge log root accepted doc) doc := by
  -- The row is among the rows of one of the documents.
  have ⟨doc, hd, hx⟩ := List.mem_flatMap.mp h
  refine ⟨doc, hd, ?_, hx⟩
  -- A rejected or waiting document has no rows.
  cases hv : judge log root accepted doc with
  | accept entry => rfl
  | evidence broken convicts => rfl
  | reject reason => rw [hv] at hx; cases hx
  | need contents => rw [hv] at hx; cases hx

/-- Does this merged document's block build on `cur`? `cur` is a content digest, or
none for the root, on which a block with no head sits. -/
def sitsOn (cur : Option Nat) (h : Held) : Bool :=
  match cur with
  -- On the root: no head.
  | none => h.heads.isEmpty
  -- On a block: that block is among its heads.
  | some content => h.heads.contains content

/-- What stands on a block, counted by CONTENT: nothing, one content (under however
many addresses), or more than one content. -/
inductive Kids where
  -- Nothing merged builds on it.
  | none
  -- Everything merged that builds on it is this one content.
  | one (content : Nat)
  -- Two different contents build on it: two heads.
  | many
  deriving DecidableEq, Repr

/-- The contents that stand on `cur` among the merged documents. -/
def kids (held : List Held) (cur : Option Nat) : Kids :=
  match held.filter (sitsOn cur) with
  -- Nothing builds on it.
  | [] => .none
  -- Something does: is it all one content?
  | first :: rest =>
    if rest.all (fun h => h.content == first.content) then .one first.content else .many

/-- How a read ended. -/
inductive End where
  -- The chain ends here: nothing merged continues it. This is the log so far.
  | complete
  -- The log is HALTED here: two heads, or a block that breaks a rule.
  | halted
  -- The number of blocks asked for was read and the chain may go on.
  | more
  deriving DecidableEq, Repr

/-- Is the one content on `cur` an accepted block there? -/
def acceptedOn (held : List Held) (cur : Option Nat) (content : Nat) : Bool :=
  -- Some row for that content builds on `cur` and is accepted.
  held.any fun h => sitsOn cur h && h.content == content && h.accepted

/-- Is the one content on `cur` shown there by evidence of a broken rule? -/
def brokenOn (held : List Held) (cur : Option Nat) (content : Nat) : Bool :=
  -- Some row for that content builds on `cur` and is marked broken.
  held.any fun h => sitsOn cur h && h.content == content && h.broken

/-- What a reader is told about the part above its anchor: the accepted blocks, by
content digest, lowest first, and how the look upward ended. -/
structure Read where
  -- The contents read, in chain order.
  chain : List Nat
  -- Whether the chain ended, halted, or was cut at the limit.
  state : End
  deriving DecidableEq, Repr

/-- Look at most `limit` blocks upward from `cur` (an anchor's content digest, or
none for the root). At each block look at what stands on it, by content: nothing
ends the look; two contents halt; one content shown by evidence of a broken rule
halts. Otherwise go on from that one content: while `reading` and the content is
an accepted block it is read; from the first content that is not accepted on,
nothing more is read, but the look goes on, because two finalizations that part
above, or a broken rule above, still halt the log. A block with several heads
stands on each of its heads. -/
def readUpTo (held : List Held) : Nat → Bool → Option Nat → Read
  -- No blocks left to look at: stop without saying how the chain ends.
  | 0, _, _ => ⟨[], .more⟩
  | limit + 1, reading, cur =>
    match kids held cur with
    -- Nothing stands on it.
    | .none => ⟨[], .complete⟩
    -- Two heads.
    | .many => ⟨[], .halted⟩
    | .one content =>
      -- The one content breaks a rule: the committee broke the rules here.
      if brokenOn held cur content then ⟨[], .halted⟩
      -- An accepted block, and nothing unaccepted under it: read it and go on.
      else if reading && acceptedOn held cur content then
        ⟨content :: (readUpTo held limit true (some content)).chain,
          (readUpTo held limit true (some content)).state⟩
      -- Not accepted: read no further, and look on.
      else ⟨[], (readUpTo held limit false (some content)).state⟩

/-- The decision the code makes for a reader, for the part above its anchor
(ReadSet and Halted in the model): the chain, or that the log is halted, from the
rows of what it merged. The limit is one more than the number of rows: no chain of
distinct blocks is longer than that number, and the one extra step is the look at
what stands on the last block. -/
def read (held : List Held) (anchor : Option Nat) : Read :=
  -- Look as far as there could be blocks, and one step further.
  readUpTo held (held.length + 1) true anchor

/-- Nothing stands on a block exactly when no merged document builds on it. -/
theorem kids_none (held : List Held) (cur : Option Nat) (h : kids held cur = .none) :
    ∀ x, x ∈ held → sitsOn cur x = false := by
  -- Take a merged document and suppose it builds on the block.
  intro x hx
  cases hs : sitsOn cur x with
  | false => rfl
  | true =>
    -- Then it is among the documents found, so the answer was not "nothing".
    have hm : x ∈ held.filter (sitsOn cur) := List.mem_filter.mpr ⟨hx, hs⟩
    unfold kids at h
    cases hf : held.filter (sitsOn cur) with
    | nil => rw [hf] at hm; cases hm
    | cons first rest => rw [hf] at h; simp only at h; split at h <;> cases h

/-- One content stands on a block exactly when some merged document builds on it
and every one that does has that content. -/
theorem kids_one (held : List Held) (cur : Option Nat) (content : Nat)
    (h : kids held cur = .one content) :
    (∃ x, x ∈ held ∧ sitsOn cur x = true ∧ x.content = content)
      ∧ ∀ x, x ∈ held → sitsOn cur x = true → x.content = content := by
  -- Open the definition: the documents found, first and rest.
  unfold kids at h
  cases hf : held.filter (sitsOn cur) with
  | nil => rw [hf] at h; cases h
  | cons first rest =>
    rw [hf] at h
    simp only at h
    -- The rest all have the first one's content, or the answer would be "many".
    by_cases ha : rest.all (fun h => h.content == first.content) = true
    · simp only [ha, if_true] at h
      have hc : first.content = content := Kids.one.inj h
      -- The first one is merged and builds on the block.
      have hfirst : first ∈ held.filter (sitsOn cur) := by rw [hf]; exact List.mem_cons_self first rest
      have ⟨hfm, hfs⟩ := List.mem_filter.mp hfirst
      refine ⟨⟨first, hfm, hfs, hc⟩, ?_⟩
      -- Any other one that builds on it is the first or one of the rest.
      intro x hx hs
      have hm : x ∈ held.filter (sitsOn cur) := List.mem_filter.mpr ⟨hx, hs⟩
      rw [hf] at hm
      cases List.mem_cons.mp hm with
      | inl e => rw [e]; exact hc
      | inr r =>
        have := List.all_eq_true.mp ha x r
        simp at this
        rw [this]; exact hc
    · simp [ha] at h

/-- Two contents stand on a block exactly when two merged documents with different
contents build on it. -/
theorem kids_many (held : List Held) (cur : Option Nat) (h : kids held cur = .many) :
    ∃ x, x ∈ held ∧ ∃ y, y ∈ held ∧ sitsOn cur x = true ∧ sitsOn cur y = true
      ∧ x.content ≠ y.content := by
  -- Open the definition: the documents found, first and rest.
  unfold kids at h
  cases hf : held.filter (sitsOn cur) with
  | nil => rw [hf] at h; cases h
  | cons first rest =>
    rw [hf] at h
    simp only at h
    -- One of the rest has another content than the first.
    by_cases ha : rest.all (fun h => h.content == first.content) = true
    · simp [ha] at h
    · have hex : ∃ y, y ∈ rest ∧ ¬ y.content = first.content := by
        simpa [List.all_eq_true] using ha
      have ⟨y, hy, hne⟩ := hex
      -- Both are merged and build on the block.
      have hfirst : first ∈ held.filter (sitsOn cur) := by rw [hf]; exact List.mem_cons_self first rest
      have hsecond : y ∈ held.filter (sitsOn cur) := by rw [hf]; exact List.mem_cons_of_mem first hy
      have ⟨hfm, hfs⟩ := List.mem_filter.mp hfirst
      have ⟨hym, hys⟩ := List.mem_filter.mp hsecond
      exact ⟨first, hfm, y, hym, hfs, hys, fun e => hne e.symm⟩

/-- Two merged documents with different contents on one block make two heads. -/
theorem kids_many_of (held : List Held) (cur : Option Nat) (x y : Held) (hx : x ∈ held)
    (hy : y ∈ held) (sx : sitsOn cur x = true) (sy : sitsOn cur y = true)
    (hne : x.content ≠ y.content) : kids held cur = .many := by
  -- Look at the answer: "nothing" and "one content" both contradict the two.
  cases hk : kids held cur with
  | none => have := kids_none held cur hk x hx; rw [sx] at this; cases this
  | one content =>
    have ⟨_, all⟩ := kids_one held cur content hk
    exact absurd ((all x hx sx).trans (all y hy sy).symm) hne
  | many => rfl

/-- With more documents merged, one content on a block stays that content or
becomes two heads. It never becomes nothing and never another single content. -/
theorem kids_one_grows (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (cur : Option Nat) (content : Nat) (h : kids held cur = .one content) :
    kids more cur = .one content ∨ kids more cur = .many := by
  -- A witness in the smaller table is in the larger one.
  have ⟨⟨x, hx, sx, cx⟩, _⟩ := kids_one held cur content h
  -- Look at the larger table's answer.
  cases hk : kids more cur with
  | none => have := kids_none more cur hk x (sub x hx); rw [sx] at this; cases this
  | one other =>
    have ⟨_, all⟩ := kids_one more cur other hk
    exact Or.inl (by rw [← all x (sub x hx) sx, cx])
  | many => exact Or.inr rfl

/-- With more documents merged, two heads stay two heads. -/
theorem kids_many_grows (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (cur : Option Nat) (h : kids held cur = .many) : kids more cur = .many := by
  -- The two witnesses are in the larger table too.
  have ⟨x, hx, y, hy, sx, sy, hne⟩ := kids_many held cur h
  exact kids_many_of more cur x y (sub x hx) (sub y hy) sx sy hne


/-- Whether some entry of a list passes a test depends only on which entries the
list has, not on their order or number. -/
theorem any_same_members {α : Type} (l l' : List α) (p : α → Bool)
    (same : ∀ x, x ∈ l ↔ x ∈ l') : l.any p = l'.any p := by
  -- Two truth values are equal when each makes the other true.
  apply Bool.eq_iff_iff.mpr
  simp only [List.any_eq_true]
  -- A witness in one list is in the other.
  constructor
  · intro ⟨x, hx, px⟩; exact ⟨x, (same x).mp hx, px⟩
  · intro ⟨x, hx, px⟩; exact ⟨x, (same x).mpr hx, px⟩

/-- What stands on a block depends only on which rows there are. -/
theorem kids_same_members (held held' : List Held) (same : ∀ x, x ∈ held ↔ x ∈ held')
    (cur : Option Nat) : kids held cur = kids held' cur := by
  -- Look at the first table's answer and carry its witnesses over.
  cases hk : kids held cur with
  | none =>
    -- Nothing builds on it there; so nothing does here.
    have no := kids_none held cur hk
    cases hk' : kids held' cur with
    | none => rfl
    | one content =>
      have ⟨⟨x, hx, sx, _⟩, _⟩ := kids_one held' cur content hk'
      have := no x ((same x).mpr hx); rw [sx] at this; cases this
    | many =>
      have ⟨x, hx, _, _, sx, _, _⟩ := kids_many held' cur hk'
      have := no x ((same x).mpr hx); rw [sx] at this; cases this
  | one content =>
    -- One content there: the same one here, or two heads here; two would be two there.
    cases kids_one_grows held held' (fun x hx => (same x).mp hx) cur content hk with
    | inl one => exact one.symm
    | inr many =>
      have back := kids_many_grows held' held (fun x hx => (same x).mpr hx) cur many
      rw [hk] at back; cases back
  | many => exact (kids_many_grows held held' (fun x hx => (same x).mp hx) cur hk).symm

/-- Every way one step of the look can go, with what made it go so. -/
theorem readUpTo_step (held : List Held) (limit : Nat) (reading : Bool) (cur : Option Nat) :
    (kids held cur = .none ∧ readUpTo held (limit + 1) reading cur = ⟨[], .complete⟩)
      ∨ (kids held cur = .many ∧ readUpTo held (limit + 1) reading cur = ⟨[], .halted⟩)
      ∨ (∃ content, kids held cur = .one content ∧ brokenOn held cur content = true
          ∧ readUpTo held (limit + 1) reading cur = ⟨[], .halted⟩)
      ∨ (∃ content, kids held cur = .one content ∧ brokenOn held cur content = false
          ∧ reading = true ∧ acceptedOn held cur content = true
          ∧ readUpTo held (limit + 1) reading cur
            = ⟨content :: (readUpTo held limit true (some content)).chain,
                (readUpTo held limit true (some content)).state⟩)
      ∨ (∃ content, kids held cur = .one content ∧ brokenOn held cur content = false
          ∧ (reading = false ∨ acceptedOn held cur content = false)
          ∧ readUpTo held (limit + 1) reading cur
            = ⟨[], (readUpTo held limit false (some content)).state⟩) := by
  -- Open one step and take its tests one at a time.
  cases hk : kids held cur with
  | none => simp [readUpTo, hk]
  | many => simp [readUpTo, hk]
  | one content =>
    -- One content: does it break a rule?
    cases hb : brokenOn held cur content with
    -- Yes: the third way.
    | true => exact Or.inr (Or.inr (Or.inl ⟨content, rfl, hb, by simp [readUpTo, hk, hb]⟩))
    | false =>
      -- No: is the reader still reading, and is it accepted?
      cases reading with
      | false =>
        exact Or.inr (Or.inr (Or.inr (Or.inr
          ⟨content, rfl, hb, Or.inl rfl, by simp [readUpTo, hk, hb]⟩)))
      | true =>
        cases ha : acceptedOn held cur content with
        | false =>
          exact Or.inr (Or.inr (Or.inr (Or.inr
            ⟨content, rfl, hb, Or.inr ha, by simp [readUpTo, hk, hb, ha]⟩)))
        | true =>
          exact Or.inr (Or.inr (Or.inr (Or.inl
            ⟨content, rfl, hb, rfl, ha, by simp [readUpTo, hk, hb, ha]⟩)))

/-- How the look ends does not depend on whether the reader is still reading: a
halt above an unaccepted block is the same halt. -/
theorem state_ignores_reading (held : List Held) :
    ∀ (limit : Nat) (reading reading' : Bool) (cur : Option Nat),
      (readUpTo held limit reading cur).state = (readUpTo held limit reading' cur).state := by
  intro limit
  induction limit with
  -- No steps: both stop the same way.
  | zero => intro reading reading' cur; rfl
  | succ limit ih =>
    intro reading reading' cur
    -- Whichever branch each side takes, it goes on from the same content.
    cases hk : kids held cur with
    | none => simp [readUpTo, hk]
    | many => simp [readUpTo, hk]
    | one content =>
      have same := ih true false (some content)
      cases hb : brokenOn held cur content <;> cases reading <;> cases reading' <;>
        cases ha : acceptedOn held cur content <;> simp [readUpTo, hk, hb, ha, same]

/-- A reader that has stopped reading reads nothing more. -/
theorem looking_reads_nothing (held : List Held) (limit : Nat) (cur : Option Nat) :
    (readUpTo held limit false cur).chain = [] := by
  -- Every branch of one step, when not reading, gives an empty chain.
  cases limit with
  | zero => rfl
  | succ limit =>
    cases hk : kids held cur with
    | none => simp [readUpTo, hk]
    | many => simp [readUpTo, hk]
    | one content => cases hb : brokenOn held cur content <;> simp [readUpTo, hk, hb]

/-- A chain of contents is LINKED from `cur`: its first content is the ONLY content
that stands on `cur`, is an accepted block there with no evidence of a broken rule,
and the rest is linked from it. So there is no gap, no block from another branch
and no rule-breaking block. -/
def Linked (held : List Held) : Option Nat → List Nat → Prop
  -- An empty chain is linked.
  | _, [] => True
  -- The first content stands alone on `cur`; the rest stands on the first.
  | cur, content :: rest =>
    kids held cur = .one content ∧ acceptedOn held cur content = true
      ∧ brokenOn held cur content = false ∧ Linked held (some content) rest

/-- What is read is linked from the anchor, at every limit. -/
theorem read_is_linked (held : List Held) :
    ∀ (limit : Nat) (cur : Option Nat), Linked held cur (readUpTo held limit true cur).chain := by
  intro limit
  induction limit with
  -- No steps: nothing is read.
  | zero => intro cur; simp [readUpTo, Linked]
  | succ limit ih =>
    intro cur
    -- Take the five ways one step can go; only the fourth reads a block.
    rcases readUpTo_step held limit true cur with ⟨_, e⟩ | ⟨_, e⟩ | ⟨_, _, _, e⟩
      | ⟨content, hk, hb, _, ha, e⟩ | ⟨_, _, _, _, e⟩
    · rw [e]; simp [Linked]
    · rw [e]; simp [Linked]
    · rw [e]; simp [Linked]
    · rw [e]; exact ⟨hk, ha, hb, ih (some content)⟩
    · rw [e]; simp [Linked]

/-- A block can be REACHED from `cur`: it is `cur`, or it is the content of a row
that builds on a block reached from `cur`. -/
inductive Reach (held : List Held) : Option Nat → Option Nat → Prop where
  -- The block itself.
  | here (cur : Option Nat) : Reach held cur cur
  -- One step up through a row, then on.
  | up (cur : Option Nat) (x : Held) (spot : Option Nat) : x ∈ held → sitsOn cur x = true →
    Reach held (some x.content) spot → Reach held cur spot

/-- A halt has a cause in contents, above the anchor. If the look ends halted, some
block reached from the anchor has two rows with DIFFERENT contents standing on it,
or a row marked broken standing on it. Two addresses of one content are one row and
never a cause. -/
theorem halt_has_a_cause (held : List Held) :
    ∀ (limit : Nat) (reading : Bool) (cur : Option Nat),
      (readUpTo held limit reading cur).state = .halted →
      ∃ spot, Reach held cur spot
        ∧ ((∃ x, x ∈ held ∧ ∃ y, y ∈ held ∧ sitsOn spot x = true ∧ sitsOn spot y = true
              ∧ x.content ≠ y.content)
          ∨ (∃ x, x ∈ held ∧ sitsOn spot x = true ∧ x.broken = true)) := by
  intro limit
  induction limit with
  -- No steps: the look did not halt.
  | zero => intro reading cur h; simp [readUpTo] at h
  | succ limit ih =>
    intro reading cur h
    -- Take the five ways one step can go.
    rcases readUpTo_step held limit reading cur with ⟨_, e⟩ | ⟨hk, _⟩ | ⟨content, _, hb, _⟩
      | ⟨content, hk, _, _, _, e⟩ | ⟨content, hk, _, _, e⟩
    -- Nothing stands here: not a halt.
    · rw [e] at h; cases h
    -- Two contents stand here.
    · exact ⟨cur, Reach.here cur, Or.inl (kids_many held cur hk)⟩
    -- A broken row stands here.
    · have ⟨x, hx, px⟩ := List.any_eq_true.mp hb
      simp only [Bool.and_eq_true] at px
      exact ⟨cur, Reach.here cur, Or.inr ⟨x, hx, px.1.1, px.2⟩⟩
    -- The look went on from the one content: the cause is above it.
    · rw [e] at h
      have ⟨spot, reach, cause⟩ := ih true (some content) h
      have ⟨⟨x, hx, sx, cx⟩, _⟩ := kids_one held cur content hk
      exact ⟨spot, Reach.up cur x spot hx sx (by rw [cx]; exact reach), cause⟩
    · rw [e] at h
      have ⟨spot, reach, cause⟩ := ih false (some content) h
      have ⟨⟨x, hx, sx, cx⟩, _⟩ := kids_one held cur content hk
      exact ⟨spot, Reach.up cur x spot hx sx (by rw [cx]; exact reach), cause⟩

/-- A halt is authenticated. If a reader is halted, there is a document it merged,
with a row standing on a block reached from its anchor, and that document carries
the quorum weight of a committee that an accepted block of the reader gives (or of
the root's committee, if it names no block): never only of a committee it claims. -/
theorem halt_is_authenticated (log : Nat) (root : Rule) (accepted : List Accepted)
    (docs : List Document) (anchor : Option Nat)
    (h : (read (heldRows log root accepted docs) anchor).state = .halted) :
    ∃ doc, doc ∈ docs ∧ (judge log root accepted doc).merges = true
      ∧ (∃ x spot, x ∈ rowsOf (judge log root accepted doc) doc
          ∧ Reach (heldRows log root accepted docs) anchor spot ∧ sitsOn spot x = true)
      ∧ (inputs doc = [] → checkpointCertified root.committee doc.signers = true)
      ∧ ∀ content, content ∈ inputs doc → ∃ entry, entryFor accepted content = some entry
          ∧ checkpointCertified (epochStart root (some entry)).2.committee doc.signers = true := by
  -- The halt has a cause: a row standing on a block reached from the anchor.
  have ⟨spot, reach, cause⟩ := halt_has_a_cause _ _ true anchor h
  have ⟨x, hx, sx⟩ : ∃ x, x ∈ heldRows log root accepted docs ∧ sitsOn spot x = true := by
    rcases cause with ⟨x, hx, _, _, sx, _, _⟩ | ⟨x, hx, sx, _⟩
    · exact ⟨x, hx, sx⟩
    · exact ⟨x, hx, sx⟩
  -- That row comes from a merged document, and a merged document is authenticated.
  have ⟨doc, hd, hm, hr⟩ := row_comes_from_merged log root accepted docs x hx
  have quorum := merged_carries_accepted_quorum log root accepted doc hm
  exact ⟨doc, hd, hm, ⟨x, spot, hr, reach, sx⟩, quorum.1, quorum.2⟩

/-- A mark found in a smaller table is found in a larger one. -/
theorem acceptedOn_grows (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (cur : Option Nat) (content : Nat) (h : acceptedOn held cur content = true) :
    acceptedOn more cur content = true := by
  -- The witness row is in the larger table too.
  have ⟨x, hx, px⟩ := List.any_eq_true.mp h
  exact List.any_eq_true.mpr ⟨x, sub x hx, px⟩

/-- Evidence of a broken rule found in a smaller table is found in a larger one. -/
theorem brokenOn_grows (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (cur : Option Nat) (content : Nat) (h : brokenOn held cur content = true) :
    brokenOn more cur content = true := by
  -- The witness row is in the larger table too.
  have ⟨x, hx, px⟩ := List.any_eq_true.mp h
  exact List.any_eq_true.mpr ⟨x, sub x hx, px⟩

/-- A halt never ends. If a reader is halted, then with more rows, looking at least
as far and reading or not, it is halted. -/
theorem halt_is_monotone (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more) :
    ∀ (limit limit' : Nat) (reading reading' : Bool) (cur : Option Nat), limit ≤ limit' →
      (readUpTo held limit reading cur).state = .halted →
      (readUpTo more limit' reading' cur).state = .halted := by
  intro limit
  induction limit with
  -- No steps: the look did not halt.
  | zero => intro limit' reading reading' cur _ h; simp [readUpTo] at h
  | succ limit ih =>
    intro limit' reading reading' cur le h
    -- The larger look has at least one step too.
    cases limit' with
    | zero => omega
    | succ limit' =>
      -- When the smaller look goes on from one content, the larger one halts here
      -- or goes on from the same content and halts above.
      have onward : ∀ content, kids held cur = .one content →
          (∀ flag, (readUpTo more limit' flag (some content)).state = .halted) →
          (readUpTo more (limit' + 1) reading' cur).state = .halted := by
        intro content hk above
        cases kids_one_grows held more sub cur content hk with
        | inr many => simp [readUpTo, many]
        | inl one =>
          cases hb : brokenOn more cur content <;> cases reading' <;>
            cases ha : acceptedOn more cur content <;>
            simp [readUpTo, one, hb, ha, above true, above false]
      -- Take the five ways the smaller step can go.
      rcases readUpTo_step held limit reading cur with ⟨_, e⟩ | ⟨hk, _⟩ | ⟨content, hk, hb, _⟩
        | ⟨content, hk, _, _, _, e⟩ | ⟨content, hk, _, _, e⟩
      -- Nothing stands here: not a halt.
      · rw [e] at h; cases h
      -- Two contents: still two.
      · simp [readUpTo, kids_many_grows held more sub cur hk]
      -- A broken row: still there, unless there are two contents now.
      · cases kids_one_grows held more sub cur content hk with
        | inr many => simp [readUpTo, many]
        | inl one => simp [readUpTo, one, brokenOn_grows held more sub cur content hb]
      -- The look went on: the halt is above.
      · rw [e] at h
        exact onward content hk fun flag => ih limit' true flag (some content) (by omega) h
      · rw [e] at h
        exact onward content hk fun flag => ih limit' false flag (some content) (by omega) h

/-- A read is never rewritten while the log is not halted. What a reader with fewer
rows reads is the beginning of what a reader with more rows reads, as long as the
second is not halted. -/
theorem read_never_rewrites (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more) :
    ∀ (limit limit' : Nat) (cur : Option Nat), limit ≤ limit' →
      (readUpTo more limit' true cur).state ≠ .halted →
      (readUpTo held limit true cur).chain <+: (readUpTo more limit' true cur).chain := by
  intro limit
  induction limit with
  -- No steps: nothing read is the beginning of anything.
  | zero => intro limit' cur _ _; simp [readUpTo]
  | succ limit ih =>
    intro limit' cur le open_
    cases limit' with
    | zero => omega
    | succ limit' =>
      -- Take the five ways the smaller step can go; only the fourth reads a block.
      rcases readUpTo_step held limit true cur with ⟨_, e⟩ | ⟨_, e⟩ | ⟨_, _, _, e⟩
        | ⟨content, hk, _, _, ha, e⟩ | ⟨_, _, _, _, e⟩
      · rw [e]; exact List.nil_prefix
      · rw [e]; exact List.nil_prefix
      · rw [e]; exact List.nil_prefix
      · -- The larger table has the same one content here, or it would be halted.
        cases kids_one_grows held more sub cur content hk with
        | inr many => exact absurd (by simp [readUpTo, many]) open_
        | inl one =>
          cases hb : brokenOn more cur content with
          | true => exact absurd (by simp [readUpTo, one, hb]) open_
          | false =>
            -- It is accepted there too, so both read it and go on.
            have ha' := acceptedOn_grows held more sub cur content ha
            have em : readUpTo more (limit' + 1) true cur
                = ⟨content :: (readUpTo more limit' true (some content)).chain,
                    (readUpTo more limit' true (some content)).state⟩ := by
              simp [readUpTo, one, hb, ha']
            rw [em] at open_
            rw [e, em]
            exact List.cons_prefix_cons.mpr
              ⟨rfl, ih limit' (some content) (by omega) open_⟩
      · rw [e]; exact List.nil_prefix

/-- Looking further changes nothing once the look has ended: an answer that is not
"more" is the same at every larger limit. -/
theorem readUpTo_enough (held : List Held) :
    ∀ (limit limit' : Nat) (reading : Bool) (cur : Option Nat), limit ≤ limit' →
      (readUpTo held limit reading cur).state ≠ .more →
      readUpTo held limit' reading cur = readUpTo held limit reading cur := by
  intro limit
  induction limit with
  -- No steps: the answer was "more".
  | zero => intro limit' reading cur _ h; simp [readUpTo] at h
  | succ limit ih =>
    intro limit' reading cur le h
    cases limit' with
    | zero => omega
    | succ limit' =>
      -- Take the five ways the step can go; where it goes on, the rest is the same.
      rcases readUpTo_step held limit reading cur with ⟨hk, _⟩ | ⟨hk, _⟩ | ⟨content, hk, hb, _⟩
        | ⟨content, hk, hb, hr, ha, e⟩ | ⟨content, hk, hb, hw, e⟩
      · simp [readUpTo, hk]
      · simp [readUpTo, hk]
      · simp [readUpTo, hk, hb]
      · rw [e] at h
        have same := ih limit' true (some content) (by omega) h
        simp [readUpTo, hk, hb, hr, ha, same]
      · rw [e] at h
        have same := ih limit' false (some content) (by omega) h
        cases hw with
        | inl off => simp [readUpTo, hk, hb, off, same]
        | inr unaccepted => simp [readUpTo, hk, hb, unaccepted, same]

/-- The rest of a read is the read from a block in it. If the chain read from `cur`
passes through `content`, the part after it is what a look from `content` reads at
some limit no larger, and it ends the same way. -/
theorem readUpTo_rest (held : List Held) :
    ∀ (limit : Nat) (cur : Option Nat) (before : List Nat) (content : Nat) (rest : List Nat),
      (readUpTo held limit true cur).chain = before ++ content :: rest →
      ∃ fuel, fuel ≤ limit ∧ (readUpTo held fuel true (some content)).chain = rest
        ∧ (readUpTo held fuel true (some content)).state = (readUpTo held limit true cur).state := by
  intro limit
  induction limit with
  -- No steps: nothing was read.
  | zero => intro cur before content rest h; simp [readUpTo] at h
  | succ limit ih =>
    intro cur before content rest h
    -- Take the five ways one step can go; only the fourth reads a block.
    rcases readUpTo_step held limit true cur with ⟨_, e⟩ | ⟨_, e⟩ | ⟨_, _, _, e⟩
      | ⟨first, _, _, _, _, e⟩ | ⟨_, _, _, _, e⟩
    · rw [e] at h; simp at h
    · rw [e] at h; simp at h
    · rw [e] at h; simp at h
    · rw [e] at h ⊢
      -- Is `content` the first block read, or a later one?
      cases before with
      | nil =>
        simp only [List.nil_append, List.cons.injEq] at h
        exact ⟨limit, by omega, by rw [← h.1]; exact h.2, by rw [← h.1]⟩
      | cons head tail =>
        simp only [List.cons_append, List.cons.injEq] at h
        have ⟨fuel, le, chain, state⟩ := ih (some first) tail content rest h.2
        exact ⟨fuel, by omega, chain, state⟩
    · rw [e] at h; simp at h

/-- The look does not depend on the order or the number of copies of the rows. -/
theorem readUpTo_same_members (held held' : List Held) (same : ∀ x, x ∈ held ↔ x ∈ held') :
    ∀ (limit : Nat) (reading : Bool) (cur : Option Nat),
      readUpTo held limit reading cur = readUpTo held' limit reading cur := by
  -- What stands on a block, and the two marks, depend only on which rows there are.
  have hk : ∀ cur, kids held cur = kids held' cur := kids_same_members held held' same
  have ha : ∀ cur content, acceptedOn held cur content = acceptedOn held' cur content :=
    fun cur content => any_same_members held held' _ same
  have hb : ∀ cur content, brokenOn held cur content = brokenOn held' cur content :=
    fun cur content => any_same_members held held' _ same
  intro limit
  induction limit with
  -- No steps: the same stop.
  | zero => intro reading cur; rfl
  -- One step reads the same things, and the rest is the same.
  | succ limit ih => intro reading cur; simp [readUpTo, hk, ha, hb, ih]

/-- A row that stands on nothing reached from `cur` changes nothing in the look
from `cur`. -/
theorem readUpTo_ignores_unattached (held : List Held) (x : Held) :
    ∀ (limit : Nat) (reading : Bool) (cur : Option Nat),
      (∀ spot, Reach held cur spot → sitsOn spot x = false) →
      readUpTo (x :: held) limit reading cur = readUpTo held limit reading cur := by
  intro limit
  induction limit with
  -- No steps: the same stop.
  | zero => intro reading cur _; rfl
  | succ limit ih =>
    intro reading cur away
    -- The row does not stand on `cur`, so it is not counted there.
    have off := away cur (Reach.here cur)
    have hk : kids (x :: held) cur = kids held cur := by simp [kids, List.filter_cons, off]
    have ha : ∀ content, acceptedOn (x :: held) cur content = acceptedOn held cur content := by
      intro content; simp [acceptedOn, off]
    have hb : ∀ content, brokenOn (x :: held) cur content = brokenOn held cur content := by
      intro content; simp [brokenOn, off]
    -- Where the look goes on, it goes on from a block reached from `cur`.
    cases hone : kids held cur with
    | none => simp [readUpTo, hk, hone]
    | many => simp [readUpTo, hk, hone]
    | one content =>
      have ⟨⟨y, hy, sy, cy⟩, _⟩ := kids_one held cur content hone
      have above : ∀ flag, readUpTo (x :: held) limit flag (some content)
          = readUpTo held limit flag (some content) := by
        intro flag
        apply ih
        intro spot reach
        exact away spot (Reach.up cur y spot hy sy (by rw [cy]; exact reach))
      simp [readUpTo, hk, hone, ha, hb, above]

/-- The read goes by content, not by order of arrival: two tables that are
rearrangements of one another give the same read from every anchor. Rows carry no
address, so this is also "two addresses, one block". -/
theorem read_perm (held held' : List Held) (p : held.Perm held') (anchor : Option Nat) :
    read held anchor = read held' anchor := by
  -- The same number of rows gives the same limit, and the same rows the same look.
  unfold read
  rw [p.length_eq]
  exact readUpTo_same_members held held' (fun x => p.mem_iff) _ true anchor

/-- A halt never ends, for the read itself: with more rows a halted reader is
halted. -/
theorem read_halt_is_monotone (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (len : held.length ≤ more.length) (anchor : Option Nat)
    (h : (read held anchor).state = .halted) : (read more anchor).state = .halted :=
  -- The larger table is looked at least as far.
  halt_is_monotone held more sub _ _ true true anchor (by omega) h

/-- Agreement. Take two readers with the same anchor whose rows are both among the
rows of a third table (what both together merged). If a reader with that table is
not halted, each of the two reads a beginning of what it reads, so one of the two
reads a beginning of what the other reads: they never read different blocks at one
place. -/
theorem readers_agree (one other both : List Held) (anchor : Option Nat)
    (sub : ∀ x, x ∈ one → x ∈ both) (sub' : ∀ x, x ∈ other → x ∈ both)
    (len : one.length ≤ both.length) (len' : other.length ≤ both.length)
    (open_ : (read both anchor).state ≠ .halted) :
    (read one anchor).chain <+: (read both anchor).chain
      ∧ (read other anchor).chain <+: (read both anchor).chain
      ∧ ((read one anchor).chain <+: (read other anchor).chain
        ∨ (read other anchor).chain <+: (read one anchor).chain) := by
  -- Each reads a beginning of the joint read.
  have first := read_never_rewrites one both sub (one.length + 1) (both.length + 1) anchor
    (by omega) open_
  have second := read_never_rewrites other both sub' (other.length + 1) (both.length + 1) anchor
    (by omega) open_
  -- Two beginnings of one list: one is a beginning of the other.
  exact ⟨first, second, List.prefix_or_prefix_of_prefix first second⟩

/-- A reader anchored higher reads the rest. If a read that ended (it was not cut at
the limit) passes through `content`, a reader of the same table anchored at
`content` reads exactly the part after it, and ends the same way. -/
theorem anchored_higher_reads_the_rest (held : List Held) (anchor : Option Nat)
    (before : List Nat) (content : Nat) (rest : List Nat)
    (h : (read held anchor).chain = before ++ content :: rest)
    (ended : (read held anchor).state ≠ .more) :
    (read held (some content)).chain = rest
      ∧ (read held (some content)).state = (read held anchor).state := by
  -- The rest is a look from `content` at some limit no larger.
  have ⟨fuel, le, chain, state⟩ := readUpTo_rest held _ anchor before content rest h
  -- That look ended, so looking further gives the same.
  have same := readUpTo_enough held fuel (held.length + 1) true (some content) le
    (by rw [state]; exact ended)
  unfold read at *
  rw [same]
  exact ⟨chain, state⟩

/-- A row that stands on nothing reached from the anchor changes nothing: a document
merged on another branch, under the anchor or beside it, is not read and halts
nobody above. (The read must have ended, so that one more row does not only move
the limit.) -/
theorem read_ignores_unattached (held : List Held) (x : Held) (anchor : Option Nat)
    (away : ∀ spot, Reach held anchor spot → sitsOn spot x = false)
    (ended : (read held anchor).state ≠ .more) : read (x :: held) anchor = read held anchor := by
  unfold read at *
  -- The extra row is not looked at.
  rw [readUpTo_ignores_unattached held x _ true anchor away]
  -- And one more step of limit changes nothing once the look has ended.
  exact readUpTo_enough held (held.length + 1) ((x :: held).length + 1) true anchor
    (by simp) ended

/-! ## At and under the anchor -/

/-- Is there an accepted block with this content among the rows? -/
def acceptedAt (held : List Held) (content : Nat) : Bool :=
  -- Some accepted row has that content.
  held.any fun h => h.accepted && h.content == content

/-- The parent the accepted block with this content names, read from the rows by
content: every accepted row with that content must name the same single head. None
when there is no such row, when the block sits on the root, or (impossible with
digests that do not collide) when two rows of one content disagree. -/
def parentAt (held : List Held) (content : Nat) : Option Nat :=
  match (held.filter fun h => h.accepted && h.content == content).map fun h => h.heads with
  -- No accepted row for it.
  | [] => none
  | first :: rest =>
    -- All rows must name the same heads, and exactly one of them.
    if rest.all (fun heads => heads == first) then
      match first with
      | [parent] => some parent
      | _ => none
    else none

/-- The accepted blocks under `content`, highest first, as far as the node still
holds them: follow the parent's digest while there is an accepted block for it. The
links are checked by digest; no signature is asked again. -/
def under (held : List Held) : Nat → Nat → List Nat
  -- No steps left.
  | 0, _ => []
  | fuel + 1, content =>
    match parentAt held content with
    -- On the root, or the parent is not named.
    | none => []
    | some parent =>
      -- The parent is still held as an accepted block: read it and go down.
      if acceptedAt held parent then parent :: under held fuel parent else []

/-- The anchor and the accepted blocks under it that the node still holds, highest
first. A reader at the root has none. -/
def readBelow (held : List Held) : Option Nat → List Nat
  -- The root: nothing at or under it.
  | none => []
  -- A block: itself if held, then down.
  | some anchor => if acceptedAt held anchor then anchor :: under held held.length anchor else []

/-- The whole of what a reader is told, lowest block first (ReadSet in the model):
the accepted blocks under its anchor that it still holds, the anchor, and the chain
above it. -/
def readAll (held : List Held) (anchor : Option Nat) : List Nat :=
  -- The lower part turned around, then the upper part.
  (readBelow held anchor).reverse ++ (read held anchor).chain

/-- What `parentAt` answers when it names a parent: some accepted row has the
content, and every accepted row with the content names exactly that head. -/
theorem parentAt_some (held : List Held) (content parent : Nat)
    (h : parentAt held content = some parent) :
    (∃ x, x ∈ held ∧ x.accepted = true ∧ x.content = content)
      ∧ ∀ x, x ∈ held → x.accepted = true → x.content = content → x.heads = [parent] := by
  -- Open the definition: the heads of the accepted rows with this content.
  unfold parentAt at h
  -- A list of heads is in it exactly when such a row names it.
  have mem : ∀ x, x ∈ held → x.accepted = true → x.content = content →
      x.heads ∈ (held.filter fun h => h.accepted && h.content == content).map fun h => h.heads := by
    intro x hx ha hc
    exact List.mem_map.mpr ⟨x, List.mem_filter.mpr ⟨hx, by simp [ha, hc]⟩, rfl⟩
  cases hl : (held.filter fun h => h.accepted && h.content == content).map fun h => h.heads with
  | nil => rw [hl] at h; cases h
  | cons first rest =>
    rw [hl] at h mem
    simp only at h
    -- The rest all equal the first, and the first is one head.
    by_cases hall : rest.all (fun heads => heads == first) = true
    · simp only [hall, if_true] at h
      have hfirst : first = [parent] := by
        cases first with
        | nil => cases h
        | cons p more =>
          cases more with
          | nil => simp at h; rw [h]
          | cons q others => cases h
      -- The first comes from a row.
      have from_row : first ∈ (held.filter fun h => h.accepted && h.content == content).map
          fun h => h.heads := by rw [hl]; exact List.mem_cons_self first rest
      have ⟨x, hx, heads⟩ := List.mem_map.mp from_row
      have ⟨hxm, hxp⟩ := List.mem_filter.mp hx
      simp only [Bool.and_eq_true, beq_iff_eq] at hxp
      refine ⟨⟨x, hxm, hxp.1, hxp.2⟩, ?_⟩
      -- Any such row names the first heads or heads equal to them.
      intro y hy ha hc
      cases List.mem_cons.mp (mem y hy ha hc) with
      | inl e => rw [e]; exact hfirst
      | inr r =>
        have := List.all_eq_true.mp hall y.heads r
        simp only [beq_iff_eq] at this
        rw [this]; exact hfirst
    · simp [hall] at h

/-- When some accepted row has the content and all such rows name one head,
`parentAt` names it. -/
theorem parentAt_of (held : List Held) (content parent : Nat)
    (some_row : ∃ x, x ∈ held ∧ x.accepted = true ∧ x.content = content)
    (all : ∀ x, x ∈ held → x.accepted = true → x.content = content → x.heads = [parent]) :
    parentAt held content = some parent := by
  -- Every entry of the list of heads is that one head.
  have each : ∀ heads, heads ∈ (held.filter fun h => h.accepted && h.content == content).map
      (fun h => h.heads) → heads = [parent] := by
    intro heads hm
    have ⟨x, hx, e⟩ := List.mem_map.mp hm
    have ⟨hxm, hxp⟩ := List.mem_filter.mp hx
    simp only [Bool.and_eq_true, beq_iff_eq] at hxp
    rw [← e]; exact all x hxm hxp.1 hxp.2
  -- And the list is not empty.
  have ⟨x, hx, ha, hc⟩ := some_row
  have inhabited : x.heads ∈ (held.filter fun h => h.accepted && h.content == content).map
      fun h => h.heads :=
    List.mem_map.mpr ⟨x, List.mem_filter.mpr ⟨hx, by simp [ha, hc]⟩, rfl⟩
  unfold parentAt
  cases hl : (held.filter fun h => h.accepted && h.content == content).map fun h => h.heads with
  | nil => rw [hl] at inhabited; cases inhabited
  | cons first rest =>
    rw [hl] at each
    -- The first is that head and the rest equal it.
    have hfirst := each first (List.mem_cons_self first rest)
    have hall : rest.all (fun heads => heads == first) = true := by
      apply List.all_eq_true.mpr
      intro heads hm
      simp only [beq_iff_eq]
      rw [each heads (List.mem_cons_of_mem first hm), hfirst]
    -- So the definition takes its first branch and reads the one head.
    subst hfirst
    simp [hall]

/-- The parent read by content depends only on which rows there are. -/
theorem parentAt_same_members (held held' : List Held) (same : ∀ x, x ∈ held ↔ x ∈ held')
    (content : Nat) : parentAt held content = parentAt held' content := by
  -- Carry the witnesses from one table to the other, in either direction.
  have carry : ∀ (a b : List Held), (∀ x, x ∈ a ↔ x ∈ b) → ∀ parent,
      parentAt a content = some parent → parentAt b content = some parent := by
    intro a b ab parent h
    have ⟨⟨x, hx, ha, hc⟩, all⟩ := parentAt_some a content parent h
    exact parentAt_of b content parent ⟨x, (ab x).mp hx, ha, hc⟩
      (fun y hy => all y ((ab y).mpr hy))
  cases h : parentAt held content with
  | some parent => exact (carry held held' same parent h).symm
  | none =>
    cases h' : parentAt held' content with
    | none => rfl
    | some parent =>
      have := carry held' held (fun x => (same x).symm) parent h'
      rw [h] at this; cases this

/-- The walk under a block depends only on which rows there are. -/
theorem under_same_members (held held' : List Held) (same : ∀ x, x ∈ held ↔ x ∈ held') :
    ∀ (fuel content : Nat), under held fuel content = under held' fuel content := by
  -- The parent and the accepted mark depend only on which rows there are.
  have hp : ∀ content, parentAt held content = parentAt held' content :=
    parentAt_same_members held held' same
  have ha : ∀ content, acceptedAt held content = acceptedAt held' content :=
    fun content => any_same_members held held' _ same
  intro fuel
  induction fuel with
  | zero => intro content; rfl
  | succ fuel ih => intro content; simp [under, hp, ha, ih]

/-- What is read at and under the anchor goes by content too: rearranging the rows
changes nothing. -/
theorem readBelow_perm (held held' : List Held) (p : held.Perm held') (anchor : Option Nat) :
    readBelow held anchor = readBelow held' anchor := by
  -- The accepted mark, the walk and its limit are the same.
  have ha : ∀ content, acceptedAt held content = acceptedAt held' content :=
    fun content => any_same_members held held' _ (fun x => p.mem_iff)
  cases anchor with
  | none => rfl
  | some anchor =>
    simp [readBelow, ha, p.length_eq, under_same_members held held' (fun x => p.mem_iff)]

/-- Permutation invariance of the whole read: the documents a node merged, in
whatever order, give the same blocks, lowest first, and the same ending. -/
theorem readAll_perm (held held' : List Held) (p : held.Perm held') (anchor : Option Nat) :
    readAll held anchor = readAll held' anchor
      ∧ (read held anchor).state = (read held' anchor).state := by
  -- Both parts are the same.
  simp [readAll, read_perm held held' p anchor, readBelow_perm held held' p anchor]

/-- One block per content: accepted rows with one content name the same heads. With
digests that do not collide this always holds, because the digest commits to the
heads. -/
def OneBlockPerContent (held : List Held) : Prop :=
  -- Any two accepted rows of one content have the same heads.
  ∀ x y, x ∈ held → y ∈ held → x.accepted = true → y.accepted = true →
    x.content = y.content → x.heads = y.heads

/-- Blocks at and under the anchor never leave a read. With more rows, and one
block per content, the walk under a block goes at least as far, through the same
blocks. -/
theorem under_grows (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (one : OneBlockPerContent more) :
    ∀ (fuel fuel' content : Nat), fuel ≤ fuel' →
      under held fuel content <+: under more fuel' content := by
  intro fuel
  induction fuel with
  -- No steps: nothing read is the beginning of anything.
  | zero => intro fuel' content _; simp [under]
  | succ fuel ih =>
    intro fuel' content le
    cases fuel' with
    | zero => omega
    | succ fuel' =>
      -- Does the smaller table name a parent?
      cases hp : parentAt held content with
      | none => simp [under, hp]
      | some parent =>
        -- Then the larger one names the same parent.
        have ⟨⟨x, hx, ha, hc⟩, all⟩ := parentAt_some held content parent hp
        have hp' : parentAt more content = some parent :=
          parentAt_of more content parent ⟨x, sub x hx, ha, hc⟩ (fun y hy hay hcy => by
            rw [one y x hy (sub x hx) hay ha (by rw [hcy, hc])]; exact all x hx ha hc)
        -- Is the parent still held in the smaller table?
        cases hacc : acceptedAt held parent with
        | false => simp [under, hp, hacc]
        | true =>
          have hacc' : acceptedAt more parent = true := by
            have ⟨y, hy, py⟩ := List.any_eq_true.mp hacc
            exact List.any_eq_true.mpr ⟨y, sub y hy, py⟩
          simp only [under, hp, hp', hacc, hacc', if_true]
          exact List.cons_prefix_cons.mpr ⟨rfl, ih fuel' parent (by omega)⟩

/-- Blocks at and under the anchor never leave a read: what a reader reads at and
under its anchor is, with more rows, still the top of what it reads there. -/
theorem below_never_leaves (held more : List Held) (sub : ∀ x, x ∈ held → x ∈ more)
    (len : held.length ≤ more.length) (one : OneBlockPerContent more) (anchor : Option Nat) :
    readBelow held anchor <+: readBelow more anchor := by
  cases anchor with
  -- At the root there is nothing under the anchor.
  | none => simp [readBelow]
  | some anchor =>
    -- Is the anchor's block held in the smaller table?
    cases hacc : acceptedAt held anchor with
    | false => simp [readBelow, hacc]
    | true =>
      have hacc' : acceptedAt more anchor = true := by
        have ⟨y, hy, py⟩ := List.any_eq_true.mp hacc
        exact List.any_eq_true.mpr ⟨y, sub y hy, py⟩
      simp only [readBelow, hacc, hacc', if_true]
      exact List.cons_prefix_cons.mpr
        ⟨rfl, under_grows held more sub one held.length more.length anchor len⟩

/-! ## Pinning an anchor -/

/-- Is the one content on `cur` an accepted block that ended its epoch? -/
def terminalOn (held : List Held) (cur : Option Nat) (content : Nat) : Bool :=
  -- Some accepted terminal row for that content builds on `cur`.
  held.any fun h => sitsOn cur h && h.content == content && h.accepted && h.terminal

/-- Is the one content on `cur` an accepted block that names `start` as the start of
its epoch? -/
def namesOn (held : List Held) (cur : Option Nat) (content : Nat) (start : Nat) : Bool :=
  -- Some accepted row for that content builds on `cur` and names that start.
  held.any fun h => sitsOn cur h && h.content == content && h.accepted
    && decide (h.base = some start)

/-- Is `target` a block of this chain (read from `cur`) that may be pinned: an
accepted block that ended its epoch, with the next block of the chain an accepted
block that names it as its epoch start? -/
def pinnable (held : List Held) : Option Nat → List Nat → Nat → Bool
  -- Two blocks in a row: the first is the target, terminal, and the second names
  -- it; or look further up.
  | cur, x :: y :: rest, target =>
    (x == target && terminalOn held cur x && namesOn held (some x) y target)
      || pinnable held (some x) (y :: rest) target
  -- Fewer than two blocks left: the tip is never pinned.
  | _, _, _ => false

/-- Is `target` a terminal block of this chain that is not its last block? -/
def buriedTerminal (held : List Held) : Option Nat → List Nat → Nat → Bool
  -- Two blocks in a row: the first is the target and terminal; or look further up.
  | cur, x :: y :: rest, target =>
    (x == target && terminalOn held cur x) || buriedTerminal held (some x) (y :: rest) target
  -- Fewer than two blocks left.
  | _, _, _ => false

/-- The decision the code makes (Pinnable in the model): may a reader pin block
`target` as its new anchor? Only when its read ended and is not halted, `target` is
a terminal block in the read above the present anchor, and the accepted block
right above it names `target` as its epoch start: the next committee has built on
it. Reading never moves the anchor; the owner does, with this as the guard. -/
def mayPin (held : List Held) (anchor : Option Nat) (target : Nat) : Bool :=
  -- A read that ended, and a block buried in it under the next committee.
  (read held anchor).state == .complete && pinnable held anchor (read held anchor).chain target

/-- The block the owner pins when it advances: the highest block that may be pinned,
if any. -/
def pinTarget (held : List Held) (anchor : Option Nat) : Option Nat :=
  -- The last block of the read, in chain order, that may be pinned.
  ((read held anchor).chain.filter fun content => mayPin held anchor content).getLast?

/-- A halted reader, and one whose read was cut at the limit, pins nothing. -/
theorem unfinished_read_pins_nothing (held : List Held) (anchor : Option Nat) (target : Nat)
    (h : (read held anchor).state ≠ .complete) : mayPin held anchor target = false := by
  -- The first half of the decision fails.
  simp [mayPin, h]

/-- A block that may be pinned is buried: it is in the chain, it ended its epoch,
and the next block of the chain names it as its epoch start. So it is never the tip
and never in the epoch the reader is still following. Nothing is assumed about the
rows. -/
theorem pinnable_is_buried (held : List Held) :
    ∀ (chain : List Nat) (cur : Option Nat) (target : Nat), pinnable held cur chain target = true →
      ∃ before under_ next rest, chain = before ++ target :: next :: rest
        ∧ terminalOn held under_ target = true ∧ namesOn held (some target) next target = true := by
  intro chain
  induction chain with
  -- An empty chain pins nothing.
  | nil => intro cur target h; simp [pinnable] at h
  | cons x tail ih =>
    intro cur target h
    cases tail with
    -- One block: the tip is never pinned.
    | nil => simp [pinnable] at h
    | cons y rest =>
      simp only [pinnable, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
      cases h with
      -- The first block is the target.
      | inl here =>
        have same := here.1.1
        subst same
        exact ⟨[], cur, y, rest, rfl, here.1.2, here.2⟩
      -- The target is further up.
      | inr later =>
        have ⟨before, under_, next, rest', e, ht, hn⟩ := ih (some x) target later
        exact ⟨x :: before, under_, next, rest', by rw [e]; rfl, ht, hn⟩

/-- What `mayPin` promises, with nothing assumed: the read ended unhalted, and the
target is in it, terminal, strictly under a block that names it as its start. -/
theorem mayPin_is_buried (held : List Held) (anchor : Option Nat) (target : Nat)
    (h : mayPin held anchor target = true) :
    (read held anchor).state = .complete
      ∧ ∃ before under_ next rest, (read held anchor).chain = before ++ target :: next :: rest
        ∧ terminalOn held under_ target = true ∧ namesOn held (some target) next target = true := by
  -- Take the two halves of the decision.
  simp only [mayPin, Bool.and_eq_true, beq_iff_eq] at h
  exact ⟨h.1, pinnable_is_buried held _ anchor target h.2⟩

/-- The block the owner advances to may be pinned. -/
theorem pinTarget_mayPin (held : List Held) (anchor : Option Nat) (target : Nat)
    (h : pinTarget held anchor = some target) : mayPin held anchor target = true := by
  -- The last entry of a filtered list is in it, so it passed the filter.
  have ⟨front, e⟩ := List.getLast?_eq_some_iff.mp h
  have mem : target ∈ (read held anchor).chain.filter fun content => mayPin held anchor content := by
    rw [e]; simp
  exact (List.mem_filter.mp mem).2

/-- The rows name their epoch starts: an accepted row that stands on an accepted
terminal row names that row's content as its epoch start. The verdict gives exactly
this (`accept_names_its_start` with `epochStart` on a terminal head). -/
def StartsNamed (held : List Held) : Prop :=
  ∀ cur x y, x ∈ held → y ∈ held → sitsOn cur x = true → x.accepted = true →
    x.terminal = true → sitsOn (some x.content) y = true → y.accepted = true →
    y.base = some x.content

/-- From block validity, with no separate assumption about epochs rising: on rows
that name their epoch starts, every terminal block of a linked chain that is not
its last block may be pinned. So the pin rule is exactly "a terminal block of the
read that is not its tip". -/
theorem buried_terminal_is_pinnable (held : List Held) (named : StartsNamed held) :
    ∀ (chain : List Nat) (cur : Option Nat) (target : Nat), Linked held cur chain →
      buriedTerminal held cur chain target = true → pinnable held cur chain target = true := by
  intro chain
  induction chain with
  -- An empty chain has no terminal block.
  | nil => intro cur target _ h; simp [buriedTerminal] at h
  | cons x tail ih =>
    intro cur target linked h
    cases tail with
    -- One block: the tip.
    | nil => simp [buriedTerminal] at h
    | cons y rest =>
      simp only [buriedTerminal, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
      simp only [pinnable, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq]
      cases h with
      -- The first block is the terminal target: the block on it names it.
      | inl here =>
        refine Or.inl ⟨here, ?_⟩
        -- A terminal accepted row for `x`, and an accepted row for `y` on it.
        have ⟨tx, htx, ptx⟩ := List.any_eq_true.mp here.2
        simp only [Bool.and_eq_true, beq_iff_eq] at ptx
        have ⟨ty, hty, pty⟩ := List.any_eq_true.mp linked.2.2.2.2.1
        simp only [Bool.and_eq_true, beq_iff_eq] at pty
        -- The second names the first's content, which is the target.
        have base := named cur tx ty htx hty ptx.1.1.1 ptx.1.2 ptx.2
          (by rw [ptx.1.1.2]; exact pty.1.1) pty.2
        apply List.any_eq_true.mpr
        refine ⟨ty, hty, ?_⟩
        simp only [Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq]
        exact ⟨⟨pty.1, pty.2⟩, by rw [base, ptx.1.1.2, here.1]⟩
      -- The target is further up.
      | inr later => exact Or.inr (ih (some x) target linked.2.2.2 later)

/-! ## Limits and worked examples, each checked by running the function -/

/-- The blocks the cases use, by content digest. Under the root's committee: block 1
and its rival 2 on the root; on 1, block 3 and its rival 4; block 5 on 3; block 6
on 2; block 11 on 3 with a gap in its priority. Under the committee named by block
5: blocks 7 and 9, rivals on 5. Under the committee named by block 3: block 8 on
3. Under the committee named by block 4: block 10 on 4. Blocks 8 and 10 write the
same epoch number and priority and belong to two rival committees. -/
def sampleBlocks : List Block :=
  -- content, epoch number, priority, heads, epoch start.
  [⟨1, 0, 1, [], none⟩, ⟨2, 0, 1, [], none⟩, ⟨3, 0, 2, [1], none⟩, ⟨4, 0, 2, [1], none⟩,
   ⟨5, 0, 3, [3], none⟩, ⟨6, 0, 2, [2], none⟩, ⟨7, 1, 4, [5], some 5⟩, ⟨8, 1, 3, [3], some 3⟩,
   ⟨9, 1, 4, [5], some 5⟩, ⟨10, 1, 3, [4], some 4⟩, ⟨11, 0, 5, [3], none⟩]

/-- Not part of this version, which has a certificate for every block: with SPARSE
checkpoints a fork can have no two blocks at one priority. Block 5 (priority 3, over
3 and 1) and block 6 (priority 2, over 2) are a fork proof found only by walking
from 5 down to priority 2. -/
theorem sparse_fork_needs_the_walk :
    forkProof sampleBlocks ⟨5, 0, 3, [3], none⟩ ⟨6, 0, 2, [2], none⟩ = .accept true
      ∧ (⟨5, 0, 3, [3], none⟩ : Block).priority ≠ (⟨6, 0, 2, [2], none⟩ : Block).priority := by
  -- Run the function on the sample blocks.
  decide

/-- The same pair without the linking block 3 is undecided, and names block 3. -/
theorem sparse_fork_names_the_missing_block :
    forkProof (sampleBlocks.filter fun b => b.content != 3) ⟨5, 0, 3, [3], none⟩
        ⟨6, 0, 2, [2], none⟩ = .need (.block 3) := by
  -- Run the function on the sample blocks less one.
  decide

/-- A record that holds block 5 refuses block 6, and one that holds block 6 refuses
block 5: the record covers ancestors, not only signed priorities. -/
theorem record_covers_ancestors :
    recordAgrees sampleBlocks [⟨5, 0, 3, [3], none⟩] ⟨6, 0, 2, [2], none⟩ = .reject .rivalChain
      ∧ recordAgrees sampleBlocks [⟨6, 0, 2, [2], none⟩] ⟨5, 0, 3, [3], none⟩
        = .reject .rivalChain := by
  -- Run the function on the sample blocks.
  decide

/-- Seat numbers do not cross committees. Blocks 8 and 10 write the same epoch
number and the same priority and have different contents, but 8 is under the
committee block 3 named and 10 under the committee block 4 named. They are no fork
proof, and seat 0 of the one and seat 0 of the other are not blamed as one signer.
Blocks 7 and 9, rivals under ONE committee, are a fork proof and seat 0 is blamed. -/
theorem rival_rosters_are_not_one_signer :
    forkProof sampleBlocks ⟨8, 1, 3, [3], some 3⟩ ⟨10, 1, 3, [4], some 4⟩ = .accept false
      ∧ conflictingSeats ⟨[1], 1⟩ sampleBlocks .certificate ⟨8, 1, 3, [3], some 3⟩ [0]
          .certificate ⟨10, 1, 3, [4], some 4⟩ [0] = .accept []
      ∧ conflictingSeats ⟨[1], 1⟩ sampleBlocks .certificate ⟨7, 1, 4, [5], some 5⟩ [0]
          .certificate ⟨9, 1, 4, [5], some 5⟩ [0] = .accept [0] := by
  -- Run the three decisions.
  decide

/-- Why the blame decision takes the kind of each document. Blocks 1 and 2 are
rivals and seat 0 signed both. As two CERTIFICATES that convicts seat 0. As two
finalization documents, or one of each, the same function convicts nobody. -/
theorem finalizations_would_convict :
    statementConflict ⟨[1], 1⟩ sampleBlocks ⟨1, 0, 1, [], none⟩ [0] ⟨2, 0, 1, [], none⟩ [0]
        = .accept [0]
      ∧ conflictingSeats ⟨[1], 1⟩ sampleBlocks .certificate ⟨1, 0, 1, [], none⟩ [0]
          .certificate ⟨2, 0, 1, [], none⟩ [0] = .accept [0]
      ∧ conflictingSeats ⟨[1], 1⟩ sampleBlocks .finalization ⟨1, 0, 1, [], none⟩ [0]
          .finalization ⟨2, 0, 1, [], none⟩ [0] = .accept []
      ∧ conflictingSeats ⟨[1], 1⟩ sampleBlocks .certificate ⟨1, 0, 1, [], none⟩ [0]
          .finalization ⟨2, 0, 1, [], none⟩ [0] = .accept [] := by
  -- Run the four decisions.
  decide

/-- A founder alone: one seat of weight 1, quorum 1, approval weight 1. -/
def founderRule : Rule := ⟨⟨[1], 1⟩, 1⟩

/-- Two parties who must both sign and both approve. -/
def pairRule : Rule := ⟨⟨[1, 1], 2⟩, 2⟩

/-- Four equal seats, quorum 3, approval weight 3. -/
def fourRule : Rule := ⟨⟨[1, 1, 1, 1], 3⟩, 3⟩

/-- A founder who outweighs two partners: weights 2, 1, 1, quorum 3, approval 3. -/
def heavyRule : Rule := ⟨⟨[2, 1, 1], 3⟩, 3⟩

/-- Rules the policy does not allow: three equal seats with quorum 2. -/
def looseRule : Rule := ⟨⟨[1, 1, 1], 2⟩, 2⟩

/-- The root the cases use: a founder alone. -/
def sampleRoot : Rule := founderRule

/-- The name of the log the cases are in. -/
def sampleLog : Nat := 77

/-- A certificate document of the sample log. -/
def certificateOf (address : Nat) (block : Block) (handoff : Option Handoff) (rule : Rule)
    (signers : List Nat) : Document :=
  -- No segment: a certificate names its block's heads.
  ⟨address, .certificate, sampleLog, block, handoff, rule, signers, none, []⟩

/-- A finalization document of the sample log. -/
def finalizationOf (address : Nat) (block : Block) (handoff : Option Handoff) (rule : Rule)
    (signers : List Nat) (hangsFrom : Option Nat) (segment : List Body) : Document :=
  -- It names the block its segment hangs from and carries the segment.
  ⟨address, .finalization, sampleLog, block, handoff, rule, signers, hangsFrom, segment⟩

/-- The entry block 1 leaves when the founder certifies it with a handoff to two
parties: on the root, epoch number 0, priority 1, and the next epoch's rules. -/
def handedOver : Accepted := ⟨1, none, 0, 1, none, founderRule, some pairRule⟩

/-- The entry of block 1 accepted under the founder with no handoff. -/
def plainOne : Accepted := ⟨1, none, 0, 1, none, founderRule, none⟩

/-- The entry of block 2, a rival first block, accepted under the founder. -/
def plainTwo : Accepted := ⟨2, none, 0, 1, none, founderRule, none⟩

/-- A worked chain. The founder certifies block 1 with a handoff to two parties.
Block 2 on it then starts from block 1 and needs both parties: it is accepted with
both, rejected for want of a quorum with one, waits for block 1 without it, and is
rejected for the wrong epoch start if it names the founder's rules again. -/
theorem worked_handoff :
    judge sampleLog sampleRoot [] (certificateOf 101 ⟨1, 0, 1, [], none⟩
        (some ⟨pairRule, [0]⟩) founderRule [0]) = .accept handedOver
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 102 ⟨2, 1, 2, [1], some 1⟩ none
          pairRule [0, 1]) = .accept ⟨2, some 1, 1, 2, some 1, pairRule, none⟩
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 102 ⟨2, 1, 2, [1], some 1⟩ none
          pairRule [0]) = .reject .noQuorum
      ∧ judge sampleLog sampleRoot [] (certificateOf 102 ⟨2, 1, 2, [1], some 1⟩ none
          pairRule [0, 1]) = .need [1]
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 102 ⟨2, 1, 2, [1], none⟩ none
          founderRule [0]) = .reject .wrongEpochStart := by
  -- Run the five verdicts.
  decide

/-- The first reviewers' input, which used to halt every reader. The log's root has
four equal seats (three must sign). One seat puts together a block with two heads,
1 and 2, that CLAIMS the founder's one-seat committee and signs it alone. With
nothing held the verdict waits for both heads; with one head accepted it waits for
the other; with both accepted it is rejected, because neither head gives the
committee it claims. It is never evidence, as a certificate or as a finalization
document. The same block signed by three seats of the real committee IS evidence. -/
theorem unauthenticated_two_heads_is_never_evidence :
    judge sampleLog fourRule [] (certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0])
        = .need [1, 2]
      ∧ judge sampleLog fourRule [⟨1, none, 0, 1, none, fourRule, none⟩]
          (certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0]) = .need [2]
      ∧ judge sampleLog fourRule
          [⟨1, none, 0, 1, none, fourRule, none⟩, ⟨2, none, 0, 1, none, fourRule, none⟩]
          (certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0])
        = .reject .wrongEpochStart
      ∧ judge sampleLog fourRule [] (finalizationOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule
          [0] (some 1) []) = .need [1]
      ∧ judge sampleLog fourRule [⟨1, none, 0, 1, none, fourRule, none⟩]
          (finalizationOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0] (some 1) [])
        = .reject .wrongEpochStart
      ∧ judge sampleLog fourRule
          [⟨1, none, 0, 1, none, fourRule, none⟩, ⟨2, none, 0, 1, none, fourRule, none⟩]
          (certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none fourRule [0, 1, 2])
        = .evidence (some .twoHeads) [0, 1, 2] := by
  -- Run the six verdicts.
  decide

/-- The same input at a reader. The reader accepted block 1 under the real
committee and is handed the outsider's two-head document. The document gives no
row, and the reader reads block 1 and is not halted. -/
theorem unauthenticated_two_heads_halts_nobody :
    read (heldRows sampleLog fourRule [⟨1, none, 0, 1, none, fourRule, none⟩]
        [certificateOf 101 ⟨1, 0, 1, [], none⟩ none fourRule [0, 1, 2],
         certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0],
         finalizationOf 110 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0] (some 1) []]) none
      = ⟨[1], .complete⟩ := by
  -- Run the verdicts and the read.
  decide

/-- The second reviewers' input, which used to halt a pinned reader. Block 1 ended
the founder's epoch and named two parties. Block 5 is a child of block 1 that
writes the OLD epoch number and names the founder's committee, signed by the
founder's (retired, perhaps broken) key. It is rejected, as a certificate and as a
finalization document: a child of a terminal block belongs to the committee the
handoff named. Signed by the founder's key alone under the new committee's name it
lacks the quorum. Only the new committee can make it evidence. -/
theorem retired_key_cannot_build_on_its_handoff :
    judge sampleLog sampleRoot [handedOver] (certificateOf 105 ⟨5, 0, 2, [1], none⟩ none
        founderRule [0]) = .reject .wrongEpochStart
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 105 ⟨5, 0, 2, [1], none⟩ none
          founderRule [0] (some 1) []) = .reject .wrongEpochStart
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 105 ⟨5, 0, 2, [1], some 1⟩ none
          pairRule [0]) = .reject .noQuorum
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 105 ⟨5, 0, 2, [1], some 1⟩ none
          pairRule [0, 1]) = .evidence (some .badEpoch) [0, 1] := by
  -- Run the four verdicts.
  decide

/-- The same input at a reader pinned to block 1, which holds the new committee's
block 2 on it. The retired key's documents give no row; the reader reads block 2
above its anchor and is not halted. -/
theorem retired_key_halts_no_anchored_reader :
    read (heldRows sampleLog sampleRoot [handedOver]
        [certificateOf 102 ⟨2, 1, 2, [1], some 1⟩ none pairRule [0, 1],
         certificateOf 105 ⟨5, 0, 2, [1], none⟩ none founderRule [0],
         finalizationOf 106 ⟨5, 0, 2, [1], none⟩ none founderRule [0] (some 1) []]) (some 1)
      = ⟨[2], .complete⟩ := by
  -- Run the verdicts and the read.
  decide

/-- The kinds of evidence, worked. A certified block with two heads, both accepted
under the committee it names, convicts its signers. The engine's finalization of a
valid block on block 1 is evidence that convicts nobody, and so is one that reaches
its block through a body it carries. A finalization of a block at the wrong
priority convicts those who signed it, and so does one of a block above such a
body. A segment that does not reach the block it hangs from is rejected. -/
theorem worked_evidence :
    judge sampleLog sampleRoot [plainOne, plainTwo]
        (certificateOf 103 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0])
        = .evidence (some .twoHeads) [0]
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 104 ⟨2, 1, 2, [1], some 1⟩ none
          pairRule [0, 1] (some 1) []) = .evidence none []
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 104 ⟨3, 1, 3, [2], some 1⟩ none
          pairRule [0, 1] (some 1) [⟨⟨2, 1, 2, [1], some 1⟩, none⟩]) = .evidence none []
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 104 ⟨2, 1, 3, [1], some 1⟩ none
          pairRule [0, 1] (some 1) []) = .evidence (some .badPriority) [0, 1]
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 104 ⟨3, 1, 4, [2], some 1⟩ none
          pairRule [0, 1] (some 1) [⟨⟨2, 1, 3, [1], some 1⟩, none⟩])
        = .evidence (some .badPriority) [0, 1]
      ∧ judge sampleLog sampleRoot [handedOver] (finalizationOf 104 ⟨3, 1, 3, [2], some 1⟩ none
          pairRule [0, 1] (some 1) []) = .reject .brokenSegment := by
  -- Run the six verdicts.
  decide

/-- A body that is not under the finalized block cannot be slipped into a segment.
The founder's valid finalization of block 1 on the root, republished with an
unrelated root body at a wrong priority, is rejected and convicts nobody. Carrying
it alone it is evidence against nobody. -/
theorem unrelated_body_convicts_nobody :
    judge sampleLog sampleRoot [] (finalizationOf 104 ⟨1, 0, 1, [], none⟩ none
        founderRule [0] none []) = .evidence none []
      ∧ judge sampleLog sampleRoot [] (finalizationOf 104 ⟨1, 0, 1, [], none⟩ none
          founderRule [0] none [⟨⟨9, 0, 5, [], none⟩, none⟩]) = .reject .brokenSegment := by
  -- Run the two verdicts.
  decide

/-- What is rejected on its own bytes, with nothing read: a document signed for
another log; a document that names rules the policy does not allow; any document in
a log whose root's rules the policy does not allow. -/
theorem rejected_on_its_own_bytes :
    judge sampleLog sampleRoot [] ⟨101, .certificate, 78, ⟨1, 0, 1, [], none⟩, none, founderRule,
        [0], none, []⟩ = .reject .otherLog
      ∧ judge sampleLog sampleRoot [] (certificateOf 101 ⟨1, 0, 1, [], none⟩ none looseRule
          [0, 1]) = .reject .malformedRule
      ∧ judge sampleLog looseRule [] (certificateOf 101 ⟨1, 0, 1, [], none⟩ none looseRule
          [0, 1]) = .reject .malformedRule := by
  -- Run the three verdicts.
  decide

/-- The two-party limit. From two parties who must both sign, a handoff that removes
seat 1 with only seat 0's approval does not stand, one signature certifies nothing,
and a block carrying that handoff with both signatures is evidence against both:
seat 1 cannot be removed without its own signature. Getting out is a decision
outside the log. -/
theorem two_parties_cannot_remove_one :
    handoffVerdict pairRule ⟨founderRule, [0]⟩ = .reject .unapproved
      ∧ checkpointCertified pairRule.committee [0] = false
      ∧ judge sampleLog sampleRoot [handedOver] (certificateOf 107 ⟨2, 1, 2, [1], some 1⟩
          (some ⟨founderRule, [0]⟩) pairRule [0, 1]) = .evidence (some .unapproved) [0, 1] := by
  -- Run the three computations.
  decide

/-- A forced removal where the policy allows one. Four equal seats hand the log to
three of them with the approval and the signatures of seats 0, 1 and 2; seat 3 is
not asked. -/
theorem four_seats_remove_one :
    judge sampleLog fourRule [] (certificateOf 108 ⟨1, 0, 1, [], none⟩
        (some ⟨⟨⟨[1, 1, 1], 3⟩, 3⟩, [0, 1, 2]⟩) fourRule [0, 1, 2])
      = .accept ⟨1, none, 0, 1, none, fourRule, some ⟨⟨[1, 1, 1], 3⟩, 3⟩⟩ := by
  -- Run the verdict.
  decide

/-- A seat signs nothing its engine did not show it as final. With nothing shown, a
block at priority 88 whose parent is not even held is not signed: the seat waits.
(The chain check alone accepts it, which is why it is not the signing decision.) -/
theorem nothing_shown_nothing_signed :
    maySign [] ⟨[], [], []⟩ true ⟨88, 0, 88, [87], none⟩ = .wait .notFinal
      ∧ recordAgrees [] [] ⟨88, 0, 88, [87], none⟩ = .accept () := by
  -- Run the two decisions.
  decide

/-- Bottom-up signing. The engine showed only block 5, which finalizes blocks 3 and
1 under it. The seat may sign 1; it must wait with 3 and 5 until their parents are
reserved; after reserving 1 it may sign 3. -/
theorem signs_bottom_up :
    maySign sampleBlocks ⟨[], [⟨5, 0, 3, [3], none⟩], []⟩ true ⟨1, 0, 1, [], none⟩ = .sign
      ∧ maySign sampleBlocks ⟨[], [⟨5, 0, 3, [3], none⟩], []⟩ true ⟨3, 0, 2, [1], none⟩
        = .wait .parentUnsigned
      ∧ maySign sampleBlocks ⟨[], [⟨5, 0, 3, [3], none⟩], []⟩ true ⟨5, 0, 3, [3], none⟩
        = .wait .parentUnsigned
      ∧ maySign sampleBlocks ⟨[⟨1, 0, 1, [], none⟩], [⟨5, 0, 3, [3], none⟩], []⟩ true
          ⟨3, 0, 2, [1], none⟩ = .sign := by
  -- Run the four decisions.
  decide

/-- Receipt before reservation. The engine shows a seat two rival first blocks, 1
and 2, before it reserves either. The record is empty, so the chain check sees no
conflict; the stop trigger looks at the finalizations held and stops the seat. It
then signs neither block and must publish both finalizations. -/
theorem receipt_before_reservation_stops :
    recordAgrees sampleBlocks [] ⟨2, 0, 1, [], none⟩ = .accept ()
      ∧ (present sampleBlocks (present sampleBlocks ⟨[], [], []⟩ ⟨1, 0, 1, [], none⟩)
          ⟨2, 0, 1, [], none⟩).stopped = [none]
      ∧ maySign sampleBlocks (present sampleBlocks (present sampleBlocks ⟨[], [], []⟩
          ⟨1, 0, 1, [], none⟩) ⟨2, 0, 1, [], none⟩) true ⟨1, 0, 1, [], none⟩ = .stop .stopped
      ∧ mustPublish (present sampleBlocks (present sampleBlocks ⟨[], [], []⟩
          ⟨1, 0, 1, [], none⟩) ⟨2, 0, 1, [], none⟩) true ⟨1, 0, 1, [], none⟩ = true
      ∧ mustPublish (present sampleBlocks (present sampleBlocks ⟨[], [], []⟩
          ⟨1, 0, 1, [], none⟩) ⟨2, 0, 1, [], none⟩) true ⟨2, 0, 1, [], none⟩ = true := by
  -- Run the five computations.
  decide

/-- The earlier theorem `signed_block_never_published` is FALSE under the model's
stop rule, and is gone. A seat reserved the valid block 1 and holds its
finalization: nothing to publish. Its engine then shows it the rival block 2: the
seat stops, and must now publish the finalization of block 1, the block it signed,
together with that of block 2. -/
theorem signed_block_is_published_after_a_stop :
    mustPublish ⟨[⟨1, 0, 1, [], none⟩], [⟨1, 0, 1, [], none⟩], []⟩ true ⟨1, 0, 1, [], none⟩ = false
      ∧ mustPublish (present sampleBlocks ⟨[⟨1, 0, 1, [], none⟩], [⟨1, 0, 1, [], none⟩], []⟩
          ⟨2, 0, 1, [], none⟩) true ⟨1, 0, 1, [], none⟩ = true
      ∧ mustPublish (present sampleBlocks ⟨[⟨1, 0, 1, [], none⟩], [⟨1, 0, 1, [], none⟩], []⟩
          ⟨2, 0, 1, [], none⟩) true ⟨2, 0, 1, [], none⟩ = true := by
  -- Run the three decisions.
  decide

/-- The rows the read cases draw from: content, heads, epoch start, accepted,
terminal, broken. Block 1 on the root, accepted; its rival 2 on the root, accepted;
block 3 on 1, accepted, which ended the root's epoch; block 4 on 3 under the
committee block 3 named, once accepted and once as a row of a finalization; block 5
on 3, evidence of a broken rule; block 6 on 4, shown only by a finalization; blocks
7 and 8 on 6, shown by two finalizations that conflict; block 9 with two heads, 3
and 4, evidence. -/
def sampleHeld : List Held :=
  [⟨1, [], none, true, false, false⟩, ⟨2, [], none, true, false, false⟩,
   ⟨3, [1], none, true, true, false⟩, ⟨4, [3], some 3, true, false, false⟩,
   ⟨4, [3], some 3, false, false, false⟩, ⟨5, [3], some 3, false, false, true⟩,
   ⟨6, [4], some 3, false, false, false⟩, ⟨7, [6], some 3, false, false, false⟩,
   ⟨8, [6], some 3, false, false, false⟩, ⟨9, [3, 4], some 3, false, false, true⟩]

/-- One block under several documents is one block. A reader that merged block 1
twice, then 3 and 4 (4 both as a certificate and as a finalization), reads 1, 3, 4
and is not halted. Add the rival block 2 and it is halted at the root. -/
theorem one_content_one_block :
    read [⟨1, [], none, true, false, false⟩, ⟨1, [], none, true, false, false⟩,
        ⟨3, [1], none, true, true, false⟩, ⟨4, [3], some 3, true, false, false⟩,
        ⟨4, [3], some 3, false, false, false⟩] none = ⟨[1, 3, 4], .complete⟩
      ∧ read [⟨1, [], none, true, false, false⟩, ⟨1, [], none, true, false, false⟩,
        ⟨2, [], none, true, false, false⟩] none = ⟨[], .halted⟩ := by
  -- Run the two reads.
  decide

/-- Finalizations above the last accepted block. Block 6 on 4 is shown only by a
finalization: it is not read, and the log is not halted. Two finalizations that
part above it (7 and 8 on 6) halt the log, and the reader still reads 1, 3, 4. A
block with two heads, 3 and 4, stands on each of them: the reader is halted at 3,
where 4 and it part, and reads 1, 3. -/
theorem evidence_above_the_chain :
    read [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩, ⟨6, [4], some 3, false, false, false⟩,
        ⟨7, [6], some 3, false, false, false⟩] none = ⟨[1, 3, 4], .complete⟩
      ∧ read [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩, ⟨6, [4], some 3, false, false, false⟩,
        ⟨7, [6], some 3, false, false, false⟩, ⟨8, [6], some 3, false, false, false⟩] none
        = ⟨[1, 3, 4], .halted⟩
      ∧ read [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩, ⟨9, [3, 4], some 3, false, false, true⟩] none
        = ⟨[1, 3], .halted⟩ := by
  -- Run the three reads.
  decide

/-- At and under the anchor. A reader anchored at block 3 that still holds blocks 1
and 3 reads 3 and 1 at and under its anchor, block 4 above it, and 1, 3, 4 in all.
A reader that dropped block 1 reads 3 and 4. -/
theorem worked_anchor :
    readBelow [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩] (some 3) = [3, 1]
      ∧ readAll [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩] (some 3) = [1, 3, 4]
      ∧ readAll [⟨3, [1], none, true, true, false⟩, ⟨4, [3], some 3, true, false, false⟩] (some 3)
        = [3, 4] := by
  -- Run the three reads.
  decide

/-- Pinning, worked. With blocks 1, 3 and 4 read, block 3 ended its epoch and block
4 on it names it as its epoch start, so 3 may be pinned and is the block to advance
to; block 4, the tip, may not; without block 4 nothing may be pinned; and a halted
reader pins nothing, even with block 3 buried under block 4. -/
theorem worked_pin :
    mayPin [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩] none 3 = true
      ∧ pinTarget [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩] none = some 3
      ∧ mayPin [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩] none 4 = false
      ∧ mayPin [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩] none 3
        = false
      ∧ mayPin [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, true, false⟩,
        ⟨4, [3], some 3, true, false, false⟩, ⟨6, [4], some 3, false, false, false⟩,
        ⟨7, [6], some 3, false, false, false⟩, ⟨8, [6], some 3, false, false, false⟩] none 3
        = false := by
  -- Run the five decisions.
  decide

/-- A limit, not a promise: above the anchor a read can shrink when a halt comes.
The reader read block 1 and halted at the fork above it (3 against 4); the rival
block 2 then shows a fork at the root and it reads nothing. So an application may
act irreversibly only on blocks at or under its pin (`below_never_leaves`); above
it a read is the present agreement, and `halt_is_monotone` and
`read_never_rewrites` say what is true. -/
theorem halted_reader_can_read_less :
    read [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, false, false⟩,
        ⟨4, [1], none, true, false, false⟩] none = ⟨[1], .halted⟩
      ∧ read [⟨1, [], none, true, false, false⟩, ⟨3, [1], none, true, false, false⟩,
        ⟨4, [1], none, true, false, false⟩, ⟨2, [], none, true, false, false⟩] none
        = ⟨[], .halted⟩ := by
  -- Run the two reads.
  decide

/-! ## Cases for the code -/

/-- A reason as the word the cases print. -/
def reasonName : Reason → String
  -- One word per reason.
  | .rivalChain => "rival-chain"
  | .noQuorum => "no-quorum"
  | .wrongEpochStart => "wrong-epoch-start"
  | .twoHeads => "two-heads"
  | .badPriority => "bad-priority"
  | .badEpoch => "bad-epoch"
  | .malformedRule => "malformed-rule"
  | .unapproved => "unapproved"
  | .otherLog => "other-log"
  | .brokenSegment => "broken-segment"
  | .stopped => "stopped"
  | .invalidBlock => "invalid-block"

/-- A missing input as JSON: its kind, and the content digest or epoch it names. -/
def missingJson : Missing → Json
  -- A block by content digest.
  | .block content => Json.mkObj [("kind", "block"), ("content", toJson content)]
  -- A handoff by the epoch it ends.
  | .handoff epoch => Json.mkObj [("kind", "handoff"), ("epoch", toJson epoch)]

/-- An answer as JSON: `verdict` is accept, reject or need; an accept carries
`value`, a reject `reason`, a need `input`. -/
def checkJson {α : Type} (value : α → Json) : Check α → Json
  -- An accept and its answer.
  | .accept v => Json.mkObj [("verdict", "accept"), ("value", value v)]
  -- A reject and its reason.
  | .reject reason => Json.mkObj [("verdict", "reject"), ("reason", reasonName reason)]
  -- A need and the input it names.
  | .need input => Json.mkObj [("verdict", "need"), ("input", missingJson input)]

/-- The branch an answer took, as the word the coverage check counts: the kind of
answer, with what an accept carries, the reason of a reject, or the kind of input a
need names. -/
def checkTag {α : Type} (value : α → String) : Check α → String
  -- An accept and what it carries.
  | .accept v => "accept:" ++ value v
  -- A reject and its reason.
  | .reject reason => "reject:" ++ reasonName reason
  -- A need for a block.
  | .need (.block _) => "need:block"
  -- A need for a handoff.
  | .need (.handoff _) => "need:handoff"

/-- A yes or no as the word the coverage check counts. -/
def boolTag (b : Bool) : String :=
  -- The two words.
  if b then "true" else "false"

/-- An answer that carries nothing, as JSON. -/
def unitJson (answer : Check Unit) : Json :=
  -- The value of an accept is null.
  checkJson (fun _ => Json.null) answer

/-- Something that may be absent, as JSON: null when absent. -/
def optionJson {α : Type} (value : α → Json) : Option α → Json
  -- Absent.
  | none => Json.null
  -- Present.
  | some v => value v

/-- A block as JSON. `base` is the epoch start it names; null is the root. -/
def blockJson (b : Block) : Json :=
  -- One field per part of the block.
  Json.mkObj [("content", toJson b.content), ("epoch", toJson b.epoch),
    ("priority", toJson b.priority), ("heads", toJson b.heads),
    ("base", optionJson toJson b.base)]

/-- The rules of an epoch as JSON. -/
def ruleJson (r : Rule) : Json :=
  -- The committee's two parts and the approval weight.
  Json.mkObj [("weights", toJson r.committee.weights), ("quorum", toJson r.committee.quorum),
    ("approval", toJson r.approval)]

/-- A handoff as JSON. -/
def handoffJson (h : Handoff) : Json :=
  -- The rules it names and who approved.
  Json.mkObj [("next", ruleJson h.next), ("approvers", toJson h.approvers)]

/-- A block with its handoff as JSON. -/
def bodyJson (x : Body) : Json :=
  -- The block and the handoff, null when it has none.
  Json.mkObj [("block", blockJson x.block), ("handoff", optionJson handoffJson x.handoff)]

/-- The entry of an accepted block as JSON. -/
def acceptedJson (a : Accepted) : Json :=
  -- One field per part; an absent parent, base or next is null.
  Json.mkObj [("content", toJson a.content), ("parent", optionJson toJson a.parent),
    ("epoch", toJson a.epoch), ("priority", toJson a.priority),
    ("base", optionJson toJson a.base), ("rule", ruleJson a.rule),
    ("next", optionJson ruleJson a.next)]

/-- A document's kind as the word the cases print. -/
def kindName : Kind → String
  -- One word per kind.
  | .certificate => "certificate"
  | .finalization => "finalization"

/-- A document as JSON. -/
def documentJson (d : Document) : Json :=
  -- One field per part of the document.
  Json.mkObj [("address", toJson d.address), ("kind", kindName d.kind), ("log", toJson d.log),
    ("block", blockJson d.block), ("handoff", optionJson handoffJson d.handoff),
    ("rule", ruleJson d.rule), ("signers", toJson d.signers),
    ("hangs_from", optionJson toJson d.hangsFrom),
    ("segment", toJson (d.segment.map bodyJson))]

/-- A reason that may be absent, as the word the cases print. -/
def brokenName : Option Reason → String
  -- No rule is broken.
  | none => "none"
  -- The rule broken.
  | some reason => reasonName reason

/-- A verdict as JSON: `verdict` is accept, evidence, reject or need. An accept
carries `entry`; evidence carries `broken` (a reason or null) and `convicts`; a
reject carries `reason`; a need carries `contents`, the content digests waited
for. -/
def verdictJson : Verdict → Json
  -- An accept and the entry it leaves.
  | .accept entry => Json.mkObj [("verdict", "accept"), ("entry", acceptedJson entry)]
  -- Evidence, the rule broken if any, and the seats convicted.
  | .evidence broken convicts =>
    Json.mkObj [("verdict", "evidence"),
      ("broken", optionJson (fun reason => toJson (reasonName reason)) broken),
      ("convicts", toJson convicts)]
  -- A reject and its reason.
  | .reject reason => Json.mkObj [("verdict", "reject"), ("reason", reasonName reason)]
  -- A need and the content digests waited for.
  | .need contents => Json.mkObj [("verdict", "need"), ("contents", toJson contents)]

/-- The branch a verdict took, as the word the coverage check counts. -/
def verdictTag : Verdict → String
  -- An accept.
  | .accept _ => "accept"
  -- Evidence and the rule broken, or none.
  | .evidence broken _ => "evidence:" ++ brokenName broken
  -- A reject and its reason.
  | .reject reason => "reject:" ++ reasonName reason
  -- A need.
  | .need _ => "need"

/-- A row of the reader's table as JSON. -/
def heldJson (h : Held) : Json :=
  -- One field per part.
  Json.mkObj [("content", toJson h.content), ("heads", toJson h.heads),
    ("base", optionJson toJson h.base), ("accepted", toJson h.accepted),
    ("terminal", toJson h.terminal), ("broken", toJson h.broken)]

/-- How a read ended, as the word the cases print. -/
def endName : End → String
  -- One word per ending.
  | .complete => "complete"
  | .halted => "halted"
  | .more => "more"

/-- Where a walk ended, as the word the cases print. -/
def walkName : Walk → String
  -- One word per ending.
  | .reached _ => "reached"
  | .ended => "ended"
  | .missing _ => "missing"

/-- Where a walk ended as JSON, with the content it names if any. -/
def walkJson : Walk → Json
  -- The block stood on.
  | .reached content => Json.mkObj [("end", "reached"), ("content", toJson content)]
  -- The epoch's chain ended.
  | .ended => Json.mkObj [("end", "ended")]
  -- The block not held.
  | .missing content => Json.mkObj [("end", "missing"), ("content", toJson content)]

/-- A seat's answer on signing, as the word the cases print and the coverage check
counts. -/
def signName : Sign → String
  -- Sign.
  | .sign => "sign"
  -- The three reasons to wait.
  | .wait .notFinal => "wait:not-final"
  | .wait .parentUnsigned => "wait:parent-unsigned"
  | .wait (.input (.block _)) => "wait:block"
  | .wait (.input (.handoff _)) => "wait:handoff"
  -- Never, and why.
  | .stop reason => "stop:" ++ reasonName reason

/-- A seat's answer on signing as JSON: the word, and the block waited for if any. -/
def signJson (answer : Sign) : Json :=
  match answer with
  -- A missing block is named.
  | .wait (.input input) => Json.mkObj [("answer", signName answer), ("input", missingJson input)]
  -- Everything else is the word alone.
  | _ => Json.mkObj [("answer", signName answer)]

/-- What a seat keeps, as JSON. -/
def seatJson (seat : Seat) : Json :=
  -- The record, the finalizations held, and the stopped epochs by their start.
  Json.mkObj [("record", toJson (seat.record.map blockJson)),
    ("shown", toJson (seat.shown.map blockJson)),
    ("stopped", toJson (seat.stopped.map fun base => optionJson toJson base))]

/-- One executable case: what is printed, and the branch each decision in it took.
The branches are what the coverage check counts. -/
structure Case where
  -- The inputs and the answers, as printed.
  json : Json
  -- For each decision the case runs: its name and the branch it took.
  tags : List (String × String)

/-- The cases of one subcommand as the JSON array it prints. -/
def casesJson (cases : List Case) : Json :=
  -- The printed part of each.
  toJson (cases.map fun c => c.json)

/-- Every sublist of a list, keeping order. -/
def subsets : List Nat → List (List Nat)
  -- The empty list has one sublist.
  | [] => [[]]
  -- Each sublist of the rest, without and with the first entry.
  | x :: xs => subsets xs ++ (subsets xs).map fun rest => x :: rest

/-- The committees the weighing cases cover: ProtocolStatement's samples. Six follow
the quorum policy; the last two do not and show only that the decisions compute on
any numbers. Each case prints `well_formed` to tell them apart. -/
def sampleCommittees : List Committee :=
  -- One list for both files.
  ProtocolStatement.sampleCommittees

/-- A number that holds no seat in any sample committee. -/
def outsider : Nat := 9

/-- Every list of keys the weighing cases use for a committee: each set of its seats
with and without the outsider, each once as it is and once written twice over. -/
def keyLists (c : Committee) : List (List Nat) :=
  -- All sublists of the seats and the outsider, then each doubled.
  (subsets (List.range c.seats ++ [outsider])).flatMap fun keys => [keys, keys ++ keys]

/-- The executable cases for the handoff decision: each sample committee that
follows the policy (the decision does not read the quorum), each approval weight
from zero to one more than the committee weighs, each key list. -/
def handoffCases : List Case :=
  (sampleCommittees.filter fun c => c.wellFormed).flatMap fun c =>
    -- Zero (never valid) up to one past the total (never reached).
    (List.range (c.total + 2)).flatMap fun approval =>
      (keyLists c).map fun approvers =>
        -- The inputs, the weight found, and the answer.
        ⟨Json.mkObj [("weights", toJson c.weights), ("approval", toJson approval),
          ("approvers", toJson approvers), ("weight", toJson (weightOf c approvers)),
          ("valid", toJson (handoffValid c approval approvers))],
          [("handoffValid", boolTag (handoffValid c approval approvers))]⟩

/-- The executable cases for the certificate decision: each sample committee and
each key list. -/
def certifiedCases : List Case :=
  sampleCommittees.flatMap fun c =>
    (keyLists c).map fun signers =>
      -- The inputs, the weight found, and the answer.
      ⟨Json.mkObj [("weights", toJson c.weights), ("quorum", toJson c.quorum),
        ("well_formed", toJson c.wellFormed),
        ("signers", toJson signers), ("weight", toJson (weightOf c signers)),
        ("certified", toJson (checkpointCertified c signers))],
        [("checkpointCertified", boolTag (checkpointCertified c signers))]⟩

/-- What is wrong with rules, as the word the cases print: the first part of
`Rule.wellFormed` that fails, or ok. -/
def ruleFault (r : Rule) : String :=
  -- The committee: seats, weights, quorum.
  if r.committee.weights.isEmpty then "no-seats"
  else if !(r.committee.weights.all fun w => decide (1 ≤ w)) then "zero-weight"
  else if !(r.committee.quorum == ProtocolStatement.quorumOf r.committee.weights) then
    "wrong-quorum"
  -- The approval weight.
  else if r.approval = 0 then "approval-zero"
  else if r.committee.total < r.approval then "approval-unreachable"
  else "ok"

/-- The rules the policy cases cover: five the policy allows or nearly, and one for
each way of breaking it: no seats, a seat of weight zero, a quorum below the
policy's, a quorum above it, an approval weight of zero, and one no committee can
reach. -/
def sampleRules : List Rule :=
  [founderRule, pairRule, fourRule, heavyRule, looseRule, ⟨⟨[], 1⟩, 1⟩, ⟨⟨[1, 0], 1⟩, 1⟩,
   ⟨⟨[1, 1, 1, 1], 4⟩, 3⟩, ⟨⟨[1, 1], 2⟩, 0⟩, ⟨⟨[1, 1], 2⟩, 3⟩]

/-- The word for what is wrong agrees with the decision on every sample: the rules
are well formed exactly where the word is ok. -/
theorem ruleFault_agrees :
    sampleRules.all (fun r => r.wellFormed == (ruleFault r == "ok")) = true := by
  -- Run both on each sample.
  decide

/-- The executable cases for the policy on rules. -/
def ruleCases : List Case :=
  sampleRules.map fun r =>
    -- The rules, whether the policy allows them, and the first thing wrong.
    ⟨Json.mkObj [("rule", ruleJson r), ("well_formed", toJson r.wellFormed),
      ("fault", toJson (ruleFault r))],
      [("Rule.wellFormed", ruleFault r)]⟩

/-- The views the block cases use: everything; block 3 missing (the link from 5
down); block 1 missing (the link from 3 and 4 down). -/
def sampleViews : List (String × List Block) :=
  [("full", sampleBlocks),
   -- Without block 3.
   ("missing-3", sampleBlocks.filter fun b => b.content != 3),
   -- Without block 1.
   ("missing-1", sampleBlocks.filter fun b => b.content != 1)]

/-- The executable cases for the walk down parent links: each view, each sample
block, zero to three steps. A walk ends on a block, at the end of the epoch's chain
(on the root, at an epoch start, or at a gap in the priorities, as under block 11),
or at a block not held. -/
def walkCases : List Case :=
  sampleViews.flatMap fun (name, view) =>
    sampleBlocks.flatMap fun b =>
      (List.range 4).map fun steps =>
        -- The inputs and where the walk ended.
        ⟨Json.mkObj [("view_name", toJson name), ("view", toJson (view.map blockJson)),
          ("block", blockJson b), ("steps", toJson steps),
          ("walk", walkJson (descend view steps b))],
          [("descend", walkName (descend view steps b))]⟩

/-- The pairs of blocks the blame cases use, with the view each is judged in: two
rivals at one priority (a conflict); one block twice (no conflict); two blocks on one
chain (no conflict); a sparse fork whose linking block is missing (undecided); and
two blocks of rival committees with one epoch number and priority (no conflict). -/
def samplePairs : List (String × List Block × Block × Block) :=
  [("rivals-at-one-priority", sampleBlocks, ⟨1, 0, 1, [], none⟩, ⟨2, 0, 1, [], none⟩),
   -- The same checkpointed block on both sides.
   ("same-block", sampleBlocks, ⟨1, 0, 1, [], none⟩, ⟨1, 0, 1, [], none⟩),
   -- Block 3 and its descendant 5.
   ("one-chain", sampleBlocks, ⟨3, 0, 2, [1], none⟩, ⟨5, 0, 3, [3], none⟩),
   -- Blocks 5 and 6 without block 3.
   ("link-missing", sampleBlocks.filter fun b => b.content != 3, ⟨5, 0, 3, [3], none⟩,
     ⟨6, 0, 2, [2], none⟩),
   -- Blocks 8 and 10: one epoch number, one priority, two committees.
   ("rival-rosters", sampleBlocks, ⟨8, 1, 3, [3], some 3⟩, ⟨10, 1, 3, [4], some 4⟩)]

/-- The branch a blame answer took: nobody, some seats, or a missing block. -/
def blameTag (answer : Check (List Nat)) : String :=
  -- An accept is told apart by whether anybody is blamed.
  checkTag (fun seats => if seats.isEmpty then "nobody" else "seats") answer

/-- The signer lists the blame cases use for a committee: every set of its seats, seat
0 written twice, and seat 0 with an outsider. A repeat and an outsider add nobody. -/
def signerLists (c : Committee) : List (List Nat) :=
  -- All sets of seats, then the two odd lists.
  subsets (List.range c.seats) ++ [[0, 0], [0, outsider]]

/-- The executable cases for blame: each sample committee, each pair of signer lists
(sets of its seats, a repeat, an outsider), each sample pair of blocks, and the two documents as
two certificates, two finalizations, or one of each. Equal blocks, blocks on one
chain, blocks of rival committees and anything with a finalization must blame
nobody, whoever signed. -/
def conflictCases : List Case :=
  sampleCommittees.flatMap fun c =>
    -- Every list of signers for the first document.
    (signerLists c).flatMap fun signersA =>
      -- Every list for the second.
      (signerLists c).flatMap fun signersB =>
        -- Every pair of blocks.
        samplePairs.flatMap fun (name, view, a, b) =>
          -- Every pair of kinds.
          [(Kind.certificate, Kind.certificate), (Kind.finalization, Kind.finalization),
            (Kind.certificate, Kind.finalization)].map fun (kindA, kindB) =>
            -- The inputs, the two certificate answers, and the blame.
            ⟨Json.mkObj [("weights", toJson c.weights), ("quorum", toJson c.quorum),
              ("well_formed", toJson c.wellFormed),
              ("pair", toJson name), ("view", toJson (view.map blockJson)),
              ("kind_a", kindName kindA), ("a", blockJson a), ("signers_a", toJson signersA),
              ("kind_b", kindName kindB), ("b", blockJson b), ("signers_b", toJson signersB),
              ("a_certified", toJson (checkpointCertified c signersA)),
              ("b_certified", toJson (checkpointCertified c signersB)),
              ("shared_weight", toJson (wsum c.weight (sharedSeats c signersA signersB))),
              ("statement_conflict",
                checkJson toJson (statementConflict c view a signersA b signersB)),
              ("conflicting",
                checkJson toJson (conflictingSeats c view kindA a signersA kindB b signersB))],
              [("statementConflict", blameTag (statementConflict c view a signersA b signersB)),
               ("conflictingSeats",
                 blameTag (conflictingSeats c view kindA a signersA kindB b signersB))]⟩

/-- The records the chain-check cases use: nothing recorded, one block, and every
ordered pair of two different blocks, newest first. Pairs on rival chains are
included: the decision must answer for any record, not only one an honest seat
could have. -/
def sampleRecords : List (List Block) :=
  -- Empty, singles, then ordered pairs.
  [[]] ++ sampleBlocks.map (fun d => [d])
    ++ sampleBlocks.flatMap fun d => (sampleBlocks.filter fun e => e != d).map fun e => [d, e]

/-- The executable cases for the chain check of the record: each view, each record,
each sample block offered. A record that holds the offered block is a replay. -/
def recordCases : List Case :=
  sampleViews.flatMap fun (name, view) =>
    sampleRecords.flatMap fun record =>
      sampleBlocks.map fun b =>
        -- The inputs and the answer.
        ⟨Json.mkObj [("view_name", toJson name), ("view", toJson (view.map blockJson)),
          ("record", toJson (record.map blockJson)), ("block", blockJson b),
          ("answer", unitJson (recordAgrees view record b))],
          [("recordAgrees", checkTag (fun _ => "") (recordAgrees view record b))]⟩

/-- What a record ends up holding when offered three sample blocks in a given order
and each is kept only if the chain check accepts it: the executable cases for a
whole run. In the full view and in the view without block 3 (where a check can be
left waiting, and the block is then not kept): every order of every three different
blocks, and every block offered twice before another (a replay is kept again). -/
def signRunCases : List Case :=
  (sampleViews.filter fun (name, _) => name != "missing-1").flatMap fun (name, view) =>
    sampleBlocks.flatMap fun first =>
      sampleBlocks.flatMap fun second =>
        (sampleBlocks.filter fun b => b != first && b != second).map fun third =>
          -- The offers in order, and the contents kept, oldest first.
          ⟨Json.mkObj [("view_name", toJson name),
            ("offers", toJson ([first, second, third].map fun b => b.content)),
            ("signed", toJson ((signAll view [first, second, third]).reverse.map
              fun b => b.content))],
            [("signAll", "kept-" ++ toString (signAll view [first, second, third]).length)]⟩

/-- The executable cases for the fork decision: each view and each ordered pair of
sample blocks. -/
def forkCases : List Case :=
  sampleViews.flatMap fun (name, view) =>
    sampleBlocks.flatMap fun a =>
      sampleBlocks.map fun b =>
        -- The inputs and the answer.
        ⟨Json.mkObj [("view_name", toJson name), ("view", toJson (view.map blockJson)),
          ("a", blockJson a), ("b", blockJson b),
          ("answer", checkJson toJson (forkProof view a b))],
          [("forkProof", checkTag boolTag (forkProof view a b))]⟩

/-- The sample block with this content. -/
def sampleBlock (content : Nat) : Block :=
  -- Found by content; the default is never used for contents 1 to 11.
  (blockOf sampleBlocks content).getD ⟨0, 0, 0, [], none⟩

/-- The seats the seat cases use, as record, finalizations held and stopped epochs,
each by content: nothing at all; a finalization held and nothing reserved; a block
reserved and held; a high finalization that covers blocks under it, with nothing,
one and two blocks reserved; rivals held with and without a recorded stop; a rival
of the record held; a record on two chains; and seats of the committee block 5
named. -/
def sampleSeats : List Seat :=
  [([], [], []), ([], [1], []), ([1], [1], []), ([], [5], []), ([1], [5], []), ([3, 1], [5], []),
   ([1], [1, 2], [none]), ([], [1, 2], []), ([1], [2], []), ([2, 1], [6], []),
   ([], [7], []), ([7], [7, 9], [some 5])].map fun
    ((record, shown, stopped) : List Nat × List Nat × List (Option Nat)) =>
      -- Look each content up among the sample blocks.
      (⟨record.map sampleBlock, shown.map sampleBlock, stopped⟩ : Seat)

/-- The executable cases for a seat: each view, each sample seat, each sample block,
valid or not. Each case answers five decisions for the block: is it final for the
seat; does it conflict with what the seat knows; does being shown it stop the seat;
may the seat sign it; must the seat publish its finalization (with `valid` also
standing for "no block of the epoch under it breaks a rule"). -/
def seatCases : List Case :=
  sampleViews.flatMap fun (name, view) =>
    sampleSeats.flatMap fun seat =>
      sampleBlocks.flatMap fun b =>
        [true, false].map fun valid =>
          -- The seat after being shown the block.
          let after := present view seat b
          -- The inputs and the five answers.
          ⟨Json.mkObj [("view_name", toJson name), ("view", toJson (view.map blockJson)),
            ("seat", seatJson seat), ("block", blockJson b), ("valid", toJson valid),
            ("final_for", checkJson toJson (finalFor view seat.shown b)),
            ("conflicts", checkJson toJson (conflicts view seat.record seat.shown b)),
            ("stops", toJson (after.stoppedIn b.base && !seat.stoppedIn b.base)),
            ("after_shown", seatJson after),
            ("may_sign", signJson (maySign view seat valid b)),
            ("must_publish", toJson (mustPublish seat valid b)),
            ("must_publish_after_shown", toJson (mustPublish after valid b))],
            [("finalFor", checkTag boolTag (finalFor view seat.shown b)),
             ("conflicts", checkTag boolTag (conflicts view seat.record seat.shown b)),
             ("present", if after.stoppedIn b.base && !seat.stoppedIn b.base then "stops"
               else "no-new-stop"),
             ("maySign", signName (maySign view seat valid b)),
             ("mustPublish", boolTag (mustPublish seat valid b)),
             ("mustPublish", boolTag (mustPublish after valid b))]⟩

/-- The handoffs the committee cases draw from. Whether one is valid depends on the
rules it leaves, so the same handoff is valid in one place and not in another. -/
def sampleHandoffs : List Handoff :=
  -- To two parties; approved by seat 0.
  [⟨pairRule, [0]⟩,
   -- To four equal seats; approved by seats 0 and 1.
   ⟨fourRule, [0, 1]⟩,
   -- The same, approved by seat 0 alone.
   ⟨fourRule, [0]⟩,
   -- To a founder who outweighs two partners; approved by seats 0, 1 and 2.
   ⟨heavyRule, [0, 1, 2]⟩,
   -- Back to one seat, a forced removal of the others; approved by nobody.
   ⟨founderRule, []⟩,
   -- Back to one seat; approved by an outsider, twice.
   ⟨founderRule, [outsider, outsider]⟩,
   -- To rules the policy does not allow; approved by seat 0.
   ⟨looseRule, [0]⟩]

/-- The executable cases for one handoff: each of four rules being left and each
sample handoff. -/
def transferCases : List Case :=
  [founderRule, pairRule, fourRule, heavyRule].flatMap fun current =>
    sampleHandoffs.map fun handoff =>
      -- The inputs and the answer: the next rules or why there are none.
      ⟨Json.mkObj [("current", ruleJson current), ("handoff", handoffJson handoff),
        ("answer", checkJson ruleJson (handoffVerdict current handoff))],
        [("handoffVerdict", checkTag (fun _ => "") (handoffVerdict current handoff))]⟩

/-- Every list of at most `n` entries drawn from a pool, with repeats. -/
def listsUpTo {α : Type} (pool : List α) : Nat → List (List α)
  -- No entries allowed: the empty list.
  | 0 => [[]]
  -- The empty list, or one entry before a shorter list.
  | n + 1 => [[]] ++ pool.flatMap fun x => (listsUpTo pool n).map fun rest => x :: rest

/-- The executable cases for the committee of an epoch along one chain of handoffs:
every list of at most three sample handoffs and every epoch from 0 to 4 under the
sample root, and the same for at most one handoff under a root the policy does not
allow. -/
def committeeCases : List Case :=
  ((listsUpTo sampleHandoffs 3).map (fun handoffs => (sampleRoot, handoffs))
      ++ (listsUpTo sampleHandoffs 1).map (fun handoffs => (looseRule, handoffs))).flatMap
    fun (root, handoffs) =>
      (List.range 5).map fun epoch =>
        -- The inputs and the answer: the rules in force, a reject, or the handoff needed.
        ⟨Json.mkObj [("root", ruleJson root),
          ("handoffs", toJson (handoffs.map handoffJson)), ("epoch", toJson epoch),
          ("answer", checkJson ruleJson (ruleOf root handoffs epoch))],
          [("ruleOf", checkTag (fun _ => "") (ruleOf root handoffs epoch))]⟩

/-- The entries the verdict cases draw from, besides block 1 and block 2 under the
founder and block 1 with its handoff: block 7 on the root, which no sample document
names; block 3 on block 1 under the two parties block 1 named; and that block 3
with a handoff of its own to four seats. -/
def sampleEntries : List Accepted :=
  [plainOne, plainTwo, handedOver, ⟨7, none, 0, 1, none, founderRule, none⟩,
   ⟨3, some 1, 1, 2, some 1, pairRule, none⟩,
   ⟨3, some 1, 1, 2, some 1, pairRule, some fourRule⟩]

/-- Which line of `epochStart` answered, as the word the cases print. -/
def startBranch : Option Accepted → String
  -- No head.
  | none => "root"
  -- A head that ended its epoch, or one that did not.
  | some head => if head.next.isSome then "handoff" else "same"

/-- The executable cases for the epoch start a head gives its children: the root and
each sample entry, under two roots. The child is not an input. -/
def startCases : List Case :=
  [founderRule, fourRule].flatMap fun root =>
    ([none] ++ sampleEntries.map some).map fun head =>
      -- The inputs and the start and rules a child must name.
      ⟨Json.mkObj [("root", ruleJson root), ("head", optionJson acceptedJson head),
        ("base", optionJson toJson (epochStart root head).1),
        ("rule", ruleJson (epochStart root head).2)],
        [("epochStart", startBranch head)]⟩

/-- The blocks the verdict cases put in a document, all with content 20, as epoch
number, priority and heads; the epoch start is filled in from what the document
names. Three sit on the root: the right first block, one too high, one with the
wrong epoch number. Three sit on block 1: epoch number 0 at priority 2, epoch
number 1 at priority 2, and too high. Which of those is right depends on block 1's
entry. The last has two heads. -/
def judgeBlocks : List (Nat × Nat × List Nat) :=
  [(0, 1, []), (0, 2, []), (1, 1, []), (0, 2, [1]), (1, 2, [1]), (0, 3, [1]), (0, 2, [1, 2])]

/-- The epoch start and rules a document in the verdict cases may name: the root and
the founder; block 1 and the two parties; the root and the two parties, which no
head gives. -/
def judgeStarts : List (Option Nat × Rule) :=
  [(none, founderRule), (some 1, pairRule), (none, pairRule)]

/-- The handoffs a document in the verdict cases may carry: none; to two parties
approved by seat 0; the same approved by nobody; to rules the policy does not
allow. -/
def judgeHandoffs : List (Option Handoff) :=
  [none, some ⟨pairRule, [0]⟩, some ⟨pairRule, []⟩, some ⟨looseRule, [0]⟩]

/-- The accepted entries the verdict cases hand in: none; block 1 under the founder;
block 1 with a handoff to two parties; blocks 1 and 2 under the founder; and only
block 7, which no document names. -/
def judgeAccepted : List (List Accepted) :=
  [[], [plainOne], [handedOver], [plainOne, plainTwo],
   [⟨7, none, 0, 1, none, founderRule, none⟩]]

/-- The heads the rules look at in the block cases: the root; block 1 under the
founder; block 1 with its handoff; two heads; and none at all. -/
def blockHeads : List (List (Option Accepted)) :=
  [[none], [some plainOne], [some handedOver], [some plainOne, some plainTwo], []]

/-- The executable cases for the rules of one block: each of two rules, each list of
head entries, each sample block and each handoff. The answer is the first rule
broken, or none. -/
def blockCases : List Case :=
  [founderRule, pairRule].flatMap fun rule =>
    blockHeads.flatMap fun heads =>
      judgeBlocks.flatMap fun (epoch, priority, blockHeads) =>
        judgeHandoffs.map fun handoff =>
          -- The body, with the epoch start left at the root: the rules do not read it.
          let x : Body := ⟨⟨20, epoch, priority, blockHeads, none⟩, handoff⟩
          -- The inputs, the first rule broken, and the yes or no.
          ⟨Json.mkObj [("rule", ruleJson rule),
            ("heads", toJson (heads.map fun head => optionJson acceptedJson head)),
            ("body", bodyJson x),
            ("broken", toJson (brokenName (bodyBroken rule heads x))),
            ("valid", toJson (blockValid rule heads x))],
            [("bodyBroken", brokenName (bodyBroken rule heads x)),
             ("blockValid", boolTag (blockValid rule heads x))]⟩

/-- One verdict case: the inputs, the answer, and for a finalization document whose
hang point is at hand whether its segment hangs together. -/
def judgeCase (name : String) (log : Nat) (root : Rule) (accepted : List Accepted)
    (doc : Document) : Case :=
  -- The block its segment hangs from, if that is the root or an entry at hand.
  let hung : Option (Option Accepted) :=
    match doc.hangsFrom with
    | none => some none
    | some under_ => (entryFor accepted under_).map some
  -- Whether the segment decision is run in this case.
  let segment : Option Bool :=
    match doc.kind, hung with
    | .finalization, some entry => some (segmentValid root entry doc)
    | _, _ => none
  ⟨Json.mkObj [("name", toJson name), ("log", toJson log), ("root", ruleJson root),
    ("accepted", toJson (accepted.map acceptedJson)), ("document", documentJson doc),
    ("segment_valid", optionJson toJson segment),
    ("answer", verdictJson (judge log root accepted doc))],
    [("judge", verdictTag (judge log root accepted doc))]
      ++ (match segment with
        | some valid => [("segmentValid", boolTag valid)]
        | none => [])⟩

/-- The shapes of finalization document the verdict cases use: a name, the block the
segment hangs from, the bodies carried (content, epoch number, priority, heads,
handoff), and the block (epoch number, priority, heads). -/
def finalizationShapes : List (String × Option Nat
    × List (Nat × Nat × Nat × List Nat × Option Handoff) × (Nat × Nat × List Nat)) :=
  [("on-root", none, [], (0, 1, [])),
   ("on-root-too-high", none, [], (0, 2, [])),
   ("on-block", some 1, [], (0, 2, [1])),
   ("on-block-next-epoch", some 1, [], (1, 2, [1])),
   ("through-body", some 1, [(21, 1, 2, [1], none)], (1, 3, [21])),
   ("through-body-old-epoch", some 1, [(21, 0, 2, [1], none)], (0, 3, [21])),
   ("body-missing", some 1, [], (1, 3, [21])),
   ("body-too-high", some 1, [(21, 1, 3, [1], none)], (1, 4, [21])),
   ("on-handoff-body", some 1, [(21, 1, 2, [1], some ⟨fourRule, [0, 1]⟩)], (1, 3, [21])),
   ("two-heads", none, [(21, 0, 1, [], none), (22, 0, 1, [], none)], (0, 2, [21, 22])),
   ("root-segment-on-a-block", none, [], (0, 2, [1])),
   ("unrelated-body", none, [(21, 0, 5, [], none)], (0, 1, [])),
   ("unrelated-valid-body", some 1, [(21, 1, 2, [1], none), (22, 1, 2, [1], none)],
     (1, 3, [21]))]

/-- The reviewers' inputs and the other adversarial documents, by name, each with
the log it is judged in, the root, the accepted entries and the document. -/
def adversarialCases : List (String × Nat × Rule × List Accepted × Document) :=
  let four1 : Accepted := ⟨1, none, 0, 1, none, fourRule, none⟩
  let four2 : Accepted := ⟨2, none, 0, 1, none, fourRule, none⟩
  -- One seat's two-head block that claims the founder's committee, under a root of four.
  let outsider2 := certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0]
  let outsiderFin := finalizationOf 109 ⟨9, 0, 2, [1, 2], none⟩ none founderRule [0] (some 1) []
  -- A two-head block that names a handoff block (50) nobody accepted as its start.
  let fabricated := certificateOf 110 ⟨9, 1, 2, [1, 50], some 50⟩ none founderRule [0]
  -- A child of the terminal block 1 that stays under the retired founder.
  let retired := certificateOf 105 ⟨5, 0, 2, [1], none⟩ none founderRule [0]
  let retiredFin := finalizationOf 105 ⟨5, 0, 2, [1], none⟩ none founderRule [0] (some 1) []
  [("outsider-two-heads-nothing-held", sampleLog, fourRule, [], outsider2),
   ("outsider-two-heads-one-head-held", sampleLog, fourRule, [four1], outsider2),
   ("outsider-two-heads-both-heads-held", sampleLog, fourRule, [four1, four2], outsider2),
   ("outsider-two-heads-as-finalization-unheld", sampleLog, fourRule, [], outsiderFin),
   ("outsider-two-heads-as-finalization-held", sampleLog, fourRule, [four1], outsiderFin),
   ("real-committee-two-heads", sampleLog, fourRule, [four1, four2],
     certificateOf 109 ⟨9, 0, 2, [1, 2], none⟩ none fourRule [0, 1, 2]),
   ("fabricated-start-one-head-held", sampleLog, fourRule, [four1], fabricated),
   ("fabricated-start-both-heads-held", sampleLog, fourRule,
     [four1, ⟨50, none, 0, 1, none, fourRule, none⟩], fabricated),
   ("retired-key-old-epoch-child", sampleLog, sampleRoot, [handedOver], retired),
   ("retired-key-old-epoch-finalization", sampleLog, sampleRoot, [handedOver], retiredFin),
   ("retired-key-under-new-name", sampleLog, sampleRoot, [handedOver],
     certificateOf 105 ⟨5, 0, 2, [1], some 1⟩ none pairRule [0]),
   ("new-committee-old-epoch-number", sampleLog, sampleRoot, [handedOver],
     certificateOf 105 ⟨5, 0, 2, [1], some 1⟩ none pairRule [0, 1]),
   ("new-committee-any-epoch-number-right-start", sampleLog, sampleRoot, [handedOver],
     certificateOf 105 ⟨5, 1, 2, [1], some 1⟩ none pairRule [0, 1]),
   ("signed-for-another-log", sampleLog, sampleRoot, [],
     ⟨101, .certificate, 78, ⟨1, 0, 1, [], none⟩, none, founderRule, [0], none, []⟩),
   ("finalization-for-another-log", sampleLog, sampleRoot, [],
     ⟨101, .finalization, 78, ⟨1, 0, 1, [], none⟩, none, founderRule, [0], none, []⟩),
   ("claims-rules-outside-the-policy", sampleLog, sampleRoot, [],
     certificateOf 101 ⟨1, 0, 1, [], none⟩ none looseRule [0, 1]),
   ("root-outside-the-policy", sampleLog, looseRule, [],
     certificateOf 101 ⟨1, 0, 1, [], none⟩ none looseRule [0, 1]),
   ("repeated-signer", sampleLog, sampleRoot, [handedOver],
     certificateOf 102 ⟨2, 1, 2, [1], some 1⟩ none pairRule [0, 0]),
   ("weighted-committee-heavy-seat-and-one", sampleLog, heavyRule, [],
     certificateOf 101 ⟨1, 0, 1, [], none⟩ none heavyRule [0, 2]),
   ("weighted-committee-two-light-seats", sampleLog, heavyRule, [],
     certificateOf 101 ⟨1, 0, 1, [], none⟩ none heavyRule [1, 2]),
   ("handoff-approved-by-three-of-four", sampleLog, fourRule, [],
     certificateOf 101 ⟨1, 0, 1, [], none⟩ (some ⟨heavyRule, [0, 1, 3]⟩) fourRule [0, 1, 2]),
   ("same-head-twice", sampleLog, sampleRoot, [plainOne],
     certificateOf 103 ⟨9, 0, 2, [1, 1], none⟩ none founderRule [0])]

/-- The executable cases for the verdict. Certificates: each block, each named epoch
start, each handoff, nobody or seat 0 or seats 0 and 1 as signers, each list of
accepted entries. Finalization documents: each shape, each named epoch start, the
same signers and entries. Then the adversarial documents by name. Every answer and
every reason the verdict gives appears (`coverage` checks it). -/
def judgeCases : List Case :=
  (judgeBlocks.flatMap fun (epoch, priority, heads) =>
      judgeStarts.flatMap fun (base, rule) =>
        judgeHandoffs.flatMap fun handoff =>
          [[], [0], [0, 1]].flatMap fun signers =>
            judgeAccepted.map fun accepted =>
              -- A certificate at an address nothing reads.
              judgeCase "" sampleLog sampleRoot accepted
                (certificateOf 500 ⟨20, epoch, priority, heads, base⟩ handoff rule signers))
    ++ (finalizationShapes.flatMap fun (name, hangsFrom, bodies, (epoch, priority, heads)) =>
      judgeStarts.flatMap fun (base, rule) =>
        [[], [0], [0, 1]].flatMap fun signers =>
          judgeAccepted.map fun accepted =>
            -- A finalization document with its segment, every body naming the same start.
            judgeCase name sampleLog sampleRoot accepted
              (finalizationOf 500 ⟨20, epoch, priority, heads, base⟩ none rule signers hangsFrom
                (bodies.map fun (content, bodyEpoch, bodyPriority, bodyHeads, bodyHandoff) =>
                  ⟨⟨content, bodyEpoch, bodyPriority, bodyHeads, base⟩, bodyHandoff⟩)))
    ++ adversarialCases.map fun (name, log, root, accepted, doc) =>
      judgeCase name log root accepted doc

/-- The entries of a list at the given places. -/
def pick {α : Type} (pool : List α) (places : List Nat) : List α :=
  -- Skip a place the list does not have.
  places.filterMap fun place => pool[place]?

/-- One read case: the rows, the anchor, the limit (null for the whole read), and
what the reader is told. -/
def readCase (held : List Held) (anchor : Option Nat) (limit : Option Nat) : Case :=
  -- The part above the anchor: the whole read, or a look of at most `limit` steps.
  let r := match limit with
    | none => read held anchor
    | some steps => readUpTo held steps true anchor
  -- What may be pinned, among the three blocks that are ever read.
  let pins := [1, 3, 4].map fun content => mayPin held anchor content
  ⟨Json.mkObj [("held", toJson (held.map heldJson)), ("anchor", optionJson toJson anchor),
    ("limit", optionJson toJson limit),
    ("below", toJson (readBelow held anchor)), ("chain", toJson r.chain),
    ("state", endName r.state), ("all", toJson (readAll held anchor)),
    ("may_pin", toJson ([1, 3, 4].filter fun content => mayPin held anchor content)),
    ("pin_target", optionJson toJson (pinTarget held anchor))],
    [("read", endName r.state)] ++ pins.map fun pin => ("mayPin", boolTag pin)⟩

/-- The executable cases for the read: every set of the ten sample rows, read from
the root, from block 1 and from block 3; then the chain 1, 3, 4 looked at with every
limit from 0 to 4, where a small limit answers "more". Sets that hold block 4 as an
accepted row and as a row of a finalization are the one-content cases; sets with
rows 7 and 8 halt above a block that is not accepted. -/
def readCases : List Case :=
  ((subsets (List.range sampleHeld.length)).flatMap fun places =>
      [none, some 1, some 3].map fun anchor => readCase (pick sampleHeld places) anchor none)
    ++ (List.range 5).map fun limit => readCase (pick sampleHeld [0, 2, 3]) none (some limit)

/-- The executable cases for the access-control door: every set of keys 0 to 2 as
the node's copy of the committee, and every set of 0, 1 and the outsider as the
document's signers. -/
def acpCases : List Case :=
  (subsets [0, 1, 2]).flatMap fun projection =>
    (subsets [0, 1, outsider]).map fun signers =>
      -- A document with those signers; only the signers are read.
      let doc := certificateOf 500 ⟨20, 0, 1, [], none⟩ none founderRule signers
      -- The inputs and whether the door lets it through.
      ⟨Json.mkObj [("projection", toJson projection), ("signers", toJson signers),
        ("admits", toJson (acpAdmits projection doc))],
        [("acpAdmits", boolTag (acpAdmits projection doc))]⟩

/-- Every subcommand with its cases. -/
def allCases : List (String × List Case) :=
  [("handoff-cases", handoffCases), ("certified-cases", certifiedCases),
   ("rule-cases", ruleCases), ("walk-cases", walkCases), ("conflict-cases", conflictCases),
   ("record-cases", recordCases), ("signrun-cases", signRunCases), ("fork-cases", forkCases),
   ("seat-cases", seatCases), ("transfer-cases", transferCases),
   ("committee-cases", committeeCases), ("start-cases", startCases),
   ("block-cases", blockCases), ("judge-cases", judgeCases), ("read-cases", readCases),
   ("acp-cases", acpCases)]

/-- Every decision with every branch it can take, as the cases tag them. A branch
that a theorem rules out is not listed: the chain check, the fork decision and the
seat's two checks never reject (`sameChain_never_rejects`, `forkProof_never_rejects`)
and only ever need a block; a handoff verdict never needs an input
(`handoffVerdict_never_needs`). -/
def coverageSpec : List (String × List String) :=
  [("handoffValid", ["true", "false"]),
   ("checkpointCertified", ["true", "false"]),
   ("Rule.wellFormed", ["ok", "no-seats", "zero-weight", "wrong-quorum", "approval-zero",
     "approval-unreachable"]),
   ("descend", ["reached", "ended", "missing"]),
   ("statementConflict", ["accept:nobody", "accept:seats", "need:block"]),
   ("conflictingSeats", ["accept:nobody", "accept:seats", "need:block"]),
   ("recordAgrees", ["accept:", "reject:rival-chain", "need:block"]),
   ("signAll", ["kept-1", "kept-2", "kept-3"]),
   ("forkProof", ["accept:true", "accept:false", "need:block"]),
   ("finalFor", ["accept:true", "accept:false", "need:block"]),
   ("conflicts", ["accept:true", "accept:false", "need:block"]),
   ("present", ["stops", "no-new-stop"]),
   ("maySign", ["sign", "wait:not-final", "wait:parent-unsigned", "wait:block", "stop:stopped",
     "stop:invalid-block", "stop:rival-chain"]),
   ("mustPublish", ["true", "false"]),
   ("handoffVerdict", ["accept:", "reject:malformed-rule", "reject:unapproved"]),
   ("ruleOf", ["accept:", "reject:malformed-rule", "reject:unapproved", "need:handoff"]),
   ("epochStart", ["root", "handoff", "same"]),
   ("bodyBroken", ["none", "two-heads", "bad-priority", "bad-epoch", "malformed-rule",
     "unapproved"]),
   ("blockValid", ["true", "false"]),
   ("segmentValid", ["true", "false"]),
   ("judge", ["accept", "evidence:none", "evidence:two-heads", "evidence:bad-priority",
     "evidence:bad-epoch", "evidence:malformed-rule", "evidence:unapproved",
     "reject:malformed-rule", "reject:other-log", "reject:no-quorum",
     "reject:wrong-epoch-start", "reject:broken-segment", "need"]),
   ("read", ["complete", "halted", "more"]),
   ("mayPin", ["true", "false"]),
   ("acpAdmits", ["true", "false"])]

/-- Every tag of every case, in one list. -/
def allTags : List (String × String) :=
  -- The tags of each case of each subcommand.
  allCases.flatMap fun (_, cases) => cases.flatMap fun c => c.tags

/-- The self-check of the cases: for each decision, how many printed cases took each
of its branches. A zero is a branch no case exercises. -/
def coverage : List (String × List (String × Nat)) :=
  coverageSpec.map fun (decision, branches) =>
    -- Count the cases tagged with this decision and branch.
    (decision, branches.map fun branch =>
      (branch, (allTags.filter fun tag => tag.1 == decision && tag.2 == branch).length))

/-- The tags some case carries that `coverageSpec` does not list: a branch that was
thought impossible, or a decision missing from the list. It must be empty. -/
def strayTags : List (String × String) :=
  (allTags.filter fun tag =>
    -- Not listed under its decision.
    !(coverageSpec.any fun (decision, branches) => decision == tag.1 && branches.contains tag.2)
  ).eraseDups

/-- Print the cases of one decision as a JSON array. The subcommands are the names
in `allCases`. ProtocolCases.lean is the program that calls this. -/
def main (args : List String) : IO Unit := do
  -- Find the subcommand among the names.
  match args with
  | [name] =>
    match allCases.lookup name with
    -- Print its cases.
    | some cases => IO.println (casesJson cases).compress
    -- An unknown name.
    | none =>
      throw <| IO.userError <| "usage: checkpoint <"
        ++ " | ".intercalate (allCases.map fun (known, _) => known) ++ ">"
  -- No name, or too many words.
  | _ =>
    throw <| IO.userError <| "usage: checkpoint <"
      ++ " | ".intercalate (allCases.map fun (known, _) => known) ++ ">"

end Checkpoint
