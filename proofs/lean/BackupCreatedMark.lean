/-!
# BackupCreatedMark: a created mark names its caller, and activation checks the stored version's collection

The story, in plain words. While a block backup import runs, it marks each
document and collection it creates under the backup's header. The mark's value
is the importing caller's identity bytes, empty when the caller has no
identity. A later run by the same caller reads its own mark as its creation; a
run by a different caller must not read it as its own creation, so it cannot
restore a relationship on an object the other caller's cut-off import created.
Absent is not the same as present with empty bytes: an anonymous caller's mark
is still a present mark.

A backup also carries collection version records. Each record names a version
ID and a collection ID. The stored collection version under that version ID
names the collection it really belongs to. When an import activates an unserved
collection, it reads the stored version in the transaction: missing bytes or
undecodable bytes are corrupt, a stored collection different from the record's
collection is `CollectionVersionMismatch`, and only a matching stored version
may proceed to the served-name check and activation. Activation writes the
collection created mark with the activating caller's identity.

Who acts: a caller imports, or a later request switches to another caller; the
created marks persist across runs.

What must never happen:
- a relationship is restored on an object whose created mark carries a
  different caller's identity (`INV_OwnCreatedOnly` analog:
  `other_caller_refused`, `old_accepts_another_caller`);
- a relationship is restored on an object with no created mark
  (`absent_mark_refused`);
- a version whose stored collection differs from the record's collection
  activates (`mismatch_refused`, `old_activates_mismatch`);
- a missing or unreadable stored version activates (`missing_version_refused`,
  `unreadable_version_refused`);
- an activated collection's mark is not the activating caller's mark
  (`activated_mark_is_callers`, `activated_mark_refuses_other`).

Assumed, not modelled: caller identities are represented by natural numbers
and bit-for-bit equality of their bytes by equality of those numbers, so the
proof is about the exact comparison and not about UTF-8 encoding. Collection
IDs likewise stand for their strings. The rest of activation (authorization,
the served-name read, staging the version, indexes and policies) is outside
this model and covered by the TLA+ model `BackupCreatedMark.tla` and the
integration tests.

Rust anchors: `caller_value`, `genesis_mark`, `doc_mark`, `collection_mark`
and `has_genesis_mark` in
`crates/database/db/src/backup/car_import/record.rs`; `Restore::created` and
`Restore::flush` in `crates/database/db/src/backup/car_import/restore.rs`;
`store_relationships` and `activate_unserved` in
`crates/database/db/src/backup/car_import/state.rs`;
`BackupError::CollectionVersionMismatch` in
`crates/database/db/src/backup/error.rs`.
-/

namespace BackupCreatedMark

-- The identity of an import's caller: `none` is an anonymous caller, and
-- `some id` is a named identity represented by a number so equality is exact.
abbrev Caller := Option Nat

-- The bytes `caller_value` writes into a created mark: empty for an anonymous
-- caller, and one number standing for a named caller's identity bytes.
def callerValue : Caller → List Nat
  -- An anonymous caller has no identity bytes.
  | none => []
  -- A named caller writes its identity bytes.
  | some id => [id]

-- `caller_value` for an anonymous caller is the empty byte list.
theorem caller_value_anonymous : callerValue none = [] := rfl

-- A named caller's value is not empty, so it differs from an anonymous one.
theorem named_value_ne_anonymous (id : Nat) : callerValue (some id) ≠ [] := by
  -- Unfold the named caller's one-element list and compare it with the empty
  -- list.
  simp [callerValue]

-- A stored created mark: `none` when no mark is stored, and `some bytes` when
-- one is stored. `some []` is a present anonymous caller's mark, not an
-- absent mark.
abbrev StoredMark := Option (List Nat)

-- The new mark check (`has_genesis_mark` and `store_relationships`): a mark
-- allows caller `c` exactly when the mark is present and its bytes equal
-- `c`'s identity bytes.
def markAllows (stored : StoredMark) (c : Caller) : Bool :=
  stored == some (callerValue c)

-- The old bug's mark check: any present mark allows any caller, whichever
-- identity wrote it.
def oldMarkAllows (stored : StoredMark) : Bool := stored.isSome

-- The same caller's later run reads its own mark as its creation.
theorem same_caller_restores (c : Caller) :
    markAllows (some (callerValue c)) c = true := by
  -- The present mark's bytes equal the same caller's bytes.
  simp [markAllows]

-- A different caller's run does not read another caller's mark as its own.
theorem other_caller_refused (actual requested : Caller)
    (different : callerValue actual ≠ callerValue requested) :
    markAllows (some (callerValue actual)) requested = false := by
  -- The two caller values differ, so the exact byte comparison is false.
  simp [markAllows, different]

-- No created mark refuses every caller, including an anonymous one.
theorem absent_mark_refused (c : Caller) : markAllows none c = false := by
  -- An absent mark is not `some` caller value.
  simp [markAllows]

-- An anonymous caller's present mark is read as creation by that caller.
theorem anonymous_mark_is_present :
    markAllows (some (callerValue none)) none = true := by
  -- The empty byte list matches the anonymous caller's empty value.
  simp [markAllows]

-- An anonymous caller's mark is present, unlike an absent mark.
theorem anonymous_mark_not_absent :
    some (callerValue none) ≠ (none : StoredMark) := by
  -- `some` and `none` are different constructors.
  decide

