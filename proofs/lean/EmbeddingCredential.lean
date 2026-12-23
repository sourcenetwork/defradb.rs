/-!
A node has one embedding endpoint and one secret. A schema may choose another
endpoint, but cannot choose where the node sends its secret. Endpoints below
are already normalized by Rust's whitespace and trailing-slash normalization.
Rust owner: crates/database/db/src/search/embedding.rs api_key_for_url.
-/
namespace EmbeddingCredential

/-- A nonempty trusted endpoint must match the actual request endpoint. -/
def allowed (trusted actual : String) : Bool :=
  !trusted.isEmpty && decide (actual = trusted)

/-- Dispatch selects the node secret only when the endpoint is trusted. -/
def credential (trusted actual secret : String) : String :=
  if allowed trusted actual then secret else ""

/-- An empty trusted endpoint never authorizes a secret. -/
theorem empty_denied (actual secret : String) :
    credential "" actual secret = "" := by
  have empty : "".isEmpty = true := by decide
  simp [credential, allowed, empty]

/-- A schema-selected different endpoint never receives the node secret. -/
theorem foreign_denied (trusted actual secret : String) (different : actual ≠ trusted) :
    credential trusted actual secret = "" := by
  simp [credential, allowed, different]

/-- A configured, nonempty matching endpoint receives the node secret. -/
theorem matching_receives (trusted secret : String) (nonempty : trusted.isEmpty = false) :
    credential trusted trusted secret = secret := by
  simp [credential, allowed, nonempty]

end EmbeddingCredential
