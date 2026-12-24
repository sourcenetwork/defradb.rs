import Lean

/-!
The decisions behind the exactly-one-winner design, as pure functions.

An ordinary document block cannot be evidence of cheating. One honest writer can
sign two sibling blocks on one document: two transactions that start from the same
head and touch different fields both commit. So the evidence is a separate signed
protocol statement. A statement names its author, the epoch it is signed under, the
domain it speaks in (the resource or slot), its position in the author's stream for that
domain, and a commitment to what it says. Two statements by one author at one
position of one domain that say different things are a fork proof, and nothing else
is.

A vote is a statement whose domain is the slot and whose position is fixed, so a
witness has exactly one place to vote in a slot. Two votes by one witness for rival
claims are then a fork proof wherever the witness put them in its other writing.

A committee gives each seat a voting weight, and a quorum is a weight, not a head
count: holdings in a company differ. A certificate weighs the seats of one
committee that voted for one claim in one slot of one epoch. A seat is a number
below the committee size, so no seat is weighed twice and no outsider is weighed at
all. Two certified rival claims convict seats weighing at least
`2 * quorum - total` of voting twice, for every committee, and if such seats weigh at
most `f` and `total + f < 2 * quorum` there is at most one certified claim. Blame
needs two DIFFERENT claims: a certificate compared with itself convicts nobody. A
committee of one seat with quorum one is an authority; the same theorems cover it.

The quorum is not chosen per committee. `quorumOf` is the one policy: the smallest
weight strictly above two thirds of the total. A committee that follows it is
`wellFormed`, and then liars weighing under a third can never certify a second
claim. With equal seats it is the engine's head-count quorum. With one, two or three
equal seats it is everyone: one unreachable seat stops the committee, and no seat
can be removed without its own vote. That is a stated limit, not a defect of the
arithmetic. With weights 3 and 1 the heavy seat decides alone.

The `epoch` of a statement names the COMMITTEE it is signed under, not a count of
epochs: Checkpoint.lean fills it with the identity of the committee (the root, or
the digest of the handoff that named it), so a seat number of one committee is
never taken for the same seat number of another.

Signature checking is a boundary: every statement here has already passed
`verify_block_signature` in crates/database/db/src/block/verify.rs. Nothing in the
code builds a statement, a vote or a certificate yet; the cases this file defines,
printed by ProtocolCases.lean, are for the functions that will. Its subcommands are
`fork-cases`, `certificate-cases` and `policy-cases`; `coverage` counts, for each
decision, the printed cases that took each of its branches.
-/
namespace ProtocolStatement

open Lean

/-- A verified protocol statement. Every field is a number standing for an
identifier or a commitment. -/
structure Statement where
  -- Who signed it.
  author : Nat
  -- The committee or key set it is signed under, as a number that names that
  -- committee and no other: two committees never share it, even when they have the
  -- same weights or follow one another under the same count.
  epoch : Nat
  -- The resource or slot it speaks in.
  domain : Nat
  -- Its place in the author's stream for that domain.
  position : Nat
  -- A commitment to what it says.
  payload : Nat
  deriving DecidableEq, Repr

/-- Two statements are a fork: one author, one epoch, one domain, one position, and
two different things said. -/
def IsFork (a b : Statement) : Prop :=
  -- The same author, in the same epoch and domain, at the same position.
  a.author = b.author ∧ a.epoch = b.epoch ∧ a.domain = b.domain ∧ a.position = b.position
    -- And the two say different things.
    ∧ a.payload ≠ b.payload

/-- Whether two statements are a fork can be computed. -/
instance (a b : Statement) : Decidable (IsFork a b) := by
  -- It is a conjunction of equalities on numbers.
  unfold IsFork; infer_instance

/-- The decision the code makes: is this pair of statements a fork proof? -/
def forkProof (a b : Statement) : Bool := decide (IsFork a b)

/-- The order of the two statements does not matter. -/
theorem isFork_comm (a b : Statement) : IsFork a b ↔ IsFork b a := by
  -- Each direction turns every equality around.
  constructor <;> intro ⟨h1, h2, h3, h4, h5⟩ <;>
    exact ⟨h1.symm, h2.symm, h3.symm, h4.symm, fun h => h5 h.symm⟩

/-- The decision gives the same answer for either order. -/
theorem forkProof_comm (a b : Statement) : forkProof a b = forkProof b a := by
  -- The two propositions are equivalent, so their decisions agree.
  simp only [forkProof]; exact decide_eq_decide.mpr (isFork_comm a b)

