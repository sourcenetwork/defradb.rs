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

A received genesis is stored when the policy ID derives from its CID and nonce and the policy passes the publish checks; a later revision when it names the policy, is signed by the genesis's owner, follows a revision held, and passes the publish checks together with the revisions it follows. A received first collection version is stored once the node holds the collection's definition and that definition names the same policy, resource and owner; a later one when the first version's owner signed it and it follows a version held. A version on a revision that lost a fork is stored all the same, as the evidence of the fork, and is never in force (`defra.acp.exchange.fork`). A record whose history is not held yet is not stored and is taken when an exchange carries it with that history.

# `defra.acp.exchange.fork`: A fork is kept, both sides, and judged again everywhere alike

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::exchange::both_sides_of_a_revision_fork_are_kept_and_settled", "access::fork::every_arrival_order_of_a_fork_gives_one_state", "access::fork::the_winning_side_arriving_after_a_bump_to_the_losing_side_undoes_the_bump", "access::fork::a_version_on_the_losing_side_is_kept_and_not_in_force", "access::fork::a_local_revision_that_wins_a_fork_undoes_the_bump_to_the_other_side", "access::fork::a_write_refused_after_it_counted_is_set_apart_and_the_owner_stamps_on", "access::fork::a_write_refused_on_arrival_is_kept_apart_and_the_owner_stamps_on", "acp::dac::p2p::fork::nodes_that_learn_a_fork_in_different_orders_converge", "acp::dac::p2p::fork::a_write_refused_under_the_winning_side_is_kept_everywhere_and_the_owner_writes_on"]

Two revisions of a policy, or two versions of a collection, that follow the same one are both stored, whether they were published on the node or arrived from peers, and whichever arrived first; the fork rule settles them (`defra.acp.policy_store.fork_rule`), and both sides travel in the policy's exchanges. A collection version on a revision that lost a fork is stored too, and is not accepted: it takes no part in the fork rule of the collection's versions, nothing that follows it is in force, and a bump that names it has no effect, so the collection stays on the revision it was on. A version on a revision in force can therefore lose only to another such version.

When storing a revision or a version changes which revisions or versions are in force other than by adding revisions after the current one, the node judges the policy's relationship log again from the start under the records it now holds, refused and waiting operations included, in the same transaction, and owes every document of the policy it holds blocks of a new judgement, made as work owed after that commit, a page at a time. An operation or block that counted only under the losing side stops counting, and one refused under it may count. A document block refused under the side in force is kept, refused, whether it arrived before the node learnt that side or after (`defra.acp.documents.refused_kept`), so a block written under the losing side is held by every node it reached, in one state. The revisions, versions in force, operation verdicts, the blocks of each document a node holds with each block's state (valid, void, refused or waiting), and document states a node shows are a function of the revisions, versions, operations and blocks it holds, never of the order they arrived in. On a node that counted such a block, the document's owner still writes and stamps the document: what it writes builds only on blocks that are not refused.

# `defra.acp.exchange.creator`: A received create is judged against its document's first block

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::relationships::a_create_by_anyone_but_the_creator_is_refused", "access::relationships::a_received_create_waits_for_its_documents_first_block", "access::relationships::a_squatters_create_that_waited_is_refused_once_the_first_block_arrives", "access::relationships::a_create_naming_another_collection_than_its_first_block_is_refused"]

A create operation received from a peer waits until the node holds its document's first block, merged or carried with the create: the block's verified signer is the document's creator. A create by anyone else is then refused and never counts, and takes nothing from the creator's create, whichever arrived first. A create that names another collection than its first block's, or, once the node holds the block's fields, other links than the block's bound fields, is refused with `operation <cid> is refused: it creates document <docID> in collection <id>, but the document's first block is in collection <id>` or `operation <cid> is refused: it links document <docID> to other documents than the document's first block does`, and is not stored.

# `defra.acp.exchange.waiting`: What waits, and what releases it

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::documents::a_block_pinning_an_unheld_operation_is_held_back_and_released_when_it_arrives", "access::documents::a_block_on_a_waiting_first_block_merges_when_a_later_judgement_counts_the_create", "access::exchange::a_revision_and_a_bump_reach_a_peer_and_the_bump_waits_for_its_version", "acp::dac::p2p::exchange::a_write_that_arrives_before_its_grant_waits_and_then_counts"]

An operation waits for its parents; a received bump also for the version record it names; a received create also for its document's first block. A received document block waits when the node holds no revision of its collection's policy, when its pin names an operation the node does not hold, or when it builds on a first block whose create the node does not hold: it is kept out of the document, is no head of it, and a local write does not build on it. It is merged and judged when what it waits for is stored, and a sweep re-drives what the in-memory index of waiting blocks lost. A document's first block is stored at once and judged when its create arrives. A block that waits on a document's first block is merged by the commit that judges that first block, whether the judgement is made when a block arrives or later, as work owed after the operations that decide it were stored.

# `defra.acp.exchange.chunks`: A peer's chunk waits until its parent counts

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::chunk_wait::a_chunk_that_arrives_first_waits_until_its_parent_is_judged_later", "access::chunk_wait::a_chunk_that_arrives_first_waits_until_its_parents_first_block_merges", "access::chunk_wait::a_chunk_follows_its_parent_when_the_parent_stops_counting", "access::chunk_wait::a_writers_chunk_waits_until_the_grant_that_lets_its_signer_write_arrives", "chunk::replicate_protected::a_chunk_that_arrives_before_its_parent_merges_when_the_parent_arrives", "chunk::replicate_protected::a_chunk_waits_while_its_parent_does_not_count"]

