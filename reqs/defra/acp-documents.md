# `defra.acp.documents`: A document's blocks are judged against its policy's relationship log

- **Parents:** ["defra.acp"]

In a collection with a document policy, every block of a document is signed and carries the relationship operations its author held when writing it (its pin), and whether its data counts is decided from those operations and from what the node holds of the log and of the document, by fixed rules: a writer's data counts while the writer keeps the write permission, or once a stamp by a finalizer vouches for it; a stamp counts when its author finalizes the document in what the stamp pins, and nothing learnt later takes it back; nothing counts in a document whose create does not. A document's state is the merge of the blocks that count, and changes when the log does. Collections without a policy, and node access control, are unchanged: their blocks and CIDs are as before.

# `defra.acp.documents.signed`: Under a policy every block is signed, by its author or for it

- **Parents:** ["defra.acp.documents"]

A write to a document of a collection with a policy signs its blocks whatever the node's signing setting: with the caller's own key when the request carries it or the node holds it, and the caller is the block's author; otherwise with the node's key, and the block names the authenticated caller as its author (the node attests it); a request with no identity is written by the node as its own author. The creator of a document, its owner, is the author of its first block, and the document's create operation is recorded by that author. A node that holds no key for the caller and has no identity of its own refuses the write with `a block of a collection with a document policy must be signed, but the node holds no key for <did> and has no identity of its own`. A block received from another node is refused when it is unsigned (`block <cid> of document <docID> is refused: a block of a collection with a document policy must be signed`) or names an author that another node attested (`block <cid> of document <docID> is refused: it names <did> as its author, but only the node that signed it, <signer>, could attest that, and that is not this node`).

# `defra.acp.documents.pin`: A block pins the log's heads it was written against

- **Parents:** ["defra.acp.documents"]

An update or a delete of a document under a policy carries, signed with it, the heads of the policy's relationship log as the writing transaction read them; that transaction also checks the write and writes the block. A document's first block pins its create operation. A node writes a block only when it would itself count its data (or, for an empty block, count it as a stamp); otherwise the write fails with `the write to document <docID> by <did> would not count: <reason>`.

# `defra.acp.documents.pin_covers_parents`: A block a node writes pins at least what its parents pin

- **Parents:** ["defra.acp.documents"]

A block a node writes (an update, a delete, a stamp by `finalize` or as a local authority) pins every operation of the log a parent of it pins, whoever writes it, so it never pins less of the log than a parent did. A block written for a caller the node attests pins the operations the node attested too; a block the node writes as its own identity, or for a caller whose key it holds, leaves them out, since peers refuse them, unless a parent pins one, and then it pins them as well. So once a caller the node attests has written to a document, its owner, its writers and its finalizers keep writing and stamping it, as the node's own identity or as anyone else, and none of them is refused with `it pins less of the relationship log than its parent <cid> did`. Such a block stays on the node, as the attested block beneath it does: a peer refuses the attested block and holds no attested operation, so a block built on them waits there for good. A document no attested block has been written to is written as before, and its blocks reach peers.

# `defra.acp.documents.delete_by_owner`: Only a document's owner deletes it

- **Parents:** ["defra.acp.documents"]

A delete of a document under a policy by anyone but the document's owner is refused, and the document stays as it was. A policy's `delete` grants nobody else (`defra.acp.policy_language.delete_owner_only`), so on the node a non-owner's delete fails as one without the permission does, with `document not found: document not found or not authorized to access`; a delete block by a non-owner that arrives from a peer is refused with `block <cid> of document <docID> is refused: only the document's owner deletes it`.

# `defra.acp.documents.refused_kept`: A block refused for its author's standing is kept apart and judged again

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["access::documents::a_block_refused_for_standing_is_kept_apart_and_another_refusal_is_not", "access::fork::a_write_refused_after_it_counted_is_set_apart_and_the_owner_stamps_on", "access::fork::a_write_refused_on_arrival_is_kept_apart_and_the_owner_stamps_on", "acp::dac::p2p::fork::a_write_refused_under_the_winning_side_is_kept_everywhere_and_the_owner_writes_on", "access::fork_counts_again::a_write_refused_under_the_losing_side_counts_again_and_is_a_head_once_the_winner_arrives", "access::fork_counts_again::a_kept_block_that_arrives_again_is_already_merged"]

A block a peer sends whose author may neither write nor finalize the document in what the block pins (in a document whose create is tentative: may not write it) is refused and kept. It is stored, set apart, and listed as `refused` among the document's blocks; its merge is skipped with `block <cid> of document <docID> is refused: its author may neither write nor finalize the document in what the block pins; it is kept apart and judged again when the policy's records change`. A kept refused block never counts, is left out of `_commits` as a block that does not count is, raises no update event, is no head of the document, and nothing this node writes builds on it: an update, a delete, a stamp and an automatic stamp name as parents only blocks that are not refused. A block built on a refused block is judged on its own merits, as an operation built on a refused operation is: the owner's block on it counts, and nothing vouches for the refused block itself. A block a node stored while its author had standing, and that is refused under records the node learns later, is kept in the same state: once the judgement the change owes has run it is no head either, so its document's owner writes and stamps there as on a node that refused the block on arrival. Whenever records change what is in force, a kept refused block is judged again with its document and counts once its author has standing in what it pins; once the judgement the change owes has run it is a head of the document again, unless a block that is not refused is above it, and the document reads its data as on a node that never refused it. A kept refused block that arrives again is skipped as `already merged`: only a change of records changes its verdict, and every such change owes its document a judgement. A node sends its kept refused blocks of a document with the document, as it sends void ones, and each node reaches its own verdict.