/-- A statement shown twice is no proof: replaying it convicts nobody. -/
theorem replay_is_no_fork (a : Statement) : ¬ IsFork a a := by
  -- The payload cannot differ from itself.
  intro ⟨_, _, _, _, h⟩; exact h rfl

/-- Statements at different positions are no proof. Ordinary writing by one author,
each at its own position, never convicts it. -/
theorem other_position_is_no_fork (a b : Statement) (h : a.position ≠ b.position) :
    ¬ IsFork a b := by
  -- A fork needs the same position.
  intro ⟨_, _, _, hp, _⟩; exact h hp

/-- Statements in different domains are no proof: a statement about one resource
cannot be turned against its author in another. -/
theorem other_domain_is_no_fork (a b : Statement) (h : a.domain ≠ b.domain) :
    ¬ IsFork a b := by
  -- A fork needs the same domain.
  intro ⟨_, _, hd, _, _⟩; exact h hd

/-- Statements by different authors are no proof. -/
theorem other_author_is_no_fork (a b : Statement) (h : a.author ≠ b.author) :
    ¬ IsFork a b := by
  -- A fork needs the same author.
  intro ⟨ha, _, _, _, _⟩; exact h ha

/-- An author that decides what it says at each position once, and signs only that,
is never convicted. `said` is its durable record. -/
theorem honest_author_is_never_forked (said : Nat → Nat → Nat → Nat) (a b : Statement)
    (ha : a.payload = said a.epoch a.domain a.position)
    (hb : b.payload = said b.epoch b.domain b.position) : ¬ IsFork a b := by
  -- Same epoch, domain and position give the same record, so the same payload.
  intro ⟨_, he, hd, hp, hne⟩; exact hne (by rw [ha, hb, he, hd, hp])

/-- Statements under different epochs are no proof: what a key signed under a
retired committee cannot be turned against a seat of the current one. -/
theorem other_epoch_is_no_fork (a b : Statement) (h : a.epoch ≠ b.epoch) :
    ¬ IsFork a b := by
  -- A fork needs the same epoch.
  intro ⟨_, he, _, _, _⟩; exact h he

/-- A seat's vote: its seat on the committee, the committee's epoch, the slot, and
the claim it names. -/
structure Vote where
  -- The seat, a number below the committee size, counted from zero.
  seat : Nat
  -- The epoch of the committee the vote is cast under.
  epoch : Nat
  -- The slot being decided.
  slot : Nat
  -- The claim the vote names.
  claim : Nat
  deriving DecidableEq, Repr

/-- The one position a seat has for its vote in a slot. -/
def votePosition : Nat := 0

/-- A vote as a statement: the epoch and slot are its scope, the position is fixed,
and the claim is what it says. -/
def voteStatement (v : Vote) : Statement :=
  -- One place per seat per epoch and slot.
  ⟨v.seat, v.epoch, v.slot, votePosition, v.claim⟩

/-- Two votes by one seat in one epoch and slot for different claims are a fork
proof. -/
theorem double_vote_is_fork (v w : Vote) (hw : v.seat = w.seat) (he : v.epoch = w.epoch)
    (hs : v.slot = w.slot) (hc : v.claim ≠ w.claim) :
    IsFork (voteStatement v) (voteStatement w) :=
  -- Author, epoch, domain and position agree by construction; the claims differ.
  ⟨hw, he, hs, rfl, hc⟩

/-- A fork proof made of two votes is a double vote and nothing else. -/
theorem fork_of_votes_is_double_vote (v w : Vote)
    (h : IsFork (voteStatement v) (voteStatement w)) :
    v.seat = w.seat ∧ v.epoch = w.epoch ∧ v.slot = w.slot ∧ v.claim ≠ w.claim :=
  -- Read the four facts back out of the fork.
  ⟨h.1, h.2.1, h.2.2.1, h.2.2.2.2⟩

/-- A vote cast under another epoch's committee is never half of a fork proof
against a vote in this one. -/
theorem other_epoch_vote_is_no_fork (v w : Vote) (h : v.epoch ≠ w.epoch) :
    ¬ IsFork (voteStatement v) (voteStatement w) :=
  -- A fork needs the same epoch.
  fun f => h f.2.1

/-- A committee: one voting weight per seat, in seat order, and the weight a
decision needs. Company governance is the case in mind: holdings differ, so a
quorum is a weight and not a head count. -/
structure Committee where
  -- The weight of each seat; seat `i` is entry `i`.
  weights : List Nat
  -- The weight of votes a claim needs.
  quorum : Nat
  deriving DecidableEq, Repr