A chunk a peer sends of a parent document under a policy the node judges with its relationship log is merged only once the parent counts on the node: its first block is stored and its create counts. Until then the chunk is not merged, is no head, is not served and is not shown; the merge skips it with `the chunk's parent does not count here yet` and it is counted among the node's access waits. It is merged as soon as the parent starts to count, whatever arrived last: the chunk, the parent's first block, its create, or an operation the create depends on. That includes a parent judged again later as owed work: the commit of that judgement releases the chunk. A chunk whose signer may not update the parent in the relationship log the node holds waits too, with `the chunk's signer may not update its parent here yet`, since an operation that arrives later may let the signer write; it is merged once the parent's blocks that count change so that the signer may update it. Under such a policy no chunk is refused for good for its signer. A sweep merges what the in-memory index of waiting chunks lost. A merged chunk is shown only while its parent counts and the parent's current text uses it: when the parent's create or the block whose text uses the chunk stops counting, the chunk stays stored and is hidden, and it is shown again when they count again. No chunk of such a parent is ever deleted, by the writing node or a peer (`defra.chunk.replicate.protected_kept`), so a chunk a block that stops counting had replaced is shown again once the text uses it again.

# `defra.acp.exchange.refused_withdrawal`: A refused withdrawal takes nothing away

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["relationship-log::design::revocation::a_refused_revocation_is_taken_in_alone_and_withdraws_nothing", "access::documents::a_refused_revocation_owes_no_document_a_judgement"]

A revocation or a bump its own causal past does not authorize is kept, marked refused, and withdraws nothing: storing it judges only itself, and owes no document of the policy a new judgement.

# `defra.acp.exchange.converge`: Nodes that worked apart converge

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["acp::dac::p2p::exchange::two_nodes_that_worked_apart_converge_on_relationships_and_documents", "acp::dac::p2p::eventually_consistent_demo::eventually_consistent_demo_writer_meets_the_finalizer_first", "acp::dac::p2p::eventually_consistent_demo::eventually_consistent_demo_writer_meets_the_owner_first"]

Nodes that wrote relationship operations, policy revisions, collection bumps and document blocks while apart hold the same operations and revisions once they replicate again in both directions, whichever peer they meet first, and give the same documents: a writer's write the owner stamped before revoking the writer stays on every node; writes the writer made concurrently with or after the revocation, which it had not seen, stop counting on every node and are listed as `void` in the document's history; a write by an actor the owner granted while the writer was away counts.

# `defra.acp.exchange.share`: A document's blocks go only to nodes that hold `share`

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["access::share::a_peer_without_share_is_not_served_the_documents_blocks", "access::share::a_document_whose_create_the_sender_does_not_hold_is_not_served", "acp::dac::p2p::share::a_replicator_without_share_is_sent_nothing", "acp::dac::p2p::share::an_existing_policy_names_its_readers_as_its_sharers"]

Under a document policy the node judges with its relationship log, the node sends a document's blocks to another node only when that node's identity holds `share` on the document in the log the sender holds at that moment (`defra.acp.policy_language.share_decrypt`). That is so when it answers a peer's request for blocks, when it pushes a document's heads to a replicator (as it is written, when the replicator is added and on a retry), when it sends on a document it received, and when `exportDocument` carries a document by hand (`defra.wasm.acp.link`). Being registered as a replicator of the collection grants nothing there: a replicator whose identity does not hold `share` is pushed nothing of the document and answered no block of it. A peer that proves no identity holds `share` only where a grant to everyone gives it. A document whose create the sender does not hold in its log, or holds but does not count, is sent to nobody, as nobody holds a permission on it there. A peer that asks for blocks it may not be sent is answered as for blocks the node does not hold, with a response that leaves them out. A push to a replicator that the sender refuses stays owed and is retried as a failed push is, with the same backoff: a replicator that gains `share` later, or one the sender refused while its log did not yet hold the grant, is sent the document by a later retry, or by the next head pushed after the grant. Unchanged: collections with no policy, the commits of a branchable collection itself, and nodes whose relationships are not a log. The policy and its relationship log go to any peer that asks (`defra.acp.exchange.peers`), and a head announced on a collection's or document's topic still reaches every subscriber with its composite block (signer, pin, priority, links and field names, no field values); the document's other blocks cross only as above.

# `defra.acp.exchange.relay`: A node that may hold a document but not read it

- **Parents:** ["defra.acp.exchange"]
- **Scenarios:** ["acp::dac::p2p::share::a_relay_receives_and_forwards_a_note_it_cannot_query", "acp::dac::p2p::share::a_node_that_loses_read_and_keeps_share_converges"]

A node whose identity holds `share` on a document but not `read` takes the document's blocks in as any receiver does, checking nothing more: it stores them, judges them against its log, and sends them on to the nodes that hold `share` in its log. A query on it answers nothing of the document to an identity that does not hold `read`, the node's own identity included, while an identity that holds `read` reads it there. A node that loses `read` and keeps `share`, for instance under `share: reader + relay`, is sent every later block and holds the same blocks, verdicts and text as the nodes that read. A node that loses `share` is sent nothing more and may stay behind; under a policy that does not name `share` that is a node that loses `read`.