Only a refusal that depends on the policy's records is kept. Every other refusal depends on the block and what it names alone, and the block is refused as before and not stored: an unsigned block, one that names an author another node attested, one whose pin is not a list of operation CIDs, one that pins less of the log than a parent, a delete by anyone but the document's owner, a first block whose signer is not the author of its document's create, and a block whose bytes are not its CID's or that belongs to another document. Nothing bounds how many refused blocks a node keeps: anyone who holds a signing key and a document's blocks can make every node that holds the document keep any number of blocks of it, each pinning operations those nodes hold.

# `defra.acp.documents.verdicts`: What a revocation takes back

- **Parents:** ["defra.acp.documents"]

When a writer's write permission is revoked, the data that writer wrote that no counting stamp vouches for stops counting, whether it was written before the revocation or after it from old state, and the document's state becomes the merge of the blocks that still count, its indexes following. Data a stamp vouched for stays. The node judges the documents of the policy again after the revocation commits, as owed work; until then it serves their previous state. A block whose data stops counting stays stored.

# `defra.acp.documents.order`: A document's state does not depend on arrival order

- **Parents:** ["defra.acp.documents"]

A document's state is a function of the set of its blocks that count, whatever order its blocks and its policy's relationship operations arrived in, and whether the judgement a stored operation owes (`defra.acp.documents.judged_again`) ran before or after a block arrived. Two nodes holding the same blocks and operations, once every judgement owed has run, read the same document. In particular, a block that counts and was written at the same height as a block that does not, arriving after the node rebuilt the document from the blocks that count, is merged as if the block that does not count had never been held: a writer revoked by the owner writes w2 on w1 while an admin who saw the revocation writes e1 on w1, and every node reads e1, the node that took in the revocation before e1 included.

# `defra.acp.documents.judged_again`: Every stored operation that can change a verdict owes a judgement

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["access::regrant::a_regrant_learnt_after_the_block_makes_the_node_judge_it_again", "access::regrant::every_arrival_order_of_a_regrant_gives_one_state", "access::regrant::a_regrant_released_from_waiting_makes_the_node_judge_the_block_again", "access::regrant::a_group_membership_regrant_judges_the_documents_that_take_members_from_the_group", "access::regrant::a_plain_grant_owes_only_the_document_it_names", "acp::dac::p2p::regrant::nodes_that_learn_a_regrant_in_different_orders_converge"]

The verdicts a node gives a document's blocks are a function of the policy's records and the document's blocks it holds, never of the order they arrived in. So every relationship operation a node stores and its own causal past authorizes, written on the node, received from a peer, or released from waiting once its past arrived, owes a new judgement, made as work owed after its commit, to each document of the policy the node holds blocks of whose verdicts it can change:

- a revocation or a bump: every such document;
- a grant: the document it names; every document that takes members of a relation from that object through a userset, or links to it through a `@policy(relation:)` field; and, in turn, every document that takes members from or links to one of those;
- a create: its own document, and the documents that take members from it or link to it, in the same way.

An operation its own causal past refuses owes nothing (`defra.acp.exchange.refused_withdrawal`). In particular, when the owner grants a writer write again after revoking it, having seen the revocation, a block of that writer's that a node judged void while it held the revocation and not the second grant counts once the second grant is stored, as it does on a node that held the second grant before the block arrived; the same holds when the writer writes as a member of a group and the owner gives the membership back. Two nodes holding the same records and blocks then show each block in the same state and read the same document. Whether a re-grant should bring back what the writer wrote while revoked is the rule of `defra.acp.documents` as it stands: it does when the owner made the grant the block pins.