-- The old check accepts another caller's mark while the code's check refuses
-- it: the planted bug this model's guard catches.
theorem old_accepts_another_caller :
    oldMarkAllows (some (callerValue (some 1))) = true ∧
      markAllows (some (callerValue (some 1))) (some 2) = false := by
  -- The old check sees only that a mark is present; the exact check compares
  -- caller 1's bytes with caller 2's bytes and refuses.
  constructor
  · simp [oldMarkAllows]
  · simp [markAllows, callerValue]

-- A stored collection version as `activate_unserved` reads it under the
-- record's version ID.
inductive StoredVersion where
  -- No bytes are stored under the version ID.
  | missing
  -- Stored bytes do not decode as a collection version.
  | unreadable
  -- A decoded version that names the collection it belongs to.
  | present (collection : Nat)
deriving DecidableEq, Repr

-- What the activation transaction decides.
inductive Activation where
  -- The stored version is missing or undecodable: `BackupError::Corrupt`.
  | corrupt
  -- The stored version names another collection: `CollectionVersionMismatch`.
  | mismatch
  -- The node serves this name as this collection already.
  | alreadyServed
  -- The node serves this name as another collection.
  | clash
  -- The node does not serve the name: activate the version.
  | activate
deriving DecidableEq, Repr

-- The activation decision of `activate_unserved`: read the stored version
-- first; missing or undecodable bytes are corrupt; a stored collection
-- different from the record's is a mismatch; only then look at the served
-- name.
def decideActivate (recordCollection : Nat) :
    StoredVersion → Option Nat → Activation
  -- Missing stored bytes: corrupt, before any served check.
  | .missing, _ => .corrupt
  -- Undecodable stored bytes: corrupt, before any served check.
  | .unreadable, _ => .corrupt
  -- A decoded stored version: compare its collection with the record's.
  | .present storedCollection, served =>
      if storedCollection ≠ recordCollection then
        -- The stored version belongs to another collection: refuse.
        .mismatch
      else
        match served with
        -- Nothing serves this name: activate this version.
        | none => .activate
        -- The name serves this collection: keep the served one.
        | some serving =>
            -- A name serving another collection: clash; the same: keep.
            if serving = recordCollection then .alreadyServed else .clash

-- A stored version naming another collection is refused as a mismatch,
-- whatever the node serves under the name.
theorem mismatch_refused (record storedCollection : Nat)
    (different : storedCollection ≠ record) (served : Option Nat) :
    decideActivate record (.present storedCollection) served = .mismatch := by
  -- The collection comparison is true, so the mismatch branch is taken
  -- before the served-name lookup.
  simp [decideActivate, different]

-- A missing stored version is refused as corrupt.
theorem missing_version_refused (record : Nat) (served : Option Nat) :
    decideActivate record .missing served = .corrupt := rfl

-- An undecodable stored version is refused as corrupt.
theorem unreadable_version_refused (record : Nat) (served : Option Nat) :
    decideActivate record .unreadable served = .corrupt := rfl

-- A matching stored version for an unserved name activates.
theorem matching_unserved_activates (record : Nat) :
    decideActivate record (.present record) none = .activate := by
  -- The collection comparison is false and nothing serves the name.
  simp [decideActivate]

-- A matching stored version for a name the node already serves as this
-- collection keeps the served version.
theorem matching_served_keeps (record : Nat) :
    decideActivate record (.present record) (some record) = .alreadyServed := by
  -- The collection matches and the served collection is this collection.
  simp [decideActivate]

-- A matching stored version for a name the node serves as another collection
-- clashes.
theorem matching_served_clashes (record other : Nat) (different : other ≠ record) :
    decideActivate record (.present record) (some other) = .clash := by
  -- The stored version matches the record, but the served collection is a
  -- different one.
  simp [decideActivate, different]

-- The old activation check: trust the version record's collection and ask only
-- whether the node already serves the name; never read the stored version.
def oldDecideActivate (served : Option Nat) : Activation :=
  match served with
  -- Nothing serves the name: activate.
  | none => .activate
  -- Something serves the name: keep it without comparing collections.
  | some _ => .clash

-- The old check activates a version whose stored collection is another one,
-- while the code's check refuses it as a mismatch: the planted bug.
theorem old_activates_mismatch :
    oldDecideActivate none = .activate ∧
      decideActivate 1 (.present 2) none = .mismatch := by
  constructor
  -- The old check has no stored collection to compare and activates.
  · rfl
  -- The code's check reads stored collection 2 against record collection 1.
  · simp [decideActivate]

-- The collection mark `activate_unserved` writes when it activates: present,
-- with the activating caller's identity bytes.
def collectionMark (c : Caller) : StoredMark := some (callerValue c)

-- A collection activated by caller `c` writes a mark that allows `c`, so the
-- same caller's later run can restore relationships on it.
theorem activated_mark_is_callers (c : Caller) :
    markAllows (collectionMark c) c = true := by
  -- The written mark's bytes are this caller's bytes.
  simp [collectionMark, markAllows]

-- A collection activated by caller `c` writes a mark that refuses another
-- caller `d`, so `d`'s later run cannot restore relationships on it.
theorem activated_mark_refuses_other (c d : Caller)
    (different : callerValue c ≠ callerValue d) :
    markAllows (collectionMark c) d = false := by
  -- The written mark's bytes are `c`'s, which differ from `d`'s.
  simp [collectionMark, markAllows, different]

end BackupCreatedMark
