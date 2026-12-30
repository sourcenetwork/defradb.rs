-- Rust: document/src/encoding.rs. Lift the existing scalar hex conversion
-- across optional sequences and lists without changing null positions.
namespace ByteJson -- The scalar encoder is supplied by the document layer.

variable (hex : List UInt8 → String) -- Use the same lowercase-hex encoder for every present value.

def render (xs : List (Option (List UInt8))) := xs.map (Option.map hex) -- Keep each missing position and convert only actual bytes.

-- A present list entry uses the ordinary scalar token.
theorem present (bytes : List UInt8) (tail : List (Option (List UInt8))) : -- Use the definition above.
    render hex (some bytes :: tail) = some (hex bytes) :: render hex tail := rfl -- The first item is converted and the rest are still in order.

-- A missing entry stays in its original slot.
theorem absent (tail : List (Option (List UInt8))) : -- Use the definition above.
    render hex (none :: tail) = none :: render hex tail := rfl -- The tail follows the null rather than replacing it.

-- A byte list has the same number of entries after rendering.
theorem positions (xs : List (Option (List UInt8))) : (render hex xs).length = xs.length := by -- Use the definition above.
  exact List.length_map xs (Option.map hex) -- No absent entry is filtered out.

-- A present empty list never becomes an absent one.
theorem empty : (some ([] : List (List UInt8))).map (List.map hex) ≠ none := by -- Use the definition above.
  exact Option.noConfusion -- An empty list is present.

end ByteJson -- Literal text is outside the typed bytes domain.