# `defra.acp.documents.finalize`: Stamping a document

- **Parents:** ["defra.acp.documents"]

The caller stamps a document of a collection with a policy, in process with `finalize_document(collection, docID)` and over HTTP with `POST /api/v0/acp/document/collection/{name}/document/{docID}/finalize`, which answers `{"CID": <cid>}`, and with `defradb client acp document finalize -c <name> --docID <docID>`, which prints the same: an empty block on the document's heads, pinning the log's heads. It is a stamp when its author holds `finalize` (the owner always does) in a document whose create is final, and then every block beneath it whose author its pin accepts as a writer counts from then on. A caller who does not hold `finalize` on the document in the relationship log the node holds, a writer of it included, is refused and nothing is written, with `the stamp of document <docID> by <caller> is refused: its author does not finalize the document in the relationship log`, where `<caller>` is the identity the block would be written as; the decision is made in the transaction that would write the stamp, so a revocation that commits first refuses it; a collection without a policy with `collection <name> has no document policy: only a document under one is finalized`. A caller with no identity is decided as everyone, as its update is: it finalizes a document only when a grant to everyone gives `finalize`, and is otherwise refused and nothing is written, with `the stamp of document <docID> by an anonymous caller is refused: a caller with no identity does not finalize the document in the relationship log`. That holds for a document the node owns because it was created with no identity: an anonymous caller may neither update, delete, grant on nor finalize it. A stamp an anonymous caller may make is written by the node as its own author.

# `defra.acp.documents.finalize_revoked`: A stamp is judged on what it pins, and none is taken back

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["access::revoked_finalizer::a_revoked_finalizer_is_refused_once_the_node_holds_the_revocation", "access::revoked_finalizer::a_stamp_from_before_the_revocation_keeps_counting_beside_the_owners", "access::revoked_finalizer::every_arrival_order_of_a_revoked_finalizer_gives_one_state", "acp::dac::p2p::revoked_finalizer::a_stamp_made_before_the_revocation_counts_on_every_node"]

A block is a stamp when its document's create is final and its author finalizes the document in what the block pins; that pin alone decides it. A stamp makes final its own data when its author also writes the document in what it pins, and every block beneath it whose author writes the document in what the stamp pins: a stamp that pins a writer's revocation does not keep that writer's blocks. Nothing learnt later makes a stamp, or what it makes final, stop counting: not a revocation of its author's finalize or of a writer's write, nor a later stamp by the owner or by another finalizer, beside it or above it. Only what takes back any block takes back a stamp: a fork of the policy or of the collection's versions, under the rules a fork follows, a create that does not count, and a delete.

So revoking a finalizer stops an honest one. Once a node holds the revocation, `finalize` by the revoked finalizer is refused as by anyone who does not finalize the document (`defra.acp.documents.finalize`), and a block from a peer that pins the revocation is no stamp: refused and kept apart when its author does not write the document either (`defra.acp.documents.refused_kept`). It does not stop a revoked finalizer who stamps from a pin that predates the revocation: that stamp counts, on every node, after the revocation has reached them all, with everything it makes final. This is an accepted caveat: the system does not protect against a malicious revoked finalizer, who can go on finalizing by backdating.

# `defra.acp.documents.stamp_sent`: A stamp travels as a write does

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["access::finalize::a_stamp_is_announced_once_it_commits", "access::finalize::an_authoritys_stamp_is_announced_once_it_commits", "acp::dac::p2p::exchange::a_stamp_reaches_a_replica_without_a_later_write"]

A stamp a node writes, by `finalize` or as a local authority, is announced once its transaction commits as an ordinary update naming the stamp, as a local write is. So it is pushed to the node's replicators and published to the collection's topic at once, and a connected peer holds it without waiting for a later write or an exchange of the policy. A refused stamp writes nothing and announces nothing.

# `defra.acp.documents.history`: History leaves out what does not count

- **Parents:** ["defra.acp.documents"]

`_commits` of a document under a policy leaves out every block whose data does not count (and the field blocks it links), except a stamp that counts. A block that counts again comes back. With `showVoid: true` those blocks are kept, and each commit's `void` field says whether it counts (`true` for one that does not); the commits of a document the caller may not read stay hidden either way. Without `showVoid`, `void` is null.

# `defra.acp.documents.unknown_unread`: A document the log does not know yet is nobody's to read

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["acp::dac::deleted_history::a_deleted_documents_history_stays_hidden_after_peer_replication", "access::share::a_document_whose_create_the_sender_does_not_hold_is_not_served"]

