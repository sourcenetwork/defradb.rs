-- An ordered kind is authoritative even when the older flag says the opposite.
-- Rust: schema IndexDescription::resolved_unique, db IndexType::new and storage
-- SimpleIndex::try_new / UniqueIndex::try_new in crates/engine/storage/src/index/.
namespace OrderedKind -- Treat all the other metadata as an arbitrary payload.

-- Dispatch uses the explicit kind if present, otherwise the old flag.
def dispatch (kind : Option Bool) (legacy : Bool) : Bool :=
  kind.getD legacy -- True means a unique index.

-- Construction copies an explicit choice into the returned description.
def build {α : Type} (kind : Option Bool) (legacy want : Bool) (metadata : α) : Option (Bool × α) :=
  let flag := match kind with -- In-memory descriptions may never have been stored.
    | some explicit => explicit -- The declared ordered kind wins.
    | none => legacy -- An older description already has the right flag.
  if flag = want then some (flag, metadata) else none -- Only a matching constructor succeeds.

-- The constructor selected by dispatch succeeds without losing any other metadata.
theorem agrees {α : Type} (kind : Option Bool) (legacy : Bool) (metadata : α) :
    build kind legacy (dispatch kind legacy) metadata = some (dispatch kind legacy, metadata) := by
  cases kind <;> simp [build, dispatch] -- Both forms resolve to the selected flag.

-- A caller asking for the opposite implementation still receives a refusal.
theorem rejects {α : Type} (kind : Option Bool) (legacy : Bool) (metadata : α) :
    build kind legacy (!(dispatch kind legacy)) metadata = none := by -- Invert the choice.
  cases kind with -- Check legacy and explicit inputs separately.
  | none => cases legacy <;> rfl -- The old flag is authoritative.
  | some flag => cases flag <;> rfl -- An explicit kind overrides the old flag.

end OrderedKind -- No serialization or vector configuration is involved.
