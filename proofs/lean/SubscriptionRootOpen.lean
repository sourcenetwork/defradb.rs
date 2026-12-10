/-!
A subscription's root must be scopeable to one changed document or commit.
Collection names may start with an underscore. Aggregates, encrypted query
roots and system selections do not have that subscription shape. This models
`root_shape` in `crates/engine/query/src/subscription.rs`; schema lookup and
authorization still decide whether a collection exists and can be read.
-/
namespace SubscriptionRootOpen
-- Syntactic classes distinguished by the subscription parser.
inductive Root where
  -- A plain collection selection.
  | collection
  -- A legal collection whose name begins with an underscore.
  | underscoreCollection
  -- The _commits root scopes by commit CID rather than document ID.
  | commits
  -- A top-level COUNT, SUM, AVG, MIN or MAX.
  | aggregate
  -- A query-only system selection such as _cursor.
  | system
  -- An encrypted query root, which subscriptions do not expose.
  | encrypted
  -- GraphQL introspection is not a subscription selection.
  | introspection
  deriving DecidableEq
-- Collection and commit roots alone support subscription scoping.
def accepted : Root → Bool
  | .collection | .underscoreCollection | .commits => true
  | .aggregate | .system | .encrypted | .introspection => false
-- Prefixing a legal collection name with an underscore does not change acceptance.
theorem underscore_is_collection : accepted .underscoreCollection = accepted .collection := by
  rfl
-- Encrypted query roots cannot silently become ordinary collection subscriptions.
theorem encrypted_refused : accepted .encrypted = false := by
  rfl
-- Every accepted root supports the document or commit scoping operation.
theorem accepted_has_scope (root : Root) (ok : accepted root = true) :
    root = .collection ∨ root = .underscoreCollection ∨ root = .commits := by
  cases root <;> simp_all [accepted]
end SubscriptionRootOpen
