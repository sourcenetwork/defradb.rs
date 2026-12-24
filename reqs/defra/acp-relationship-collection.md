# `defra.acp.relationship_collection`: A document policy's relationships are a log of signed operations

- **Parents:** ["defra.acp"]

With document ACP, every DAC policy has one relationship collection: a log of signed, immutable operations that grant and revoke relations, create documents, and bump collections to a later policy revision. Nothing in it is changed or removed. Which relationships hold is a function of the operations the node holds, computed by fixed rules (who may grant what, a revocation cancelling every grant it had not seen, a revocation or a bump withdrawing tentative work it had not seen), and the permission checks of every read and write decide from that. Collections without a policy and node access control are unchanged. A node exchanges its operations with the peers it replicates the policy's collections with (`defra.acp.exchange`), and an operation it attested for a caller whose key it does not hold stays on it (`defra.acp.exchange.attested`).

# `defra.acp.relationship_collection.operation`: An operation is a signed block and the document it links

- **Parents:** ["defra.acp.relationship_collection"]

An operation is two content-addressed blocks: an operation document, naming the policy, the operation's author (a DID) and the action, and a collection block naming the policy, the operation document's CID and the operations its author had seen (its parents: the heads of the log when it was written, or, for an operation after the first of a request, the request's operation before it, `defra.acp.relationship_collection.request_chain`), both signed by one key. Its identity is the collection block's CID. The author signs it with its own key when the request carries it or the process holds it; otherwise the node signs it and attests that the authenticated caller is its author. A node writes an operation only once it holds every operation it names, so every operation has its whole causal past. An operation its own causal past does not authorize is kept, refused, and an operation received from elsewhere may name it as a parent; the node itself does not: the parents it names are its heads with every refused operation among them replaced by that operation's parents. The operations of a policy are listed in process and over HTTP with `GET /api/v0/acp/document/policy/{id}/operations` (CLI: `defradb client acp document operations --policyID <id>`), which needs `dac-status`: each as `{"CID": <cid>, "Author": <did>, "Parents": [<cid>...], "Action": <action>, "State": <state>, "Final": <bool>}`, with `"Attested": true` added when the operation was signed by a node for its author (its signer is not its author), so no peer takes it and it never leaves the node, where the action is `{"Grant": {"Object": <id>, "Relation": <r>, "Subject": <subject>}}`, `{"Revoke": ...}`, `{"Create": {"Object": <docID>, "Collection": <id>, "Links": [...]}}` or `{"Bump": {"Collection": <id>, "Version": <cid>}}`, and the state is `valid`, `void` or `refused`, in the order of their CIDs. A policy the node does not hold is refused with `policy <id> is not held`.

# `defra.acp.relationship_collection.grant`: Adding a relationship records a grant

- **Parents:** ["defra.acp.relationship_collection"]

`AddDACActorRelationship` runs the checks of `defra.acp.dac.relationship_checks`, unchanged, and then records a grant operation by the caller. A relationship already held records nothing and answers `existedAlready: true`. The grant counts when its author owns the object or holds a relation that manages the granted one, through grants that count, in what the grant had seen. A grant to `*` gives the relation to every actor, for who may grant as for who reads, and a grant to `<resource>:<id>#owner` gives it to that object's owner. A grant the log does not count is not recorded, and the change is refused with `failed to add document actor relationship with acp: the relationship log of policy <id> refuses this operation by <did>: it is not authorized in what its author has seen`.

# `defra.acp.relationship_collection.revoke`: Deleting a relationship records a revocation

- **Parents:** ["defra.acp.relationship_collection"]

`DeleteDACActorRelationship` runs the same checks and then records a revoke operation by the caller; a relationship not held records nothing and answers `recordFound: false`. A revocation cancels every grant of the same relationship that it had seen, so the relationship stops holding; granting it again afterwards restores it. A revocation also voids what the revoked actor did on the strength of the relation without the revocation having seen it, such as a manager's later grants. A revocation the log does not count is refused as a grant is, with `delete` in place of `add`.

# `defra.acp.relationship_collection.no_node_admin`: A node administrator changes relationships as anyone does

- **Parents:** ["defra.acp.relationship_collection"]
- **Scenarios:** ["administrative_relationship_tests::a_node_administrator_changes_no_relationship_it_neither_owns_nor_manages"]
- **Scope:** "crate test, not testo: the routes a node administrator once had are an embedder's Rust API (`ActingFor`, a document projector) that no testo client reaches; HTTP, the CLI and FFI never had them"

Only an author the relationship log admits records a grant or a revocation (`defra.acp.relationship_collection.grant`, `.revoke`), and no node permission makes one. A node administrator, an identity holding the node permissions `dac-bypass`, `dac-relation-add` and `dac-relation-delete`, the node's own identity included, that adds or deletes a relationship on a document it neither owns nor manages is refused as any other identity is, with the same error, `UNAUTHORIZED: not document owner, cannot add actor relationship` (`delete` for a delete), wrapped as `defra.acp.dac.relationship_checks` wraps it. This holds on every route: the public relationship routes, an embedder's change made for an actor in a node-owned transaction (`ActingFor`), and a document projector, which has no administrator's write to call. Nothing is written. A node administrator's DAC bypass for reading documents is unchanged.

# `defra.acp.relationship_collection.create`: Creating a document records its create

- **Parents:** ["defra.acp.relationship_collection"]

Creating a document in a collection with a policy records a create operation naming the document, its collection and the documents it links through `@policy(relation:)` fields, in the transaction that writes the document's first block. Its author is the author of that block (`defra.acp.documents.signed`): the caller, or the node for a request with no identity. That author is the document's creator and owner: a create of a document by anyone but its creator is refused, never an input error, and two creates of one document by its creator count as one. The create counts when the collection's `create` (or `weak_create`) admits its author in what it had seen; otherwise nothing is written and the create fails with `not authorized to create document <docID> in its collection: the relationship log of policy <id> refuses its create by <did>`. A document whose create stops counting (a weak create a revocation had not seen) does not exist for queries once its blocks are judged again: none of them counts (`defra.acp.documents`). A document created without an identity is created by the node, which owns it.

# `defra.acp.relationship_collection.request_chain`: The operations of one request form a chain

- **Parents:** ["defra.acp.relationship_collection"]
- **Scenarios:** ["acp::dac::create_gate::request_chain::a_create_may_link_to_a_document_created_earlier_in_the_same_request", "acp::dac::create_gate::request_chain::a_create_before_the_document_it_links_to_is_refused"]

The operations one request writes to a policy's log form a chain: the first names the heads of the log as the request read them, and each later one names only the operation the request wrote before it, in the order the request names them (the documents of a create list in list order, then the next mutation field's). A request that creates N documents therefore leaves one head in the log, and requests running at the same time leave one head each. So a create sees every create its request made before it: a create may link to a document created earlier in the same request, and a `create` rule that needs the linked document (`create: parent->read`) admits it exactly as it would if the linked document had been created by an earlier request. Order within the request counts: a create that links to a document the same request creates after it has not seen that document and is refused with `not authorized to create document <docID> in its collection: the relationship log of policy <id> refuses its create by <did>`, and nothing of the request is stored. Every signer, local or remote, writes the same chain.

