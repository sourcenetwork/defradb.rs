# `defra.wasm.acp`: The browser client is a document ACP node

- **Parents:** ["defra.acp"]
- **Scope:** "wasm client only; exempt from testo because no testo client runs the browser client. The crate's wasm tests, run under node by `wasm-bindgen-test-runner`, check every requirement below."

A browser (WASM) client can act as a complete node under document access control: it has a node identity of its own, publishes and revises policies, grants and revokes relationships, writes, bumps and stamps documents, and reports its relationship log. Several clients in one page are separate nodes. They have no transport: what one node would send a peer is exported as bytes and imported on another node through the entry points a node's P2P receive path uses, so a page can carry it by hand and decide when, and whether, it arrives.

# `defra.wasm.acp.node`: A browser node's identity and store

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::three_nodes_that_worked_apart_converge", "acp_simulator::a_node_takes_only_the_stores_it_knows_and_stamps_when_asked"]

`DefraClient.create` takes `nodeKey`, a hex private key, and `nodeKeyType`, `ed25519` (the default) or `secp256k1`: the node's identity, which signs what the node writes for a caller with no key of its own, as a native node's `--identity` key does. A client created with a node key and no `privateKey` acts as its node: its requests carry the node's DID, its writes are signed with the node's key, and `did()` answers the node's DID. `nodeDID()` answers the node's DID, or `undefined` when it has none. `store: "memory"` keeps the database in memory, as `--store memory` does on a native node; without it the store is the origin-private filesystem, and any other value is refused with `unsupported store '<value>': expected 'memory', or no store for the origin-private filesystem`. `autoFinalize: true` turns on automatic stamping, as `--acp-auto-finalize` does, and `autoFinalize()` answers whether it is on. `addCollection` and `addCollectionIfMissing` add collections as the client's identity, so a collection under a policy is owned by it, as over HTTP.

# `defra.wasm.acp.policies`: Policies from a browser node

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::three_nodes_that_worked_apart_converge"]

`addDACPolicy(policy)` publishes the YAML policy as the client's identity and answers `{PolicyID}`. `publishDACPolicyRevision(policyId, policy, follows?)` publishes a revision following `follows`, or the current revision, and answers the revision as `GET /api/v1/acp/document/policy/:id/revisions` lists it: `{PolicyID, CID, Follows?, Owner, State}`. `dacPolicyRevisions(policyId)` answers that list. Errors are the native node's, with the same text.

# `defra.wasm.acp.relationships`: Relationships from a browser node

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::three_nodes_that_worked_apart_converge"]

`addDACActorRelationship(collection, docId, relation, targetActor)` grants the relation as the client's identity and answers `{ExistedAlready}`; `deleteDACActorRelationship(...)` revokes it and answers `{RecordFound}`, as the HTTP routes do. `relationshipOperations(policyId)` answers every operation of the policy's relationship log the node holds, as `GET /api/v0/acp/document/policy/:id/operations` lists them (`CID`, `Author`, `Parents`, `Action`, `State` `valid`, `void` or `refused`, `Final`), followed by the operations the node holds back until their causal past arrives, with `State` `waiting` and `Final` false. `relationships(policyId)` answers what the valid operations give now: `{Tuples: [{Object, Relation, Subject}], Owners: [{Object, Owner}]}`, `Subject` being `{Actor}` or `{Userset: {Object, Relation}}`.

# `defra.wasm.acp.documents`: Bumps, stamps and judgements from a browser node

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::three_nodes_that_worked_apart_converge"]

`bumpCollection(collection, revision?)` bumps the collection to `revision`, or its policy's current one, and answers `{Collection, Version, Revision, Operation}`. `finalizeDocument(collection, docId)` stamps the document and answers `{CID}`. `awaitJudgements()` resolves once the document judgements and automatic stamps the node owes are done. `accessWaits()` answers `{held, waiting}`: how many received blocks the node has held back so far until the records, operations or create they depend on arrived, and how many it holds back now.

# `defra.wasm.acp.link`: Carrying a node's exchange by hand

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::three_nodes_that_worked_apart_converge"]

`policyLogHeads(policyId)` answers the heads of the node's log of the policy. `exportPolicyBundle(policyId, knownHeads?)` answers the bytes a node sends a peer whose log has `knownHeads` in a policy exchange (`/defra-acp/policy-exchange/1`): the policy's revisions, its collections' version records and the operations beyond those heads, as the exchange encodes them (a peer that asks gets the bundle, as over the network); `undefined` when the node holds no revision of the policy. `importPolicyBundle(bytes)` takes such bytes in as a node takes a peer's bundle in, checking every record and operation, storing what it can, keeping waiting what it cannot judge yet and re-driving the blocks held back for what it stored; it answers `{PolicyArrived, RevisionsStored, VersionsStored, Waiting, OperationsStored, Created, Rejected: [{CID, Reason}]}`. A node none of whose collections uses the policy refuses the bytes with `policy <id> is not used by this node` and takes nothing.

