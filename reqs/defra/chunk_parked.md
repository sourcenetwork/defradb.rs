# `defra.chunk.replicate.parked_guard`: Parked custom chunk fields stay immutable

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::parked_replay::a_parked_custom_chunk_cannot_change_after_registration", "chunk::parked_replay::a_parked_first_block_replays_its_vector_as_a_live_merge_takes_it", "chunk::parked_replay::a_parked_vector_under_a_later_composite_cannot_change", "chunk::parked_replay::a_relinked_parked_vector_stays_a_first_block", "chunk::parked_replay::an_encrypted_partial_chunk_replays_when_checked_fields_agree"]

A chunk field block parked because its custom CRDT type is missing receives
the same chunk validation as a live merge after the type is registered.
Replay uses the encryption status of the admitting composite, including
encryption links on any of its linked fields. If the checked fields are
unchanged, missing text and hash do not block replay of an encrypted chunk.
An encrypted partial chunk may initially lack its vector. Replay cannot fill
in that vector or change an existing vector, except from a first block: a
block admitted by a composite with no heads may carry another node's vector,
as a live merge of a first block may, so every node settles on one vector. A
field block with no heads under a composite that has heads is not a first
block, unless a composite with no heads admitted the same block too. A replayed block that changes its document records an update in
`_documentUpdates`, named by the field block's CID. Replay cannot fill in
a missing `sourceCID`. The failure reason contains
`a chunk cannot change after it is created. Field: body_v` or
`a chunk cannot change after it is created. Field: sourceCID`, respectively.
The stored document, field heads and indexes stay unchanged; the block moves
to a failed record with that reason rather than being retried forever.

Peer schema sync can store a generated chunk collection definition with a
custom CRDT on `sourceCID`. `process_collection_definition_delta` decodes
linked field definitions and checks that the generated fields exist, without
restricting their CRDTs. With the local chunk collection already active, a
document block can name the stored peer definition without activating it.
This differs from `@chunk` on the parent text field, which disallows a custom
CRDT. The vector case uses a constructed definition to preserve the local
embedding metadata in the fixture.