Under a policy every document has an owner once the node's log holds its create, so a document the node holds blocks of but whose create its log does not hold yet (its blocks wait for the operations they pin) is not public: every read check treats it as one the caller may not read. Verifying one of its blocks' signatures fails with `missing permission` for every caller but one with the NAC `bypass-dac` privilege, and `_commits` by one of its blocks' CIDs, `showVoid` or not, returns no commit. Once the create is held the document's own rules decide (`defra.acp.deleted_history.hidden`). The same holds for a document under a policy of which the node holds no view yet, because the log it holds names no collection of the policy: every read check treats it as one the caller may not read, and a check of any permission on it (`read`, `update`, `delete`, `finalize`, `share` or `decrypt`) answers no, for every caller but one with the NAC `bypass-dac` privilege; it was served as public before. No node reads an unregistered document under a policy as public.

# `defra.acp.documents.read_decided_by_the_policy`: A read check gives the permissions the log gives

- **Parents:** ["defra.acp.documents"]
- **Scenarios:** ["acp::dac::documents::read_check::a_link_carries_read_and_a_bare_object_grant_does_not", "acp::dac::documents::read_check::a_grant_to_everyone_reaches_an_anonymous_caller"]

Under a policy whose relationships are a log, every read check (a query and its filters, `_commits`, an event, the blocks a peer is served, a key handed out, and a check of a named permission) gives the caller a document's permission exactly when the policy's rules give it over the tuples the log holds valid: the owner holds every permission (`defra.acp.policy_language.owner_holds_all`), `read`, `share` and `decrypt` are joined as the closure says (`defra.acp.policy_language.implied_read`, `defra.acp.policy_language.share_decrypt`), and each document is judged under the revision in force for its own collection. `<relation>-><permission>` follows the links a document's create carries through its `@policy(relation:)` fields, and nothing else: a grant of that relation naming a document (`resource:docID`, no `#relation`) gives nobody anything through it. A grant to `*` reaches every caller, an anonymous one included; no other grant reaches an anonymous caller. Holding `delete` gives `read` only to the owner, who holds both.

# `defra.acp.documents.auto_finalize`: A node can stamp as a local authority

- **Parents:** ["defra.acp.documents"]

A node started with `defradb start --acp-auto-finalize` (config `acp.auto_finalize`; `NodeBuilder::with_auto_finalize` when embedded) stamps, as its own identity and as `finalize` does, every document under a policy that it finalizes, whose create is final, whenever it receives a block with data or a delete for it. A document it does not finalize, or whose create is tentative, it leaves alone: no block, no error, nothing logged. A received empty block is never stamped again, so two such nodes do not stamp each other's stamps. A stamp is written after the received block commits, as work the node owes.

# `defra.acp.documents.events`: A verdict change is an ordinary update

- **Parents:** ["defra.acp.documents"]

When a document's state changes because the blocks that count changed (a revocation judged, a stamp), its subscribers get an ordinary update event carrying the new state, not told apart from one caused by a new block.

# `defra.acp.documents.encrypted_rebuild`: An encrypted field keeps its value through a rebuild

- **Parents:** ["defra.acp.documents"]

Judging a block never needs a key. When a document under a policy is rebuilt from the blocks that count, an encrypted field is opened with the key the node holds; the field keeps the value its counting blocks give it. When the node does not hold the key of a counting block, the document keeps its previous state, no field falls back to an older value or goes missing, and the document is judged again once the key is local.

# `defra.acp.documents.views`: A view shows each caller only the source documents it may read

- **Parents:** ["defra.acp.documents"]

A view reads its sources for the caller who reads the view, when the view is read: each source collection under a document policy gives the view the documents that caller may read, as a direct query of the collection by the same caller does. That holds for the view's source, for a related collection the view selects, and for a source that is itself a view. Who defined the view changes nothing: a view a stranger adds over the owner's collection shows the stranger the stranger's own documents, the owner the owner's, a reader what it was granted, and an anonymous caller only what a grant to everyone gives. A view that stores its rows (a materialized view, which a view is unless it says `@materialized(if: false)`, and a downsampled collection) would compute them once for every caller, so it cannot read a collection under a document policy, directly, through a relation it selects or aggregates, or through another view: adding it is refused and no view is left behind, with `a view that stores its rows cannot read a collection with a document policy, since each caller reads other documents of it; a view with @materialized(if: false) reads them for each caller. View: <view>, Collection: <collection>`, and a patch that would make such a view store its rows is refused with the same text. A view holds no blocks of its own: `_commits` of its source documents is filtered as the source's is.
