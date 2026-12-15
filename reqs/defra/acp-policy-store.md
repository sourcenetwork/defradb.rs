# `defra.acp.policy_store`: A document policy is a chain of signed revisions

- **Parents:** ["defra.acp"]

A DAC policy has one owner and a history of revisions. Each revision is a signed, content-addressed block holding the policy text and its owner's DID; the genesis also holds a nonce, and every later revision names the policy and the one revision it follows. A revision is identified by the CID of its block, which covers the text, the revision it follows and the signature. Revisions are never changed or removed. Policies are kept on one node for now: none is exchanged with peers.

# `defra.acp.policy_store.genesis`: Adding a policy publishes its genesis

- **Parents:** ["defra.acp.policy_store"]

Adding a DAC policy publishes its genesis, after the checks a policy is added with. It is signed by the acting identity when the request carries that identity's signing key (an in-process request on a node that signs) or the process holds it (an FFI identity), as a block is signed, and by the node otherwise; the signer is the policy's owner. With neither key the add is refused with `a policy revision must be signed by its owner, but the node holds no key for <identity> and has no identity of its own`. The nonce is the node's next policy counter, or the counter the caller names. The policy ID is the lowercase hex SHA-256 of `defra.acp.policy`, a zero byte, the genesis's CID, a zero byte and the nonce: the same text added by the same owner with the same nonce gets the same ID, and the same text added by another owner another ID.

# `defra.acp.policy_store.publish_revision`: The owner publishes a later revision

- **Parents:** ["defra.acp.policy_store"]

A policy's owner publishes a new revision of it, naming the revision it follows or, when it names none, following the current revision (`defra.acp.policy_store.fork_rule`). It is checked as a policy is when added, and against every revision it follows (`defra.acp.policy_language.revisions`). The answer is the stored revision, `{"PolicyID": <id>, "CID": <cid>, "Follows": <cid>, "Owner": <did>, "State": <state>}`. Over HTTP it is `POST /api/v0/acp/document/policy/{id}/revision`, with the policy text as the body and `?follows=<cid>` to name the revision it follows; the CLI has no command for it yet. It needs the node permission `dac-policy-add`. Nothing is stored when it is refused:

- the node holds no genesis of the policy: `policy <id> is not held`;
- it would be signed by anyone but the owner: `only the owner of policy <id> publishes its revisions: the owner is <owner>, but this revision would be signed by <signer>`;
- the revision it names is not a CID: `invalid revision CID '<text>': <reason>`; is not a held revision of the policy: `revision <cid> of policy <id> is not held`; or lost a fork: `revision <cid> of policy <id> lost a fork, and no revision may follow it`;
- the text breaks a rule alone or with the revisions it follows: `failed to publish a revision of policy <id>: <reason>`, where the reason is the one the policy language gives (`invalid policy: ...`).

A revision that follows a revision another already follows is stored: the owner forks the policy, and both sides are kept.

# `defra.acp.policy_store.fork_rule`: Which revisions are in force

- **Parents:** ["defra.acp.policy_store"]

When two or more held revisions follow the same revision, the one with the lowest CID, compared by its binary form, wins. The others are void, and so is every revision that follows a void one. The revisions that are not void form one chain from the genesis; its last is the current revision. The answer depends only on the revisions held, never on the order they were published in. `GET /api/v0/acp/document/policy/{id}/revisions` lists every revision the node holds as `publish_revision` answers one, the chain in force first from the genesis and then the others by CID, each with its state: `current`, `inForce`, `void`, or `detached` for a revision whose history the node does not hold. A policy the node does not hold is refused with `policy <id> is not held`.
