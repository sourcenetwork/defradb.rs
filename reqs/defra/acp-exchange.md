# `defra.acp.exchange`: Nodes exchange document policies with the documents under them

- **Parents:** ["defra.acp"]

A node sends a peer it replicates a collection with under a document policy the policy's revisions, the signed version records of its collections and its relationship log, and takes the peer's in. What it takes in is checked record by record, and what it cannot judge yet waits until what it depends on arrives. Two nodes holding the same records, operations and blocks give the same answers, whatever order those arrived in.

# `defra.acp.exchange.peers`: Which peers a policy is exchanged with

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["acp::dac::p2p::exchange::a_replica_receives_the_policys_log_with_the_documents"]

A node exchanges a policy with each connected peer that is a replicator target of one of the policy's collections (or of every collection), that shares the pubsub topic of one of those collections, that sent it a block of one of those collections, or that asked it for the policy. It does so whenever its log has heads the peer has not received, after a failed exchange, and at least every ten seconds, so a peer learns what the node wrote and the node learns what the peer wrote. One exchange goes both ways: the opener sends what the peer's last known heads do not reach and the peer answers with what the opener's heads do not reach. A node answers a request for a policy none of its collections uses with `policy <id> is not used by this node`, and takes nothing.

# `defra.acp.exchange.bundle`: What a policy exchange carries

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::exchange::a_peer_takes_a_policys_log_and_judges_it_as_its_sender_does", "access::exchange::a_revision_and_a_bump_reach_a_peer_and_the_bump_waits_for_its_version", "acp::dac::p2p::exchange::a_replica_receives_the_policys_log_with_the_documents"]

An exchange carries every revision of the policy the sender holds, void ones included; every signed version record of the policy's collections it holds; every relationship operation it holds beyond the receiver's heads, refused ones included, since later operations may name them as parents; and, for each document a carried create creates, the document's first composite block and its signature block when the sender holds them. Operations that wait for their causal past on the sender are not sent. The receiver takes revisions first, then version records, then operations; it stores each once what it follows is held. A first block binds its document to its verified signer on a receiver that may not read the document, so that receiver judges the create as a reader would; the field values, and so the links the create names, stay with readers.

# `defra.acp.exchange.attested`: A peer takes only what its signer authored

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::exchange::a_peer_refuses_an_attested_revision", "access::relationships::an_operation_signed_by_another_than_its_author_is_refused"]

A node that signs for a caller whose key it does not hold attests the caller's records, operations and blocks. A peer refuses them: a policy revision or collection version whose signer is not the owner it names is refused with `policy revision <cid> is refused: it names <owner> as its owner but is signed by <signer>, and a peer takes only records their owner signed` (`collection version <cid> is refused: ...` for a version); an operation with `operation <cid> of policy <id> is refused: it is signed by <signer>, who is not its author <author>`; a document block, or a document's first block carried with its create, with `block <cid> of document <docID> is refused: it names <author> as its author, but only the node that signed it, <signer>, could attest that, and that is not this node`. A refused record or operation is never stored, and the others in the same exchange are taken. A node does not name an attested operation as a parent of a signed operation, or pin one in a signed block, so its signed writes still reach its peers; an attested write is built on everything, attested or not. Writes made through a node that does not hold the caller's key therefore stay on that node.

# `defra.acp.exchange.records`: Revisions and version records from a peer

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::exchange::a_revision_and_a_bump_reach_a_peer_and_the_bump_waits_for_its_version"]

A received genesis is stored when the policy ID derives from its CID and nonce and the policy passes the publish checks; a later revision when it names the policy, is signed by the genesis's owner, follows a revision held, and passes the publish checks together with the revisions it follows. A received first collection version is stored once the node holds the collection's definition and that definition names the same policy, resource and owner; a later one when the first version's owner signed it and it follows a version held. A version on a revision that lost a fork is refused with `collection version <cid> is refused: it is on revision <cid> of policy <id>, which lost a fork`. A record whose history is not held yet is not stored and is taken when an exchange carries it with that history.

# `defra.acp.exchange.fork`: A fork from peers is kept, both sides

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::exchange::both_sides_of_a_revision_fork_are_kept_and_settled"]

Two revisions of a policy, or two versions of a collection, that follow the same one and arrive from different peers are both stored; the fork rule settles them as for local ones, the losing side listed as `void`. The relationship log is judged again under the revisions left.

# `defra.acp.exchange.creator`: A received create is judged against its document's first block

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::relationships::a_create_by_anyone_but_the_creator_is_refused", "access::relationships::a_received_create_waits_for_its_documents_first_block", "access::relationships::a_squatters_create_that_waited_is_refused_once_the_first_block_arrives", "access::relationships::a_create_naming_another_collection_than_its_first_block_is_refused"]

A create operation received from a peer waits until the node holds its document's first block, merged or carried with the create: the block's verified signer is the document's creator. A create by anyone else is then refused and never counts, and takes nothing from the creator's create, whichever arrived first. A create that names another collection than its first block's, or, once the node holds the block's fields, other links than the block's bound fields, is refused with `operation <cid> is refused: it creates document <docID> in collection <id>, but the document's first block is in collection <id>` or `operation <cid> is refused: it links document <docID> to other documents than the document's first block does`, and is not stored.

# `defra.acp.exchange.waiting`: What waits, and what releases it

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::documents::a_block_pinning_an_unheld_operation_is_held_back_and_released_when_it_arrives", "access::exchange::a_revision_and_a_bump_reach_a_peer_and_the_bump_waits_for_its_version", "acp::dac::p2p::exchange::a_write_that_arrives_before_its_grant_waits_and_then_counts"]

An operation waits for its parents; a received bump also for the version record it names; a received create also for its document's first block. A received document block waits when the node holds no revision of its collection's policy, when its pin names an operation the node does not hold, or when it builds on a first block whose create the node does not hold: it is kept out of the document, is no head of it, and a local write does not build on it. It is merged and judged when what it waits for is stored, and a sweep re-drives what the in-memory index of waiting blocks lost. A document's first block is stored at once and judged when its create arrives.

# `defra.acp.exchange.refused_withdrawal`: A refused withdrawal takes nothing away

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["relationship-log::design::revocation::a_refused_revocation_is_taken_in_alone_and_withdraws_nothing"]

A revocation or a bump its own causal past does not authorize is kept, marked refused, and withdraws nothing: storing it judges only itself, and owes no document of the policy a new judgement.

# `defra.acp.exchange.converge`: Nodes that worked apart converge

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["acp::dac::p2p::exchange::two_nodes_that_worked_apart_converge_on_relationships_and_documents", "acp::dac::p2p::eventually_consistent_demo::eventually_consistent_demo_writer_meets_the_finalizer_first", "acp::dac::p2p::eventually_consistent_demo::eventually_consistent_demo_writer_meets_the_owner_first"]

Nodes that wrote relationship operations, policy revisions, collection bumps and document blocks while apart hold the same operations and revisions once they replicate again in both directions, whichever peer they meet first, and give the same documents: a writer's write the owner stamped before revoking the writer stays on every node; writes the writer made concurrently with or after the revocation, which it had not seen, stop counting on every node and are listed as `void` in the document's history; a write by an actor the owner granted while the writer was away counts.
