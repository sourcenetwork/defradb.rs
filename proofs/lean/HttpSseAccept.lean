/-!
A GraphQL client can list event streams across several Accept fields.
A split positive offer must never be lost. Zero quality, lookalikes and plain reads must never start a stream.

Rust: crates/surfaces/http/src/handlers/graphql/query.rs
`wants_sse`, `graphql_transactional`
-/
namespace HttpSseAccept -- A GraphQL client can list event streams across several Accept fields.

structure Offer where                                               -- Each media range carries its own weight.
  exact : Bool                                                       -- Only the event stream type matches.
  weight : Nat                                                       -- Zero declines the type.

def accepts (offers : List Offer) : Bool :=                          -- Inspect every item, independent of field boundaries.
  offers.any fun item => item.exact && item.weight != 0              -- Require both an exact type and a positive weight.

def stream (subscription : Bool) (offers : List Offer) : Bool :=     -- Choose transport after selecting the operation.
  subscription && accepts offers                                     -- A read always uses the ordinary response.

-- Combining two fields gives the same answer as looking at both separately.
theorem regroup (a b : List Offer) :                                 -- No range disappears when a proxy splits the list.
    accepts (a ++ b) = (accepts a || accepts b) := by                -- Either field can contain the positive offer.
  unfold accepts                                                     -- Compare the same predicate on both sides.
  exact List.any_append                                              -- Searching both lists covers the combined list.

-- Neither a refusal nor a positive lookalike is an explicit offer.
theorem excluded (n : Nat) :                                         -- Even the highest weight cannot repair a different type.
    stream true [⟨true, 0⟩, ⟨false, n⟩] = false := rfl               -- Both ranges fail the predicate.

-- A positive event range cannot turn an ordinary read into a subscription.
theorem ordinary (a : List Offer) : stream false a = false := rfl     -- The operation decides first.

end HttpSseAccept -- An explicit positive event range selects streaming only for subscriptions.