# `defra.acp.relationship_collection.collection_object`: Relations on the collection itself

- **Parents:** ["defra.acp.relationship_collection"]

A collection with a policy is an object of its resource, owned by the collection's owner. `AddDACActorRelationship` and `DeleteDACActorRelationship` with the collection's ID as the document grant and revoke relations on it. A `create` or `weak_create` naming a relation (`create: creator`) admits the actors holding that relation on the collection: the owner grants `creator` to an actor on the collection, and from then on that actor may create documents.

# `defra.acp.relationship_collection.bump`: The owner moves a collection to a later policy revision

- **Parents:** ["defra.acp.relationship_collection"]

The owner of a collection with a policy bumps it to a revision of its policy: in process, and over HTTP with `POST /api/v0/acp/document/collection/{name}/bump` and `?revision=<cid>`, and with `defradb client acp document bump -c <name> [--revision <cid>]`; without a revision, to the policy's current revision. It needs `dac-policy-add`. It records a new version of the collection on that revision, owned by the owner (`defra.acp.policy_store.owner`) and following the version in force, and a bump operation naming it, and answers `{"Collection": <name>, "Version": <cid>, "Revision": <cid>, "Operation": <cid>}`. From then on permission checks on the collection's documents read that revision, and tentative operations on it that the bump had not seen stop counting. Nothing is written when it is refused:

- the collection does not exist: `collection '<name>' does not exist`; has no policy: `operation requires ACP, but collection has no policy`;
- its caller is not the owner: `only the owner of collection <name> bumps it: the owner is <owner>, but this bump is made by <caller>`;
- the revision is not a CID: `invalid revision CID '<text>': <reason>`; not held: `revision <cid> of policy <id> is not held`; lost a fork: `collection <name> cannot move to revision <cid> of policy <id>, which lost a fork`;
- the revision is not further along the policy's chain than the one in force: `collection <name> is on revision <cid> of policy <id>, and a bump moves a collection only to a later revision`.

# `defra.acp.relationship_collection.revision_in_force`: Each collection is judged under its own revision

- **Parents:** ["defra.acp.relationship_collection"]

The revision in force for a collection is the one it starts on, or the one its owner's latest counting bump names. Permission checks on a document read the policy text of the revision in force for its collection, and so do the checks a relationship change runs. Two collections of one policy may be on different revisions: a collection may start on a revision other than the one the policy's other collections are on, and one may be bumped while another is not.