/-- The number of seats. -/
def Committee.seats (c : Committee) : Nat := c.weights.length

/-- The weight of a seat; a number that is not a seat weighs nothing. -/
def Committee.weight (c : Committee) (seat : Nat) : Nat := c.weights.getD seat 0

/-- The weights of a list of seats, added up. -/
def wsum (w : Nat → Nat) : List Nat → Nat
  -- No seats weigh nothing.
  | [] => 0
  -- One seat's weight plus the rest.
  | x :: xs => w x + wsum w xs

/-- The weight of the whole committee. -/
def Committee.total (c : Committee) : Nat := wsum c.weight (List.range c.seats)

/-- Whether seat `w` voted for `claim` in `slot` under `epoch` among `votes`. -/
def voted (votes : List Vote) (epoch slot claim w : Nat) : Bool :=
  -- Some vote carries exactly this seat, epoch, slot and claim.
  votes.any fun v => v.seat == w && v.epoch == epoch && v.slot == slot && v.claim == claim

/-- The seats of the committee that voted for `claim` in `slot` under `epoch`. -/
def voters (c : Committee) (epoch slot claim : Nat) (votes : List Vote) : List Nat :=
  -- Walk the seats, each once, and keep the ones that voted.
  (List.range c.seats).filter (voted votes epoch slot claim)

/-- The decision the code makes: do these votes certify `claim` in `slot` under
`epoch`? A committee with no quorum set certifies nothing. -/
def certified (c : Committee) (epoch slot claim : Nat) (votes : List Vote) : Bool :=
  -- The quorum is set, and the seats that voted for the claim weigh at least it.
  decide (0 < c.quorum ∧ c.quorum ≤ wsum c.weight (voters c epoch slot claim votes))

/-- The seats that voted for both of two DIFFERENT claims: the double voters. One
claim compared with itself is no conflict, and then nobody is named. -/
def equivocators (c : Committee) (epoch slot c1 c2 : Nat) (votes : List Vote) : List Nat :=
  -- The same claim twice blames nobody.
  if c1 = c2 then []
  -- Two claims: walk the seats, each once, and keep the ones that voted for both.
  else (List.range c.seats).filter fun w =>
    voted votes epoch slot c1 w && voted votes epoch slot c2 w

/-- Comparing a claim with itself blames nobody, however many seats voted for it. -/
theorem same_claim_blames_nobody (c : Committee) (epoch slot claim : Nat) (votes : List Vote) :
    equivocators c epoch slot claim claim votes = [] := by
  -- The first line of the definition.
  simp [equivocators]

/-- Every seat blamed voted for two different claims in one slot of one epoch. -/
theorem equivocator_voted_twice (c : Committee) (epoch slot c1 c2 : Nat) (votes : List Vote)
    (w : Nat) (h : w ∈ equivocators c epoch slot c1 c2 votes) :
    c1 ≠ c2 ∧ w < c.seats ∧ voted votes epoch slot c1 w = true
      ∧ voted votes epoch slot c2 w = true := by
  -- Are the two claims the same?
  by_cases hc : c1 = c2
  -- Yes: then nobody is blamed, so `w` is not.
  · simp [equivocators, hc] at h
  -- No: `w` came from the range of seats and passed both tests.
  · simp [equivocators, hc] at h
    exact ⟨hc, h.1, h.2.1, h.2.2⟩

/-- Every counted voter holds a seat: an outsider's vote counts for nothing. -/
theorem voter_holds_a_seat (c : Committee) (epoch slot claim : Nat) (votes : List Vote)
    (w : Nat) (h : w ∈ voters c epoch slot claim votes) : w < c.seats := by
  -- A kept element came from the range of seats.
  exact List.mem_range.mp (List.mem_filter.mp h).1

/-- A committee with no quorum set certifies nothing. -/
theorem no_quorum_certifies_nothing (c : Committee) (epoch slot claim : Nat)
    (votes : List Vote) (h : c.quorum = 0) : certified c epoch slot claim votes = false := by
  -- The first half of the decision is false.
  simp [certified, h]

/-- Some of the seats never weigh more than all of them. -/
theorem wsum_filter_le (w : Nat → Nat) (l : List Nat) (p : Nat → Bool) :
    wsum w (l.filter p) ≤ wsum w l := by
  -- By induction on the list.
  induction l with
  -- Nothing to weigh in an empty list.
  | nil => simp [wsum]
  -- One more seat: it is kept or it is not.
  | cons x xs ih => cases hp : p x <;> simp [List.filter_cons, hp, wsum] <;> omega