`exportCollectionVersion(versionId)` answers `{root, blocks: [{cid, data}]}`, the collection version's definition block and every block it links to that the node holds, and `importCollectionVersion(carried)` stores those blocks and applies the definitions from the oldest, as a node syncing a collection version from a peer does; `setActiveCollectionVersion` then makes it active.

`documentHeads(collection)` answers `[{docID, heads}]` for each document of the collection the node holds. `exportDocument(collection, docId, peer)` answers `{docID, collectionID, creator, heads, blocks: [{cid, data}]}`: the document's heads and every block they link to, as block sync fetches them (the encryption link left out), for the peer whose DID is `peer`. A node that would not serve the document to that peer under its policy, because the peer's DID does not hold `share` on it in the node's log (`defra.acp.exchange.share`), refuses with `document <docID> is not served to <peer>: it does not hold share on it here`. `importDocument(carried, fromPeer?)` stores the blocks, refusing a block whose bytes are not the block its CID names with `carried block <cid> is not the block its CID names`, and merges each composite of the document, parents first, as a block a replicator pushed is merged, so it is verified, judged, held back or refused exactly as one that arrived over P2P; it answers `[{cid, outcome, reason?}]`, `outcome` being `merged`, `skipped` or `rejected`, a block held back being `skipped` with the reason the merge gives, such as `block <cid> of document <docID> waits for its policy's relationship operations`. `accessWaits().waiting` counts it until what it waits for arrives, and a sweep, every minute as on a native node, re-drives what waits. The bytes are the signed blocks and records themselves; nothing is trusted because of how it arrived.

# `defra.wasm.acp.inspect`: Inspecting what a browser node holds and why

- **Parents:** ["defra.wasm.acp"]
- **Scenarios:** ["acp_simulator::a_node_says_why_each_block_has_its_state", "access::documents::explain_shows_the_kept_verdict_until_the_owed_judgement_runs", "access::documents::explain_names_who_reads_shares_and_decrypts", "access::documents::explain_shows_a_copy_the_node_may_not_hold_as_frozen", "acp::dac::p2p::share::an_existing_policy_names_its_readers_as_its_sharers"]

`documentBlocks(collection, docId)` answers `{docID, exists, finalCreate, owner, holders, frozen, blocks, heldBack}` for a document of a collection under a policy, read in one snapshot and changing nothing. `holders` is `{read, share, decrypt}`, the DIDs holding each on the document in the log the node holds, in order, with the defaults and implications of `defra.acp.policy_language.share_decrypt` applied; a document whose create does not count has none. `frozen` says the node's own identity does not hold `share` on a document whose create counts, so the copy is no longer maintained (`defra.acp.exchange.frozen`). `blocks` lists every composite block the node stores of the document, judged against the log it holds now: `{cid, height, author, parents, pin, hasData, delete, state, stamp, keptState, keptStamp, beneathStamp, writerInPin, finalizerInPin, writerInLog, finalizerInLog, awaits, reason}`. `state` is `valid`, `void`, `waiting` or `refused`, the verdict the rules give the block against the log the node holds now; `stamp` says the block is a stamp that counts; `keptState` and `keptStamp` are the verdict the node keeps for it and serves its reads and history from, as its last judgement of the document left it (`keptState` null when it keeps none), and differ from `state` and `stamp` until a judgement the log's change owes has run; `beneathStamp` that such a stamp is above it; the four standing flags say whether the block's author writes or finalizes the document in the view the block pins and in the whole log; `awaits` is `{kind, id}` (`operation`, `block` or `create`) for a waiting block; `reason` says in words why the block has its state, for instance `void: its author does not hold the write permission in the whole log (revoked, its grant void, or the revision in force no longer gives it to that relation), and no counting stamp vouches for it`, or, for a block written by `finalizeDocument` whose author does not finalize the document there, that it is not a stamp. `heldBack` lists the blocks of the document the merge holds back without storing them: `{cid, docID, collectionID, height, parents, pin, hasData, signer, awaiting: [{kind, id}]}`. `heldBackBlocks()` answers that list for every document. A collection with no policy is refused with `collection '<name>' has no document policy`.

`dacPolicyRevisionBody(policyId, cid)` answers the text of a revision the node holds, as its owner published it; one it does not hold is refused with `revision <cid> of policy <id> is not held`. `describePolicyBundle(bytes)` answers what a bundle `exportPolicyBundle` produced carries: `{PolicyID, Revisions, Versions, Operations, FirstBlocks, Heads}`, the counts of each and the sender's heads.
