# `defra.acp.documents`: A document's blocks are judged against its policy's relationship log

- **Parents:** ["defra.acp"]

In a collection with a document policy, every block of a document is signed and carries the relationship operations its author held when writing it (its pin), and whether its data counts is decided from those operations and from what the node holds of the log and of the document, by fixed rules: a writer's data counts while the writer keeps the write permission, or once a stamp by a finalizer vouches for it; a stamp counts until a later stamp that saw its author's finalize revoked cuts it; nothing counts in a document whose create does not. A document's state is the merge of the blocks that count, and changes when the log does. Collections without a policy, and node access control, are unchanged: their blocks and CIDs are as before.

# `defra.acp.documents.signed`: Under a policy every block is signed, by its author or for it

- **Parents:** ["defra.acp.documents"]

A write to a document of a collection with a policy signs its blocks whatever the node's signing setting: with the caller's own key when the request carries it or the node holds it, and the caller is the block's author; otherwise with the node's key, and the block names the authenticated caller as its author (the node attests it); a request with no identity is written by the node as its own author. The creator of a document, its owner, is the author of its first block, and the document's create operation is recorded by that author. A node that holds no key for the caller and has no identity of its own refuses the write with `a block of a collection with a document policy must be signed, but the node holds no key for <did> and has no identity of its own`. A block received from another node is refused when it is unsigned (`block <cid> of document <docID> is refused: a block of a collection with a document policy must be signed`) or names an author that another node attested (`block <cid> of document <docID> is refused: it names <did> as its author, but only the node that signed it, <signer>, could attest that, and that is not this node`).

# `defra.acp.documents.pin`: A block pins the log's heads it was written against

- **Parents:** ["defra.acp.documents"]

An update or a delete of a document under a policy carries, signed with it, the heads of the policy's relationship log as the writing transaction read them; that transaction also checks the write and writes the block. A document's first block pins its create operation. A node writes a block only when it would itself count its data (or, for an empty block, count it as a stamp); otherwise the write fails with `the write to document <docID> by <did> would not count: <reason>`.

# `defra.acp.documents.delete_by_owner`: Only a document's owner deletes it

- **Parents:** ["defra.acp.documents"]

A delete of a document under a policy by anyone but the document's owner is refused, whatever the policy's `delete` permission grants: `block <cid> of document <docID> is refused: only the document's owner deletes it`. The document stays as it was.

# `defra.acp.documents.verdicts`: What a revocation takes back

- **Parents:** ["defra.acp.documents"]

When a writer's write permission is revoked, the data that writer wrote that no counting stamp vouches for stops counting, whether it was written before the revocation or after it from old state, and the document's state becomes the merge of the blocks that still count, its indexes following. Data a stamp vouched for stays. The node judges the documents of the policy again after the revocation commits, as owed work; until then it serves their previous state. A block whose data stops counting stays stored.

# `defra.acp.documents.finalize`: Stamping a document

- **Parents:** ["defra.acp.documents"]

The caller stamps a document of a collection with a policy, in process with `finalize_document(collection, docID)` and over HTTP with `POST /api/v0/acp/document/collection/{name}/document/{docID}/finalize`, which answers `{"CID": <cid>}`: an empty block on the document's heads, pinning the log's heads. It is a stamp when its author holds `finalize` (the owner always does) in a document whose create is final, and then every block beneath it whose author its pin accepts as a writer counts from then on. A caller who neither writes nor finalizes the document is refused with `block <cid> of document <docID> is refused: its author may neither write nor finalize the document in what the block pins`; a collection without a policy with `collection <name> has no document policy: only a document under one is finalized`. A node started with automatic stamping stamps, in the same way and as its own identity, every document it finalizes whenever it receives a block with data for it.

# `defra.acp.documents.history`: History leaves out what does not count

- **Parents:** ["defra.acp.documents"]

`_commits` of a document under a policy leaves out every block whose data does not count (and the field blocks it links), except a stamp that counts. A block that counts again comes back.
