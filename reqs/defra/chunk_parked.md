# `defra.chunk.replicate.parked_guard`: Parked chunk fields get a live merge's checks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::parked_replay::a_parked_custom_chunk_cannot_change_after_registration", "chunk::parked_replay::a_parked_vector_replays_as_a_peer_vector_merges", "chunk::parked_replay::a_parked_vector_replaces_the_vector_of_an_existing_chunk", "chunk::parked_replay::a_parked_vector_that_skips_the_merge_check_is_refused_at_replay", "chunk::parked_replay::a_relinked_parked_vector_writes_one_record", "chunk::parked_replay::an_encrypted_partial_chunk_replays_when_checked_fields_agree"]

A chunk field block parked because its custom CRDT type is missing receives
the same chunk validation as a live merge after the type is registered.
Replay uses the encryption status of the admitting composite, including
encryption links on any of its linked fields. If the checked fields are
unchanged, missing text and hash do not block replay of an encrypted chunk.
An encrypted partial chunk may initially lack its vector. Replay takes a
vector as a peer's vector delta is taken
(`defra.chunk.embed.deferred.peer_vector`): one of the declared length fills
in or replaces the chunk's vector, and any other is refused with that
requirement's reason, such as
`a chunk's vector must be a list of numbers. Field: body_v`. A block a
second composite links again keeps one parked record, and replay merges it
once. A replayed block that changes its document records an update in
`_documentUpdates`, named by the field block's CID. Replay cannot fill in a
missing `sourceCID`. The failure reason contains
`a chunk cannot change after it is created. Field: sourceCID`.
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
