# `defra.acp.collection_identity`: A collection with a policy is bound to its owner and its policy

- **Parents:** ["defra.acp"]

With document ACP, a collection with a `@policy` has one owner, read from its identity, and is bound to its policy for good. Its first version, and each later one, is a signed record naming the collection ID, the version ID, the policy, the resource, the policy revision the version is on, the version it follows, and the owner. A collection without a policy, or on a node without document ACP, is unchanged.

# `defra.acp.collection_identity.owner`: The collection ID commits to its owner, policy and nonce

- **Parents:** ["defra.acp.collection_identity"]

Defining a collection with `@policy(id:, resource:)` publishes its first version, signed by the acting identity when the request carries its signing key or the process holds it, and by the node otherwise; the signer is the collection's owner. The collection ID commits to the owner's DID, the policy ID, the resource, the definition and the `nonce:` argument of `@policy` when given; the version ID also commits to the policy revision. So the same schema under the same policy is two collections when two owners define it, or one owner with two nonces. The collection's `Policy` shows `ID`, `ResourceName`, `Revision`, `Owner` and, when given, `Nonce`. With no key to sign the definition is refused with `a collection with a policy must be signed by its owner, but the node holds no key for the caller and has no identity of its own. Collection: <name>`.

# `defra.acp.collection_identity.start_revision`: The first version names the revision it starts on

- **Parents:** ["defra.acp.collection_identity"]

`@policy(revision: "<cid>")` names the policy revision the collection starts on; without it, the collection starts on the policy's current revision as the node holds it (`defra.acp.policy_store.fork_rule`). A revision that is not a CID is refused with `invalid policy revision '<text>' of collection <name>: <reason>`, one that lost a fork with `collection <name> starts on revision <cid> of policy <id>, which lost a fork`, and one the node does not hold with `collection <name> starts on revision <cid> of policy <id>, which this node does not hold`. The resource must satisfy the resource interface in that revision. Until bumps exist, the node's permission engine holds one revision of a policy: the first collection of the policy defined on the node fixes it to the revision that collection starts on, and a later collection of the policy that starts on another is refused with `collection <name> starts on revision <cid> of policy <id>, but this node's collections of the policy are on revision <cid>: moving to another revision takes a bump, which is not built yet`.

# `defra.acp.collection_identity.not_branchable`: A branchable collection cannot have a policy

- **Parents:** ["defra.acp.collection_identity"]

With document ACP, a collection that is both `@branchable` and has a `@policy` is refused with `a branchable collection cannot have a policy for now. Collection: <name>`, and nothing is created.

# `defra.acp.collection_identity.policy_fixed`: A policy is never attached to an existing collection

- **Parents:** ["defra.acp.collection_identity"]

A collection's ID commits to its policy, so a patch that gives a policy to a collection that has none, governed or not, is refused with `collection policy cannot be mutated.`, and the collection keeps having none.