/-- The seats that voted for a claim never weigh more than the committee: repeating
a vote adds nothing. -/
theorem voters_at_most_total (c : Committee) (epoch slot claim : Nat) (votes : List Vote) :
    wsum c.weight (voters c epoch slot claim votes) ≤ c.total :=
  -- The voters are some of the seats.
  wsum_filter_le c.weight (List.range c.seats) (voted votes epoch slot claim)

/-- Weighing two properties over one list: those with the first plus those with the
second weigh at most the whole list plus those with both. -/
theorem wsum_overlap (w : Nat → Nat) (l : List Nat) (p q : Nat → Bool) :
    wsum w (l.filter p) + wsum w (l.filter q)
      ≤ wsum w l + wsum w (l.filter fun x => p x && q x) := by
  -- By induction on the list.
  induction l with
  -- Nothing to weigh in an empty list.
  | nil => simp [wsum]
  -- One more seat: look at which of the two properties it has.
  | cons x xs ih =>
    -- Each of the four cases adds the same weight to both sides, or less to the left.
    cases hp : p x <;> cases hq : q x <;> simp [List.filter_cons, hp, hq, wsum] <;> omega

/-- The votes for two claims overlap in seats weighing at least the two tallies less
the committee's weight, and every seat in the overlap is a double voter. -/
theorem voters_overlap (c : Committee) (epoch slot c1 c2 : Nat) (votes : List Vote)
    (hne : c1 ≠ c2) :
    wsum c.weight (voters c epoch slot c1 votes) + wsum c.weight (voters c epoch slot c2 votes)
      ≤ c.total + wsum c.weight (equivocators c epoch slot c1 c2 votes) := by
  -- The claims differ, so the double voters are the seats that pass both tests.
  simp only [equivocators, hne, if_false]
  -- Weigh the two properties over the range of seats.
  exact wsum_overlap c.weight (List.range c.seats) (voted votes epoch slot c1)
    (voted votes epoch slot c2)

/-- Accountability. If two different claims are both certified in one slot of one
epoch, the seats that voted for both weigh at least twice the quorum less the
committee's weight. It holds for every committee and every quorum, however many
seats lie. -/
theorem two_certificates_convict (c : Committee) (epoch slot c1 c2 : Nat)
    (votes : List Vote) (hne : c1 ≠ c2)
    (h1 : certified c epoch slot c1 votes = true)
    (h2 : certified c epoch slot c2 votes = true) :
    2 * c.quorum ≤ c.total + wsum c.weight (equivocators c epoch slot c1 c2 votes) := by
  -- Each certificate is a quorum of weight.
  have a := (of_decide_eq_true h1).2
  have b := (of_decide_eq_true h2).2
  -- The two sets of voters overlap in double voters.
  have o := voters_overlap c epoch slot c1 c2 votes hne
  -- Arithmetic.
  omega

/-- Agreement. If the double voters weigh at most `f` and the committee's weight
plus `f` is less than twice the quorum, two different claims are never both
certified. -/
theorem one_winner (c : Committee) (f epoch slot c1 c2 : Nat) (votes : List Vote)
    (hne : c1 ≠ c2)
    (hf : wsum c.weight (equivocators c epoch slot c1 c2 votes) ≤ f)
    (hq : c.total + f < 2 * c.quorum)
    (h1 : certified c epoch slot c1 votes = true) :
    certified c epoch slot c2 votes = false := by
  -- Suppose the second claim were certified too.
  cases h2 : certified c epoch slot c2 votes with
  -- It is not: done.
  | false => rfl
  -- It is: the two certificates convict more weight than `f` allows.
  | true =>
    -- Accountability gives the lower bound on the double voters' weight.
    have a := two_certificates_convict c epoch slot c1 c2 votes hne h1 h2
    -- Which contradicts the two bounds.
    omega

/-! ## The quorum policy -/

/-- The weights of a list added up. -/
def sumWeights : List Nat → Nat
  -- No weights add to nothing.
  | [] => 0
  -- One weight plus the rest.
  | w :: ws => w + sumWeights ws

/-- The quorum policy, one formula for every committee: the smallest weight strictly
above two thirds of the total. -/
def quorumOf (weights : List Nat) : Nat :=
  -- Two thirds of the total, rounded down, and one more.
  2 * sumWeights weights / 3 + 1

/-- A committee the policy allows: it has a seat, every seat weighs at least 1, and
its quorum is the policy's. This is what a root or a handoff must name. -/
def Committee.wellFormed (c : Committee) : Bool :=
  -- Not empty; no weightless seat; the quorum is the formula's.
  !c.weights.isEmpty && c.weights.all (fun w => decide (1 ≤ w)) && c.quorum == quorumOf c.weights

