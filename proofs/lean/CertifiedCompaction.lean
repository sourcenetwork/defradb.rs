/-! The tree is symbolic: equality of digests is modeled as equality of
their domain-tagged preimages. Collision resistance is an external assumption. -/

namespace CertifiedCompaction

inductive History where
  | leaf (cid : List UInt8)
  | parent (left right : History)
deriving DecidableEq

def History.contains (cid : List UInt8) : History → Prop
  | .leaf value => value = cid
  | .parent left right => left.contains cid ∨ right.contains cid

inductive Step where
  | left (sibling : History)
  | right (sibling : History)
  | odd

def Step.join (node : History) : Step → History
  | .left sibling => .parent sibling node
  | .right sibling => .parent node sibling
  | .odd => .parent node node

def ascend (node : History) : List Step → History
  | [] => node
  | step :: rest => ascend (step.join node) rest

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

theorem witness_membership (cid : List UInt8) (steps : List Step)
    (sealed : History) (verified : ascend (.leaf cid) steps = sealed) :
    sealed.contains cid := by
  rw [← verified]
  exact ascend_preserves_membership cid steps (.leaf cid) rfl

structure Preimage where
  deployment : List UInt8
  cut : List UInt8
  previous : List (List UInt8)
  root : List UInt8
  summary : List UInt8

def framed (input : Preimage) : List (List UInt8) :=
  [input.deployment, input.cut, input.root, input.summary] ++ input.previous

theorem framed_injective {a b : Preimage} (equal : framed a = framed b) : a = b := by
  cases a
  cases b
  simp [framed] at equal
  obtain ⟨rfl, rfl, rfl, rfl, rfl⟩ := equal
  rfl

/-- Model each eight-byte length prefix as one token. Its wire encoding is
fixed-width big endian. The length counts the octets that follow it. -/
inductive Wire where
  | length (size : Nat)
  | octet (value : UInt8)
deriving DecidableEq

def frame (bytes : List UInt8) : List Wire :=
  Wire.length bytes.length :: bytes.map Wire.octet

theorem separate_frame {a b : List UInt8} {left right : List Wire}
    (encoded : frame a ++ left = frame b ++ right) :
    a = b ∧ left = right := by
  have equalParts := List.cons.inj encoded
  have equalLengths : a.length = b.length := Wire.length.inj equalParts.1
  have equalPayload : a.map Wire.octet = b.map Wire.octet := by
    have taken := congrArg (List.take a.length) equalParts.2
    simpa [List.take_append_of_le_length, equalLengths] using taken
  have equalRest : left = right := by
    have dropped := congrArg (List.drop a.length) equalParts.2
    simpa [List.drop_append_of_le_length, equalLengths] using dropped
  constructor
  · exact (List.map_inj_right (fun _ _ h => Wire.octet.inj h)).mp equalPayload
  · exact equalRest

end CertifiedCompaction
