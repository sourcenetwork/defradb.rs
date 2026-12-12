-- The checkpoint statement's separate codec proof uses actual UInt8 wire bytes.
import CheckpointDigestBytes

/-! The tree is symbolic: equality of digests is modeled as equality of
their domain-tagged preimages. Collision resistance is an external assumption. -/

namespace CertifiedCompaction

-- Rust crates/database/db/src/block/compaction/checkpoint.rs history_root builds leaves and ordered pairs of children.
inductive History where
  | leaf (cid : List UInt8)
  | parent (left right : History)
deriving DecidableEq

-- A CID belongs to the sealed tree exactly when it appears in one of its leaves.
def History.contains (cid : List UInt8) : History → Prop
  | .leaf value => value = cid
  | .parent left right => left.contains cid ∨ right.contains cid

-- Rust HistoryWitness::verify carries a left sibling, a right sibling, or an odd node.
inductive Step where
  | left (sibling : History)
  | right (sibling : History)
  | odd

-- One witness step reconstructs its parent, duplicating the last odd child.
def Step.join (node : History) : Step → History
  | .left sibling => .parent sibling node
  | .right sibling => .parent node sibling
  | .odd => .parent node node

-- Following the witness reconstructs the tree whose digest must equal the seal.
def ascend (node : History) : List Step → History
  | [] => node
  | step :: rest => ascend (step.join node) rest

-- Every parent reconstructed from a member still contains that member.
theorem ascend_preserves_membership (cid : List UInt8) (steps : List Step)
    (node : History) (member : node.contains cid) : (ascend node steps).contains cid := by
  induction steps generalizing node with
  | nil => exact member
  | cons step rest ih =>
    apply ih
    cases step with
    | left _ => exact Or.inr member
    | right _ => exact Or.inl member
    | odd => exact Or.inl member

-- A witness reaching the sealed tree proves that its starting CID is a member.
theorem witness_membership (cid : List UInt8) (steps : List Step)
    (sealed : History) (verified : ascend (.leaf cid) steps = sealed) :
    sealed.contains cid := by
  rw [← verified]
  exact ascend_preserves_membership cid steps (.leaf cid) rfl

-- Duplicating an odd final node introduces no new member into the sealed set.
theorem odd_membership (cid : List UInt8) (node : History) :
    (Step.odd.join node).contains cid ↔ node.contains cid := by
  simp [Step.join, History.contains]

end CertifiedCompaction