/-- Weighing a list shifted by one place is weighing with the shifted weights. -/
theorem wsum_map_succ (w : Nat → Nat) (l : List Nat) :
    wsum w (l.map Nat.succ) = wsum (fun i => w (i + 1)) l := by
  -- By induction on the list.
  induction l with
  -- Nothing to weigh.
  | nil => rfl
  -- One more entry: the same weight on both sides, then the rest.
  | cons x xs ih => simp [wsum, ih]

/-- Weighing every seat once adds up the list of weights. -/
theorem wsum_range_eq_sum (weights : List Nat) :
    wsum (fun i => weights.getD i 0) (List.range weights.length) = sumWeights weights := by
  -- By induction on the weights.
  induction weights with
  -- No seats: nothing on either side.
  | nil => rfl
  -- One more seat at the front: seat 0, then the others shifted by one.
  | cons x xs ih =>
    -- The seats are 0 and then each old seat plus one.
    rw [List.length_cons, List.range_succ_eq_map, wsum, wsum_map_succ]
    -- Seat 0 weighs `x`; seat `i + 1` weighs what seat `i` weighed before.
    simpa [sumWeights] using ih

/-- The committee's weight is its weights added up. -/
theorem Committee.total_eq_sum (c : Committee) : c.total = sumWeights c.weights := by
  -- Open the names: every seat weighed once.
  unfold Committee.total Committee.seats
  -- A seat's weight is its entry in the list.
  exact wsum_range_eq_sum c.weights

/-- Seats that each weigh at least 1 weigh at least as much as there are of them. -/
theorem length_le_sumWeights (weights : List Nat)
    (h : weights.all (fun w => decide (1 ≤ w)) = true) : weights.length ≤ sumWeights weights := by
  -- By induction on the weights.
  induction weights with
  -- No seats: nothing to show.
  | nil => simp [sumWeights]
  -- One more seat weighs at least 1.
  | cons x xs ih =>
    -- Read the test for the first seat and for the rest.
    simp only [List.all_cons, Bool.and_eq_true, decide_eq_true_eq] at h
    -- Add the two bounds.
    have := ih h.2
    simp [sumWeights]; omega

/-- A well-formed committee has the policy's quorum, written with its total. -/
theorem wellFormed_quorum (c : Committee) (h : c.wellFormed = true) :
    c.quorum = 2 * c.total / 3 + 1 := by
  -- Read the third part of the test.
  simp only [Committee.wellFormed, Bool.and_eq_true, beq_iff_eq] at h
  -- The total is the weights added up.
  rw [h.2, quorumOf, Committee.total_eq_sum]

/-- A well-formed committee weighs at least 1. -/
theorem wellFormed_total_pos (c : Committee) (h : c.wellFormed = true) : 1 ≤ c.total := by
  -- Read the first two parts of the test.
  simp only [Committee.wellFormed, Bool.and_eq_true, Bool.not_eq_true',
    List.isEmpty_eq_false_iff] at h
  -- There is a seat, and seats weigh at least their number.
  have hlen : 1 ≤ c.weights.length := List.length_pos_iff.mpr h.1.1
  have := length_le_sumWeights c.weights h.1.2
  rw [Committee.total_eq_sum]; omega

/-- The bound. In a well-formed committee, liars weighing under a third of the total
are too light for two quorums to share only liars: total plus lying weight is under
twice the quorum. -/
theorem wellFormed_bound (c : Committee) (f : Nat) (h : c.wellFormed = true)
    (hf : 3 * f < c.total) : c.total + f < 2 * c.quorum := by
  -- Put the formula in for the quorum.
  rw [wellFormed_quorum c h]
  -- Arithmetic with one division by three.
  omega

/-- The quorum of a well-formed committee is set, and the whole committee reaches
it. -/
theorem wellFormed_quorum_reachable (c : Committee) (h : c.wellFormed = true) :
    0 < c.quorum ∧ c.quorum ≤ c.total := by
  -- The committee weighs at least 1.
  have hp := wellFormed_total_pos c h
  -- Put the formula in for the quorum.
  rw [wellFormed_quorum c h]
  -- Arithmetic with one division by three.
  omega

