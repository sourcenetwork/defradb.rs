# `defra.acp.collection_identity`: A collection with a policy is bound to its owner and its policy

- **Parents:** ["defra.acp"]

With document ACP, a collection with a `@policy` has one owner, read from its identity, and is bound to its policy for good. Its first version, and each later one, is a signed record naming the collection ID, the version ID, the policy, the resource, the policy revision the version is on, the version it follows, and the owner. A collection without a policy, or on a node without document ACP, is unchanged.

# `defra.acp.collection_identity.owner`: The collection ID commits to its owner, policy and nonce

- **Parents:** ["defra.acp.collection_identity"]

Defining a collection with `@policy(id:, resource:)` publishes its first version, owned by the authenticated caller, signed by its key or attested by the node as `defra.acp.policy_store.owner` says; a request with no identity defines a collection the node owns. The collection ID commits to the owner's DID, the policy ID, the resource, the definition and the `nonce:` argument of `@policy` when given; the version ID also commits to the policy revision. So the same schema under the same policy is two collections when two owners define it, or one owner with two nonces. The collection's `Policy` shows `ID`, `ResourceName`, `Revision`, `Owner` and, when given, `Nonce`. With no key to sign the definition is refused with `a collection with a policy must be signed by its owner, but the node holds no key for the caller and has no identity of its own. Collection: <name>`.

# `defra.acp.collection_identity.field_bindings`: The collection ID commits to its fields' bindings

- **Parents:** ["defra.acp.collection_identity"]

The collection ID and version ID of a collection with a policy commit to each field's `@policy(relation:)` binding and its `@immutable`, governed or not, as a governed collection's always did: the same schema with and without a binding, or with and without `@immutable` on a field, is two collections, and a node that receives the definition derives the same IDs and keeps the binding and the immutability. A collection without a policy and without `@governed(root:)` commits to neither, so its IDs are what they were before bindings existed (the golden IDs of `collection_version::one_many` and `collection_version::get_collection_version` are unchanged). A governed collection's IDs are unchanged.

# `defra.acp.collection_identity.start_revision`: The first version names the revision it starts on

- **Parents:** ["defra.acp.collection_identity"]

`@policy(revision: "<cid>")` names the policy revision the collection starts on; without it, the collection starts on the policy's current revision as the node holds it (`defra.acp.policy_store.fork_rule`). A revision that is not a CID is refused with `invalid policy revision '<text>' of collection <name>: <reason>`, one that lost a fork with `collection <name> starts on revision <cid> of policy <id>, which lost a fork`, and one the node does not hold with `collection <name> starts on revision <cid> of policy <id>, which this node does not hold`. The resource must satisfy the resource interface in that revision. Collections of one policy may start on different revisions; each is judged under its own (`defra.acp.relationship_collection.revision_in_force`).

# `defra.acp.collection_identity.not_branchable`: A branchable collection cannot have a policy

- **Parents:** ["defra.acp.collection_identity"]

With document ACP, a collection that is both `@branchable` and has a `@policy` is refused with `a branchable collection cannot have a policy for now. Collection: <name>`, and nothing is created.

# `defra.acp.collection_identity.policy_fixed`: A policy is never attached to an existing collection

- **Parents:** ["defra.acp.collection_identity"]

A collection's ID commits to its policy, so a patch that gives a policy to a collection that has none, governed or not, is refused with `collection policy cannot be mutated.`, and the collection keeps having none.

# `defra.acp.collection_identity.later_version`: Only the owner publishes a later version

- **Parents:** ["defra.acp.collection_identity"]

A patch to a collection with a policy publishes a new version record following the one in force, owned by the collection's owner. A patch whose caller is not the owner is refused, and nothing is changed: `only the owner of collection <name> publishes its versions: the owner is <owner>, but this version is published by <caller>`.
