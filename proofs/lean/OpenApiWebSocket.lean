-- A client reads the response keys for the GraphQL WebSocket route.
-- The handler only returns 501, so the document must promise no success.
-- Rust: crates/surfaces/http/src/openapi.rs operation and responses_for.
--
-- `responses_for` takes the responses `operation()` produced and, for
-- `/graphql/ws`, drops the generic success and adds the 501 refusal. The
-- default error response is inherited by every operation, so it survives.
-- This file models that publish step over the inherited keys, not the answer
-- it is supposed to give: undoing the drop, or leaving out the refusal, makes
-- a theorem below fail.

-- The keys a published WebSocket entry lists: the refusal it always returns,
-- then every inherited key except the success it must not advertise.
def published (inherited : List String) : List String :=
  "501" :: inherited.filter (fun key => key != "200")

-- A visible WebSocket entry promises no success: it lists no "200".
-- This is the property the Red TLA+ config breaks by keeping the generic 200.
theorem published_advertises_no_success (inherited : List String) :
    "200" ∉ published inherited := by
  simp [published]

-- A visible WebSocket entry always names its refusal: "501" is listed for
-- every inherited key set, including one that already held it.
theorem published_advertises_the_refusal (inherited : List String) :
    "501" ∈ published inherited := by
  simp [published]

-- Publishing keeps every inherited key it must not drop, so the default error
-- response every operation inherits survives, as do any other status codes
-- the operation already declared.
theorem published_keeps_every_other_key (inherited : List String) (key : String)
    (present : key ∈ inherited) (not_success : key ≠ "200") :
    key ∈ published inherited := by
  simp only [published, List.mem_cons]
  exact Or.inr (List.mem_filter.mpr ⟨present, by simpa using not_success⟩)