/-- Agreement under the policy. In a well-formed committee where the double voters
weigh under a third of the total, two different claims are never both certified. -/
theorem one_winner_wellFormed (c : Committee) (f epoch slot c1 c2 : Nat) (votes : List Vote)
    (hw : c.wellFormed = true) (hne : c1 ≠ c2)
    (hf : wsum c.weight (equivocators c epoch slot c1 c2 votes) ≤ f)
    (hthird : 3 * f < c.total)
    (h1 : certified c epoch slot c1 votes = true) :
    certified c epoch slot c2 votes = false :=
  -- The policy gives the bound that `one_winner` asks for.
  one_winner c f epoch slot c1 c2 votes hne hf (wellFormed_bound c f hw hthird) h1

/-- For every positive total the policy is the engine's formula, the total less a
third of one under it, rounded down. So with equal seats of weight 1 the policy is
the engine's head-count quorum, for every number of seats. -/
theorem policy_is_engine_formula (total : Nat) (h : 1 ≤ total) :
    2 * total / 3 + 1 = total - (total - 1) / 3 := by
  -- Arithmetic with divisions by three.
  omega

/-- Equal seats of weight 1 add up to their number. -/
theorem sumWeights_replicate_one (n : Nat) : sumWeights (List.replicate n 1) = n := by
  -- By induction on the number of seats.
  induction n with
  -- No seats.
  | zero => rfl
  -- One more seat adds one.
  | succ n ih => simp [List.replicate_succ, sumWeights, ih]; omega

/-- With `n` equal seats the policy's quorum is `n - (n - 1) / 3`, the engine's
head count, for every `n` from 1 up. -/
theorem quorumOf_equal_seats (n : Nat) (h : 1 ≤ n) :
    quorumOf (List.replicate n 1) = n - (n - 1) / 3 := by
  -- The total is `n`, and the two formulas agree on it.
  rw [quorumOf, sumWeights_replicate_one, policy_is_engine_formula n h]

/-- The small-committee limit. With one, two or three equal seats the quorum is
every seat: one unreachable seat stops the committee, and no seat can be removed
without its own vote. -/
theorem small_equal_committees_are_unanimous (n : Nat) (h1 : 1 ≤ n) (h3 : n ≤ 3) :
    quorumOf (List.replicate n 1) = n := by
  -- The head-count formula takes nothing off below four seats.
  rw [quorumOf_equal_seats n h1]; omega

/-- From four equal seats up the quorum leaves at least one seat out. -/
theorem four_or_more_tolerate_one (n : Nat) (h : 4 ≤ n) :
    quorumOf (List.replicate n 1) + 1 ≤ n := by
  -- The head-count formula takes at least one off from four seats up.
  rw [quorumOf_equal_seats n (by omega)]; omega

/-- A heavy seat decides alone. With weights 3 and 1 the policy's quorum is 3: seat
0 certifies by itself, seat 1 by itself certifies nothing, and seat 1 cannot stop
seat 0. Whoever agrees to these weights agrees to that. -/
theorem heavy_seat_decides_alone :
    quorumOf [3, 1] = 3
      ∧ certified ⟨[3, 1], 3⟩ 0 0 7 [⟨0, 0, 0, 7⟩] = true
      ∧ certified ⟨[3, 1], 3⟩ 0 0 7 [⟨1, 0, 0, 7⟩] = false := by
  -- Run the three computations.
  decide

/-- A statement as JSON. -/
def statementJson (s : Statement) : Json :=
  -- One field per part of the statement.
  Json.mkObj [("author", toJson s.author), ("epoch", toJson s.epoch),
    ("domain", toJson s.domain), ("position", toJson s.position),
    ("payload", toJson s.payload)]

/-- A vote as JSON. -/
def voteJson (v : Vote) : Json :=
  -- One field per part of the vote.
  Json.mkObj [("seat", toJson v.seat), ("epoch", toJson v.epoch), ("slot", toJson v.slot),
    ("claim", toJson v.claim)]

/-- Every statement over two authors, two epochs, two domains, two positions and two
payloads. -/
def sampleStatements : List Statement :=
  -- All thirty-two combinations.
  [1, 2].flatMap fun author => [0, 1].flatMap fun epoch => [1, 2].flatMap fun domain =>
    [0, 1].flatMap fun position => [7, 8].map fun payload =>
      ⟨author, epoch, domain, position, payload⟩

/-- The executable cases for the fork decision: every ordered pair of the sample
statements, with the answer the model gives. -/
def forkCases : Json :=
  -- One thousand and twenty-four pairs.
  toJson <| sampleStatements.flatMap fun a => sampleStatements.map fun b =>
    Json.mkObj [("a", statementJson a), ("b", statementJson b),
      ("fork", toJson (forkProof a b))]

