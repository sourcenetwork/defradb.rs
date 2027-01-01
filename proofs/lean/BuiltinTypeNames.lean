/-!
# BuiltinTypeNames: no new collection takes a built-in GraphQL type's name

The story, in plain words. The GraphQL schema holds built-in types
(`Commit`, `Signature`, `String`, `commitFields`, …) and one type per
collection, named after it. Two types of one name cannot both live in the
schema: the later one replaces the earlier, and queries on it break.

Who acts: a client defining collections (an SDL add or a view), a client
adding its SDL again only if missing, a client patching a placeholder into a
concrete collection (renamed or not), a client activating a version that is
stored but not active, and an import restoring the versions a backup records
as active. Three checks guard those doors with one fixed list of reserved
names: `reserved_name_errors` for new collections,
`validate_collection_name_reserved` for patches, and
`DB::stage_collection_version` for activations. An import is let through the
last one: it activates what the backup records as active, without checking
those names.

An activated version is served under two names, which a placeholder rename
leaves different: the one its definition carries, which its types take, and
the one it is registered under, which its lookups use.

What can happen: a collection becomes active under any name, reserved or not,
and a store may already hold a collection active under a reserved name from
before the checks existed.

What must never happen:
- a client making a collection newly active under a reserved name is accepted
  (`refuses_new_reserved`);
- a collection under any other name is refused for its name
  (`accepts_unreserved`);
- a client activates a version while one of the names it would be served under
  is reserved and new (`activation_refuses_any_new_reserved`,
  `activation_accepts`);
- an import is refused for the name of a version its backup records as active
  (`restore_accepts`);
- an add without if-missing, or one naming a reserved name no active concrete
  collection holds, is accepted (`add_refuses_without_if_missing`,
  `add_if_missing_refuses_unheld`), or an add with if-missing refuses the
  collection it keeps (`add_if_missing_keeps`);
- a store already holding a concrete reserved-name collection can no longer
  patch it or switch between its versions because of it
  (`keeps_already_active`).

The model keeps only names: the reserved list, the names a concrete version
of the same collection held before the change (empty for a new collection or
a placeholder), the names a collection is served under after it, and whether
an import is restoring it. Left out: every other field of a definition, and
whether another collection holds the name (refused to clients and imports
alike), which other checks judge.

Rust anchors:
* `crates/foundation/schema/src/definition_validation/reserved_names.rs`: `is_reserved_collection_name`;
* `crates/foundation/schema/src/definition_validation/mod.rs`: `reserved_name_errors`;
* `crates/foundation/schema/src/kept.rs`: `KeptCollections::holds_concrete`;
* `crates/foundation/schema/src/definition_validation/global_validators.rs`:
  `validate_collection_name_reserved`;
* `crates/database/db/src/collection/ops/version.rs`: `DB::stage_collection_version`.
-/

namespace BuiltinTypeNames

-- The check: refuse `name` when it is reserved and was not already held by
-- a concrete version of the same collection before the change (`old` lists
-- those names; a placeholder under a name does not count as holding it).
def refuses (reserved old : List String) (name : String) : Bool :=
  -- reserved, and new under this name: refused
  reserved.contains name && !old.contains name

-- A name that is reserved and new is refused.
theorem refuses_new_reserved (reserved old : List String) (name : String)
    -- the name is in the reserved list
    (hr : name ∈ reserved)
    -- and nothing was active under it before
    (hn : name ∉ old) :
    refuses reserved old name = true := by
  -- unfold the check and turn `contains` into list membership
  simp [refuses, List.contains_iff_mem, hr, hn]

-- A name outside the reserved list is never refused for its name.
theorem accepts_unreserved (reserved old : List String) (name : String)
    -- the name is not reserved
    (hr : name ∉ reserved) :
    refuses reserved old name = false := by
  -- the first half of the check is already false
  simp [refuses, List.contains_iff_mem, hr]

-- A concrete collection already holding a reserved name is left alone, so it
-- still takes patches and switches between its own versions.
theorem keeps_already_active (reserved old : List String) (name : String)
    -- the name was active before the change
    (ho : name ∈ old) :
    refuses reserved old name = false := by
  -- the second half of the check is false
  simp [refuses, List.contains_iff_mem, ho]

-- The names an add already holds: with if-missing, those of the store's
-- active concrete collections; without it, none.
def addHeld (ifMissing : Bool) (concrete : List String) : List String :=
  -- only if-missing keeps anything
  if ifMissing then concrete else []

-- Without if-missing a reserved name is refused, whatever the store holds.
theorem add_refuses_without_if_missing (reserved concrete : List String) (name : String)
    -- the name is reserved
    (hr : name ∈ reserved) :
    refuses reserved (addHeld false concrete) name = true := by
  -- nothing is held, so this is a new reserved name
  simp [refuses, addHeld, List.contains_iff_mem, hr]

-- With if-missing, the collection the store keeps is not refused for its name.
theorem add_if_missing_keeps (reserved concrete : List String) (name : String)
    -- an active concrete collection holds the name
    (ho : name ∈ concrete) :
    refuses reserved (addHeld true concrete) name = false := by
  -- the name is held, so the second half of the check is false
  simp [refuses, addHeld, List.contains_iff_mem, ho]

-- With if-missing, a reserved name no active concrete collection holds is
-- still refused, so a placeholder or an inactive version exempts nothing.
theorem add_if_missing_refuses_unheld (reserved concrete : List String) (name : String)
    -- the name is reserved
    (hr : name ∈ reserved)
    -- and no active concrete collection holds it
    (hn : name ∉ concrete) :
    refuses reserved (addHeld true concrete) name = true := by
  -- the same case as a new collection
  simp [refuses, addHeld, List.contains_iff_mem, hr, hn]

-- An activation is refused when any name it would be served under is, unless
-- an import is restoring the version (`restoring`).
def refusesActivation (restoring : Bool) (reserved old served : List String) : Bool :=
  -- an import is never refused for a name; a client gets the same check, once
  -- per served name
  !restoring && served.any (refuses reserved old)

-- One reserved, new name among those served refuses a client's activation.
theorem activation_refuses_any_new_reserved
    (reserved old served : List String) (name : String)
    -- the version would be served under this name
    (hs : name ∈ served)
    -- which is reserved
    (hr : name ∈ reserved)
    -- and nothing of this collection was active under it before
    (hn : name ∉ old) :
    refusesActivation false reserved old served = true := by
  -- no import is restoring, so only the served names decide, and `name` is the
  -- witness that one of them is refused
  exact List.any_eq_true.mpr ⟨name, hs, refuses_new_reserved reserved old name hr hn⟩

-- A client's activation whose every served name is unreserved or already held
-- passes.
theorem activation_accepts (reserved old served : List String)
    -- each served name is fine one way or the other
    (h : ∀ name ∈ served, name ∉ reserved ∨ name ∈ old) :
    refusesActivation false reserved old served = false := by
  -- it is enough that no served name is refused
  refine List.any_eq_false.mpr fun name hs => ?_
  -- look at why this one is fine
  cases h name hs with
  -- it is not reserved
  | inl hr => simp [accepts_unreserved reserved old name hr]
  -- it was already held
  | inr ho => simp [keeps_already_active reserved old name ho]

-- An import is never refused for a name, reserved and new ones included, so a
-- restore activates what its backup records.
theorem restore_accepts (reserved old served : List String) :
    refusesActivation true reserved old served = false := by
  -- an import is restoring, which settles the check before any name is read
  rfl

end BuiltinTypeNames
