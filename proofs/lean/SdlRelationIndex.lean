/-!
An SDL author can name a relation or its stored ID in any position. The
builder records the keys it actually made, then reads every directive with
that same table. It must not change directions, add a second leading key,
or mistake uniqueness of a pair for uniqueness of the relation alone.
Rust: crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collection.
-/
namespace SdlRelationIndex

-- A position identifies a field in the completed collection; directions travel with it.
abbrev Term := Nat × Bool -- The flag is true for a descending component.

-- A field has a second position only when the builder made a local primary ID for it.
structure Field where
  position : Nat -- An ordinary field or an explicit ID denotes itself.
  localId : Option Nat -- An inverse or list field has no stored key here.

-- Use the local ID if present, otherwise the field's own position.
def key (f : Field) : Nat := f.localId.getD f.position -- Only a local alias replaces the original.

-- Either spelling of a primary relation denotes the same stored field.
theorem aliases (object id : Nat) : key ⟨object, some id⟩ = key ⟨id, none⟩ := by -- Compare object and ID.
  rfl -- Both sides reduce to the ID position.

-- No local ID means no substitution, even for an object field.
theorem no_local_key (p : Nat) : key ⟨p, none⟩ = p := by -- No alias was installed.
  rfl -- Fall back to the field's position.

-- A lookup takes an SDL field name to its completed field, or fails on an unknown name.
abbrev Lookup := String → Option Field -- Absence denotes a miss, not an empty field.

-- Resolve in order, retaining the first unknown name rather than a partial index.
def resolve (lookup : Lookup) : List (String × Bool) → Except String (List Term) -- All terms or one error.
  | [] => .ok [] -- No terms remain.
  | (name, desc) :: rest => -- Read the next component.
    match lookup name with -- Consult the completed table, not the spelling of the type.
    | none => .error name -- A later error cannot displace this one.
    | some f => (resolve lookup rest).map ((key f, desc) :: ·) -- Keep its direction and slot.

-- Appending a component to a valid prefix appends its key, or names the missing field.
theorem next_component (lookup : Lookup) (xs : List (String × Bool)) (ys : List Term) -- Take any prefix.
    (ok : resolve lookup xs = .ok ys) (name : String) (desc : Bool) : -- It succeeded before this term.
    resolve lookup (xs ++ [(name, desc)]) = -- Append exactly one written component.
      match lookup name with -- Only this lookup decides what changes.
      | none => .error name -- A missing field fails the whole directive.
      | some f => .ok (ys ++ [(key f, desc)]) := by -- Its position and direction survive.
  induction xs generalizing ys with -- Prove the rule for prefixes of every length.
  | nil => -- A single lookup supplies the first term.
    simp [resolve] at ok -- Resolving no fields returned no keys.
    subst ys -- Use that empty result.
    cases h : lookup name <;> simp [resolve, h, Except.map] -- Both outcomes are immediate.
  | cons x xs ih => -- Peel off the first successful lookup.
    obtain ⟨n, d⟩ := x -- Separate the first name and its direction.
    cases h : lookup n with -- Did the first name resolve?
    | none => simp [resolve, h] at ok -- The prefix could not have succeeded.
    | some first => -- Keep the first field aside.
      cases tail : resolve lookup xs with -- Inspect the rest of the prefix.
      | error e => simp [resolve, h, tail, Except.map] at ok -- No partial successes.
      | ok rest => -- The tail supplied real keys.
        simp [resolve, h, tail, Except.map] at ok -- Identify the output prefix.
        subst ys -- Replace the prefix by the keys we just identified.
        simp only [List.cons_append, resolve, h, ih rest tail] -- Apply the tail's guarantee.
        cases lookup name <;> rfl -- The first term stays first in either outcome.

-- Add the annotated key only when the caller did not already give it a position.
def place (own : Term) (terms : List Term) : List Term := -- A field directive supplies a default term.
  if own.1 ∈ terms.map Prod.fst then terms else own :: terms -- Compare keys, ignoring direction.

-- An explicit position wins, even when its direction differs from the default.
theorem explicit_position (before after : List Term) (id : Nat) (d defaultDir : Bool) : -- Pick any slot.
    place (id, defaultDir) (before ++ (id, d) :: after) = before ++ (id, d) :: after := by -- Keep the whole list.
  simp [place] -- The ID is present independently of either direction.

-- Without that key, prepend it once and leave the suffix intact.
theorem implicit_position (xs : List Term) (own : Term) (absent : own.1 ∉ xs.map Prod.fst) : -- The key is absent.
    place own xs = own :: xs := by -- It must appear first.
  simp [place, absent] -- Only the missing key is added.

-- Decide what to do with a one-to-one key after placing all user terms.
inductive Coverage where
  | automatic | covered | refused -- Add the unique index, reuse it, or reject the directive.

-- A unique pair can repeat its first component. Only a singleton can replace the automatic key.
def coverage (id : Nat) (unique : Bool) (terms : List Term) : Coverage := -- Check the user's index.
  if terms.head?.map Prod.fst = some id then -- Does it start with the one-to-one ID?
    if !unique then .refused else -- Reject a non-unique leading ID.
    if terms.length = 1 then .covered else .automatic -- Keep the standalone constraint for a tuple.
  else .automatic -- A later key cannot replace the automatic index.

-- A unique standalone relation key covers exactly its stored ID, in either direction.
theorem leading (obj id : Nat) (desc : Bool) : -- Choose either sort direction.
    coverage id true [(key ⟨obj, some id⟩, desc)] = .covered := by -- Reuse this single unique key.
  simp [coverage, key] -- The resolved ID is the only component.

-- With any suffix the index can distinguish two names at the same address.
theorem composite (id : Nat) (desc : Bool) (next : Term) (rest : List Term) : -- At least two components.
    coverage id true ((id, desc) :: next :: rest) = .automatic := by -- Keep the standalone key.
  simp [coverage] -- A list with two or more terms cannot have length one.

-- Extra components do not excuse a non-unique leading relation.
theorem non_unique (id : Nat) (desc : Bool) (rest : List Term) : -- The suffix may also be empty.
    coverage id false ((id, desc) :: rest) = .refused := by -- Reject before considering the suffix.
  simp [coverage] -- The ID is first and uniqueness is false.

-- A different first key leaves the automatic index in place regardless of the tail.
theorem later (id first : Nat) (diff : first ≠ id) (d u : Bool) (xs : List Term) : -- Another key comes first.
    coverage id u ((first, d) :: xs) = .automatic := by -- Keep the automatic index.
  simp [coverage, diff] -- Only the first position is compared.

end SdlRelationIndex