/-- What one seat does in a case: nothing, a vote for the first claim, a vote for
the second, or both. -/
def seatVotes (epoch slot c1 c2 seat choice : Nat) : List Vote :=
  -- The four choices, numbered.
  match choice with
  | 0 => []
  | 1 => [⟨seat, epoch, slot, c1⟩]
  | 2 => [⟨seat, epoch, slot, c2⟩]
  | _ => [⟨seat, epoch, slot, c1⟩, ⟨seat, epoch, slot, c2⟩]

/-- Every way the seats from `seat` up to `seats` can each make one of the four
choices, as lists of votes. -/
def allChoices (epoch slot c1 c2 seats : Nat) : Nat → List (List Vote)
  -- No seats left: one way, with no votes.
  | 0 => [[]]
  -- One more seat: each of its choices before each way of the rest.
  | n + 1 => [0, 1, 2, 3].flatMap fun choice =>
      (allChoices epoch slot c1 c2 seats n).map fun rest =>
        seatVotes epoch slot c1 c2 (seats - (n + 1)) choice ++ rest

/-- Votes that must change no answer: an outsider's vote, a vote in another slot, a
vote under another epoch, and a repeat of seat 0's vote for the first claim if it has
one. -/
def noise (epoch slot c1 : Nat) (votes : List Vote) : List Vote :=
  -- Seat 99 holds no seat; slot + 1 is another slot; epoch + 1 is another epoch.
  [⟨99, epoch, slot, c1⟩, ⟨0, epoch, slot + 1, c1⟩, ⟨0, epoch + 1, slot, c1⟩]
    ++ votes.filter fun v => v.seat == 0 && v.claim == c1

/-- One certificate case as JSON: the inputs and what the model decides. -/
def certificateCase (c : Committee) (epoch slot c1 c2 : Nat) (votes : List Vote) : Json :=
  -- The committee, the votes, and the three answers.
  Json.mkObj [("weights", toJson c.weights), ("quorum", toJson c.quorum),
    ("epoch", toJson epoch), ("slot", toJson slot),
    ("first", toJson c1), ("second", toJson c2), ("votes", toJson (votes.map voteJson)),
    ("first_certified", toJson (certified c epoch slot c1 votes)),
    ("second_certified", toJson (certified c epoch slot c2 votes)),
    ("well_formed", toJson c.wellFormed),
    ("equivocators", toJson (equivocators c epoch slot c1 c2 votes))]

/-- The committees the cases cover. Six follow the quorum policy: a founder alone,
two parties who must both sign, three equal parties who must all sign, four equal
seats that tolerate one liar, a founder who outweighs two partners, and a heavy seat
that decides alone. Two do NOT follow it and are here only to show the decisions
still compute on any numbers: three equal seats with quorum 2, and a committee with
no quorum set. Each case prints `well_formed` to tell them apart. -/
def sampleCommittees : List Committee :=
  -- Weights in seat order, then the quorum. The policy's committees first.
  [⟨[1], 1⟩, ⟨[1, 1], 2⟩, ⟨[1, 1, 1], 3⟩, ⟨[1, 1, 1, 1], 3⟩, ⟨[2, 1, 1], 3⟩, ⟨[3, 1], 3⟩,
   -- Not the policy: arithmetic only.
   ⟨[1, 1, 1], 2⟩, ⟨[1, 1], 0⟩]

/-- Which sample committees follow the policy: the first six do, the last two do
not. -/
theorem sampleCommittees_policy :
    sampleCommittees.map Committee.wellFormed
      = [true, true, true, true, true, true, false, false] := by
  -- Run the test on each.
  decide

/-- The executable cases for the certificate decisions: for each sample committee,
every choice of every seat, once plain, once with the noise votes, and once with the
first claim compared with itself, where nobody may be blamed. -/
def certificateCases : Json :=
  -- The epoch, the slot and the two rival claims.
  let epoch := 3; let slot := 1; let c1 := 7; let c2 := 8
  -- Each committee, each combination of choices: plain, with noise, same claim twice.
  toJson <| sampleCommittees.flatMap fun c =>
    (allChoices epoch slot c1 c2 c.seats c.seats).flatMap fun votes =>
      [certificateCase c epoch slot c1 c2 votes,
       certificateCase c epoch slot c1 c2 (votes ++ noise epoch slot c1 votes),
       certificateCase c epoch slot c1 c1 votes]

/-- What is wrong with a committee under the policy: the first part of `wellFormed`
that fails, or nothing. -/
inductive Fault where
  -- Nothing: the policy allows it.
  | none
  -- It has no seat.
  | noSeats
  -- A seat weighs nothing.
  | zeroWeight
  -- Its quorum is not the policy's.
  | wrongQuorum
  deriving DecidableEq, Repr

