/-!
A client can separate a JSON subtype and its parameters with spaces or tabs.
Separator space must never block JSON, change quoted values or make a different or broken type valid.

Rust: crates/surfaces/http/src/router/routes.rs
`normalize_json_content_type`, `create_router_with_state_and_body_limits`
-/
namespace HttpJsonSpace -- A client can separate a JSON subtype and its parameters with spaces or tabs.

structure Media where                                                -- Model the parts on either side of the first semicolon.
  json : Bool                                                        -- The subtype must already be a valid JSON subtype.
  padding : Nat                                                      -- Count only trailing spaces and tabs before that separator.
  parameters : List Nat                                              -- Parameter bytes can include spaces, quotes and semicolons.

def normalize (m : Media) : Media :=                                 -- Trim the separator, never the interior of either part.
  if m.json then { m with padding := 0 } else m                      -- Non-JSON types pass through unchanged.

def accepts (m : Media) : Bool := m.json && m.padding == 0           -- The underlying parser expects no padding.

-- Any amount of allowed separator padding gives the same accepted request.
theorem separators (n : Nat) (p : List Nat) :                        -- Vary both the layout and the parameter text.
    accepts (normalize ⟨true, n, p⟩) = true := rfl                   -- The parser sees a valid subtype.

-- Even quoted separators remain part of the original parameter text.
theorem keep_parameters (m : Media) :                                -- This holds for arbitrary parameter bytes.
    (normalize m).parameters = m.parameters := by                     -- Trimming the subtype never rewrites parameters.
  unfold normalize                                                   -- Consider each branch of the type check.
  split <;> rfl                                                      -- Both branches retain the same bytes.

-- Trimming cannot repair a broken subtype or admit another type.
theorem reject (n : Nat) (p : List Nat) :                           -- Invalid subtypes stay invalid regardless of padding.
    accepts (normalize ⟨false, n, p⟩) = false := rfl                 -- The original rejection survives.

end HttpJsonSpace -- Only legal separator padding changes before JSON extraction.
