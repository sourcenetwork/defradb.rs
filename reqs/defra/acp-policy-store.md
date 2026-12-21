# `defra.acp.policy_store`: A document policy is a chain of signed revisions

- **Parents:** ["defra.acp"]

A DAC policy has one owner and a history of revisions. Each revision is a signed, content-addressed block holding the policy text and its owner's DID; the genesis also holds a nonce, and every later revision names the policy and the one revision it follows. A revision is identified by the CID of its block, which covers the text, the revision it follows and the signature. Revisions are never changed or removed. Policies are kept on one node for now: none is exchanged with peers.

# `defra.acp.policy_store.genesis`: Adding a policy publishes its genesis

- **Parents:** ["defra.acp.policy_store"]

Adding a DAC policy publishes its genesis, after the checks a policy is added with. Its owner is the authenticated caller (`defra.acp.policy_store.owner`). With neither the caller's key nor one of its own the add is refused with `a policy revision must be signed by its owner, but the node holds no key for <identity> and has no identity of its own`. The nonce is the node's next policy counter, or the counter the caller names. The policy ID is the lowercase hex SHA-256 of `defra.acp.policy`, a zero byte, the genesis's CID, a zero byte and the nonce: the same text added by the same owner with the same nonce gets the same ID, and the same text added by another owner another ID.

# `defra.acp.policy_store.owner`: The caller owns what it publishes, signed by it or attested by the node

- **Parents:** ["defra.acp.policy_store"]

A policy revision, a collection version (`defra.acp.collection_identity.owner`) and a bump (`defra.acp.relationship_collection.bump`) name their owner, and only the owner publishes them. The owner is the authenticated caller, whether or not the node holds the caller's key; the node owns what it publishes only for a request with no identity. When the request carries the caller's signing key or the process holds it (an in-process request on a node that signs, an FFI identity), the caller signs the record. Otherwise the node signs it with its own key and the record still names the caller as its owner: the node attests the caller. What is stored tells the two apart, since an attested record's signer is not its owner; a peer accepts only records signed by their owner, so attested records do not leave this node. The answer of a publish names the caller as `Owner` either way.

# `defra.acp.policy_store.publish_revision`: The owner publishes a later revision

- **Parents:** ["defra.acp.policy_store"]

A policy's owner publishes a new revision of it, naming the revision it follows or, when it names none, following the current revision (`defra.acp.policy_store.fork_rule`). It is checked as a policy is when added, and against every revision it follows (`defra.acp.policy_language.revisions`). The answer is the stored revision, `{"PolicyID": <id>, "CID": <cid>, "Follows": <cid>, "Owner": <did>, "State": <state>}`. Over HTTP it is `POST /api/v0/acp/document/policy/{id}/revision`, with the policy text as the body and `?follows=<cid>` to name the revision it follows; with the CLI it is `defradb client acp document policy publish --policyID <id> [--follows <cid>] <policy>`. It needs the node permission `dac-policy-add`. Nothing is stored when it is refused:

- the node holds no genesis of the policy: `policy <id> is not held`;
- its caller is not the owner: `only the owner of policy <id> publishes its revisions: the owner is <owner>, but this revision is published by <caller>`, where a request with no identity is published by the node;
- the revision it names is not a CID: `invalid revision CID '<text>': <reason>`; is not a held revision of the policy: `revision <cid> of policy <id> is not held`; or lost a fork: `revision <cid> of policy <id> lost a fork, and no revision may follow it`;
- the text breaks a rule alone or with the revisions it follows: `failed to publish a revision of policy <id>: <reason>`, where the reason is the one the policy language gives (`invalid policy: ...`).

A revision that follows a revision another already follows is stored: the owner forks the policy, and both sides are kept.

# `defra.acp.policy_store.fork_rule`: Which revisions are in force

- **Parents:** ["defra.acp.policy_store"]

When two or more held revisions follow the same revision, the one with the lowest CID, compared by its binary form, wins. The others are void, and so is every revision that follows a void one. The revisions that are not void form one chain from the genesis; its last is the current revision. The answer depends only on the revisions held, never on the order they were published in. `GET /api/v0/acp/document/policy/{id}/revisions` (CLI: `defradb client acp document policy revisions --policyID <id>`) lists every revision the node holds as `publish_revision` answers one, the chain in force first from the genesis and then the others by CID, each with its state: `current`, `inForce`, `void`, or `detached` for a revision whose history the node does not hold. A revision that another held revision follows the same revision as carries `"Forked": true`; the field is absent otherwise. A policy the node does not hold is refused with `policy <id> is not held`.
