/-!
# BuiltinTypeNames: no new collection takes a built-in GraphQL type's name

The story, in plain words. The GraphQL schema holds built-in types
(`Commit`, `Signature`, `String`, `commitFields`, …) and one type per
collection, named after it. Two types of one name cannot both live in the
schema: the later one replaces the earlier, and queries on it break.

Who acts: a client defining collections (an SDL add or a view), a client
patching a placeholder into a concrete collection under a new name, and a
client activating a version that arrived by P2P or from a backup. Three
checks guard those doors with one fixed list of reserved names:
`reserved_name_errors` for new collections, `validate_collection_name_reserved`
for patches, and `DB::stage_collection_version` for activations.

What can happen: a collection becomes active under any name, reserved or not,
and a store may already hold a collection active under a reserved name from
before the checks existed.

What must never happen:
- a collection becoming active under a reserved name is accepted
  (`refuses_new_reserved`);
- a collection under any other name is refused for its name
  (`accepts_unreserved`);
- a store already holding a reserved-name collection can no longer be
  patched because of it (`keeps_already_active`).

The model keeps only names: the reserved list, the names active before the
change (empty for a new collection), and the name a collection is active
under after it. Left out: every other field of a definition, which other
checks judge.

Rust anchors:
* `crates/foundation/schema/src/definition_validation/reserved_names.rs`: `is_reserved_collection_name`;
* `crates/foundation/schema/src/definition_validation/mod.rs`: `reserved_name_errors`;
* `crates/foundation/schema/src/definition_validation/global_validators.rs`:
  `validate_collection_name_reserved`;
* `crates/database/db/src/collection/ops/version.rs`: `DB::stage_collection_version`.
-/

namespace BuiltinTypeNames

-- The check: refuse `name` when it is reserved and was not already active
-- under that name before the change (`old` lists the names active before).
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

-- A collection already active under a reserved name is left alone.
theorem keeps_already_active (reserved old : List String) (name : String)
    -- the name was active before the change
    (ho : name ∈ old) :
    refuses reserved old name = false := by
  -- the second half of the check is false
  simp [refuses, List.contains_iff_mem, ho]

end BuiltinTypeNames
