-- Rust: crates/foundation/schema/src/field_kind.rs, FieldKind::deserialize.
-- A missing key may take a default. A supplied member of the wrong JSON
-- type must not disappear, even behind a higher-priority identifier.
namespace RelationMembers -- Separate type checking from variant selection.

inductive Member where -- Presence and type of one recognized key.
  | absent -- Omitted, so a default is possible.
  | valid -- Supplied with the expected type.
  | wrong -- Supplied with any other type, including null.

def accepts : Member → Bool -- Missing and well-typed members are allowed.
  | .wrong => false -- No coercion to an empty identifier or singular field.
  | _ => true -- Apply defaults only after validation.

def valid (c r n a : Member) : Bool := -- CollectionID, RelativeID, Name and Array.
  accepts c && accepts r && accepts n && accepts a -- A recognized member is never silently ignored.

-- A malformed collection identifier cannot become a self-reference.
theorem collection (r n a : Member) : valid .wrong r n a = false := rfl -- The first invalid member stops decoding.

-- No other supplied member can hide a bad type, regardless of which identifier wins.
theorem allChecked (c r n a : Member) : valid c r n a = true ↔ -- Exact acceptance criterion.
    accepts c = true ∧ accepts r = true ∧ accepts n = true ∧ accepts a = true := by -- All four checks must succeed.
  simp only [valid, Bool.and_eq_true, and_assoc] -- Expand the conjunction, preserving order.

-- A missing Array is allowed when the collection identifier has the right type.
theorem singular : valid .valid .absent .absent .absent = true := rfl -- Nothing else is required.

end RelationMembers -- Native tests check precedence and exact decoded strings.
