# `defra.acp.collection_identity`: A collection with a policy is bound to its owner and its policy

- **Parents:** ["defra.acp"]

With document ACP, a collection with a `@policy` has one owner, read from its identity, and is bound to its policy for good. Each of its versions is a record naming the collection ID, the version ID, the policy, the resource, the policy revision the version is on, the version it follows, and the owner. The first version, the collection's genesis, states its owner and is signed by nobody: the same definition naming the same owner is the same record, byte for byte, on every node. Every later version is signed by that owner. A collection without a policy, or on a node without document ACP, is unchanged.

# `defra.acp.collection_identity.owner`: The collection ID commits to its owner, policy and nonce

- **Parents:** ["defra.acp.collection_identity"]

Defining a collection with `@policy(id:, resource:)` publishes its first version. Its owner is the DID the `owner:` argument of `@policy` names, when given; otherwise the authenticated caller, and for a request with no identity the node. The owner is stated, not proven: naming someone as owner gives the namer nothing, since everything only the owner may do (a later version, a bump) needs the owner's own signature, checked against the owner the collection ID commits to. The collection ID commits to the owner's DID, the policy ID, the resource, the definition and the `nonce:` argument of `@policy` when given; the version ID also commits to the policy revision. So two nodes that define the same schema under the same policy naming the same owner (and nonce) define the same collection, with no key involved, and the same schema is two collections when it names two owners, or one owner with two nonces. The collection's `Policy` shows `ID`, `ResourceName`, `Revision`, `Owner` and, when given, `Nonce`. An `owner:` that is not a DID is refused with `invalid owner '<text>' of collection <name>: <reason>`. With no owner named, no caller identity and no identity of the node's own, the definition is refused with `a collection with a policy names its owner, but the @policy directive names none, the request has no identity and the node has no identity of its own. Collection: <name>`.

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

A patch to a collection with a policy publishes a new version record following the one in force, owned by the collection's owner and signed with the owner's key (the caller's own, or the node's for the node's own collection). A patch whose caller is not the owner is refused, and nothing is changed: `only the owner of collection <name> publishes its versions: the owner is <owner>, but this version is published by <caller>`. A caller whose key the node does not hold publishes a version attested by the node, which only this node takes (`defra.acp.exchange.attested`).