/-- The first thing wrong with a committee, in the order `wellFormed` tests. -/
def Committee.fault (c : Committee) : Fault :=
  -- No seat.
  if c.weights.isEmpty then .noSeats
  -- A weightless seat.
  else if c.weights.all (fun w => decide (1 ≤ w)) = false then .zeroWeight
  -- A quorum that is not the formula's.
  else if (c.quorum == quorumOf c.weights) = false then .wrongQuorum
  -- Nothing wrong.
  else .none

/-- A committee is well formed exactly when nothing is wrong with it. -/
theorem fault_none_iff (c : Committee) : c.fault = .none ↔ c.wellFormed = true := by
  -- Take the three tests apart; each combination agrees on both sides.
  unfold Committee.fault Committee.wellFormed
  cases c.weights.isEmpty <;> cases c.weights.all (fun w => decide (1 ≤ w)) <;>
    cases (c.quorum == quorumOf c.weights) <;> simp

/-- A fault as the word the cases print. -/
def faultName : Fault → String
  -- One word per fault.
  | .none => "ok"
  | .noSeats => "no-seats"
  | .zeroWeight => "zero-weight"
  | .wrongQuorum => "wrong-quorum"

/-- The committees the policy cases cover: the samples, and one for each way of
breaking the policy that the samples lack: no seats, a seat of weight zero, a
quorum above the policy's, and a quorum above the whole weight. -/
def policyCommittees : List Committee :=
  -- The samples first, then the broken ones.
  sampleCommittees ++ [⟨[], 1⟩, ⟨[1, 0], 1⟩, ⟨[1, 1, 1, 1], 4⟩, ⟨[1, 1], 3⟩]

/-- The executable cases for the quorum policy: each committee, the policy's quorum
for its weights, whether it is well formed, and the first thing wrong with it. -/
def policyCases : Json :=
  toJson <| policyCommittees.map fun c =>
    Json.mkObj [("weights", toJson c.weights), ("quorum", toJson c.quorum),
      ("policy_quorum", toJson (quorumOf c.weights)), ("well_formed", toJson c.wellFormed),
      ("fault", toJson (faultName c.fault))]

/-- The self-check of the cases: for each decision of this file, how many printed
cases took each of its branches. A zero is a branch no case exercises. -/
def coverage : List (String × List (String × Nat)) :=
  -- The inputs of the certificate cases, as the cases themselves enumerate them.
  let rows := sampleCommittees.flatMap fun c =>
    (allChoices 3 1 7 8 c.seats c.seats).flatMap fun votes =>
      [(c, 7, 8, votes), (c, 7, 8, votes ++ noise 3 1 7 votes), (c, 7, 7, votes)]
  -- How many entries of a list pass a test.
  let count {α : Type} (l : List α) (p : α → Bool) : Nat := (l.filter p).length
  -- Every ordered pair of sample statements.
  let pairs := sampleStatements.flatMap fun a => sampleStatements.map fun b => (a, b)
  [("statement.forkProof",
      [("true", count pairs fun (a, b) => forkProof a b),
       ("false", count pairs fun (a, b) => !forkProof a b)]),
   ("statement.certified",
      [("true", count rows fun (c, c1, _, votes) => certified c 3 1 c1 votes),
       ("false", count rows fun (c, c1, _, votes) => !certified c 3 1 c1 votes)]),
   ("statement.equivocators",
      [("nobody", count rows fun (c, c1, c2, votes) => (equivocators c 3 1 c1 c2 votes).isEmpty),
       ("seats", count rows fun (c, c1, c2, votes) => !(equivocators c 3 1 c1 c2 votes).isEmpty)]),
   ("Committee.wellFormed",
      [Fault.none, Fault.noSeats, Fault.zeroWeight, Fault.wrongQuorum].map fun fault =>
        (faultName fault, count policyCommittees fun c => c.fault == fault))]

/-- Print the cases a subcommand names: `fork-cases` for the fork decision,
`certificate-cases` for the certificate decisions, `policy-cases` for the quorum
policy. ProtocolCases.lean is the program that calls this. -/
def main (args : List String) : IO Unit := do
  -- Pick the command.
  if args == ["fork-cases"] then
    IO.println forkCases.compress
  else if args == ["certificate-cases"] then
    IO.println certificateCases.compress
  else if args == ["policy-cases"] then
    IO.println policyCases.compress
  else
    throw <| IO.userError "usage: statement <fork-cases | certificate-cases | policy-cases>"

end ProtocolStatement
