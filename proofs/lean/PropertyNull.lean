-- Rust: Document::to_cbor filters whole properties, not nested JSON values.
namespace PropertyNull -- Separate native null from a wrapped JSON null.

inductive Field where -- Child nulls are positions inside a present container.
  | omitted -- The property was never set.
  | plainNull -- The document holds a plain null.
  | jsonNull -- A JSON value wraps a null.
  | container (children : List (Option Nat)) -- A present array or object may contain nulls.

def property : Field → Option (List (Option Nat)) -- Decide whether to include this property.
  | .container xs => some xs -- No recursive null removal.
  | _ => none -- All forms of absence have the same canonical encoding.

def decoded : Option (List (Option Nat)) → Field -- Read back the canonical property.
  | none => .omitted -- An omitted map entry stays absent.
  | some xs => .container xs -- Keep the entire payload.

-- A plain null and a wrapped null both encode as omission.
theorem nullForms : property .plainNull = property .omitted ∧ property .jsonNull = property .omitted := -- Use the definition above.
  ⟨rfl, rfl⟩ -- Both representations drop the complete property.

-- All children of a present container survive, including nulls.
theorem nested (xs : List (Option Nat)) : property (.container xs) = some xs := rfl -- The two sides are identical.

-- Reading and writing the canonical value leaves it unchanged.
theorem stable (f : Field) : property (decoded (property f)) = property f := by -- Use the definition above.
  cases f <;> rfl -- A decode and re-encode cannot change map membership.

end PropertyNull -- The wire fixtures compare the actual canonical byte strings.
