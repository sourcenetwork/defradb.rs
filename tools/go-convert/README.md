# `defradb-convert`: a Go node's collections and documents to a block backup

A Go DefraDB node's collections and documents move to defradb.rs by converting
its stopped store into a block backup, which `defradb client backup import`
restores. One binary does it:

```
DEFRA_KEYRING_SECRET=<keyring password> defradb-convert <go-root> -o <file.car> [--include-keys]
```

`<go-root>` is the Go node's root directory, holding `data/` (the Badger store)
and `keys/` (the keyring). The node must be stopped: the store is opened
read-only, and a store whose value log still needs replaying, because the node
was not shut down cleanly, is refused with a message saying to start it once and
stop it cleanly.

The conversion writes every collection's definition and every version of it,
with each version's state record: the active version, its indexes, its encrypted
indexes, whether the collection is branchable, and for a version with relations
the collection set it belongs to and every relation field, both sides, with the
shape of each field no definition block carries. A version a lens
migration was given is written with the record naming the versions it joins and
the blocks of the wasm it runs, so reads through the migration still migrate.

Then every document follows, in DocID order, deleted ones included: its entry
(genesis, collection, heads), the encryption blocks its commits name, and its
whole history links-first, each block copied byte for byte so the restored node
has the Go node's DocIDs and commits. Each `@branchable` collection's own
history follows the documents. A document's encryption key is written in
plaintext, so a store with encrypted documents is refused unless
`--include-keys` is given. A history that reaches a block the store does not
hold, or a commit naming a missing encryption block, is refused naming the
documents. Every block is written once: the converter keeps the set of CIDs
it wrote in memory, which grows with the store's history.

Before writing anything it also checks every unique index of each active
version over the live documents, as the restored node's index keys them: the import
rebuilds every index, so two documents sharing a unique value (which Go allows
when the index was added over them) would restore a node that cannot build it.
Such a store is refused naming the collection, the index, both documents and
the value; make the values differ on the Go node or drop the index.

A store holding a migration placeholder, a policied collection, a collection
with a field default or an array size constraint, a GraphQL interface
collection, a view whose query has a lens transform, a collection that generates
embedding vectors automatically, or a materialized view is refused by name: Go
mints placeholder versions it holds no definition of, a policy's body is phase 3
(#4198), a reference alone being a body nobody chose, Go stores field defaults
and size constraints only in the collection version, no block carries the
embedded-only bit of a GraphQL interface collection, a view's transform is
registered on the Rust node only from a lens record (which a version migration
writes, a view never does), Go keeps an embedding configuration out of the
definition block the format carries, and the block a view is does not say
whether it is materialized. A backup path inside the source node's root is
refused before anything is written, since the conversion never changes the store
it reads.

The same store converts to the same bytes when given the same `--created` time,
so a fixture's backup is reproducible, on any machine.

Not carried, and what the operator does instead on the Rust node:

- short IDs, sequences and index entries: the Rust node allocates its own and
  rebuilds every index from the restored documents;
- searchable-encryption indexes: re-created on the Rust node, since the tags
  they keep are the Go node's own;
- node access control (NAC): the operator re-grants it;
- document access-control policy bodies and relationships: they live in the
  node's separate ACP store, which phase 1 does not open, so a store with a
  policied collection is refused until phase 3 (#4198) carries them;
- the node's keys and identity.

## Layout

- `car/` writes the archive: the DAG-CBOR items and records, the zstd frames
  with their seek table, and the reader that finds a block's links.
- `store/` reads the stopped node: the read-only Badger open with its at-rest
  key, the systemstore's collection versions, the blockstore's blocks (chunked
  ones reassembled), and the peer ID from the keyring.
- `convert/` is the conversion itself: the collection order, each definition's
  blocks links-first, each version's state record, each document's history
  (`documents.go`) and the unique-index pre-check (`unique.go`).
- `cmd/defradb-convert/` is the binary; `cmd/go-fixture-node/` runs a Go node
  with a block-store chunk size the Go CLI cannot set, for a fixture.
- `fixtures.sh` writes the test fixtures; `fixtures/` holds them, committed.
  A fixture's `secret` is test data only: it is the keyring password the
  archived node was written with, and no node or key outside a fixture uses it.

## Fixtures

`just convert-fixtures` (or `tools/go-convert/fixtures.sh [<out-dir>] [name...]`)
starts a Go node at the pinned baseline, fills it, stops it cleanly and archives
it with its keys. Each
fixture directory holds:

- `node.tar.zst`: the stopped node root, `data/`, `keys/` and the ACP stores;
- `expected.json`: what the Go node reported about its collections, so the Rust
  tests compare the restored node with the Go node, never with the converter;
- `documents.json`: each query the Rust tests ask the restored node about its
  documents and commits, with the Go node's own answer to it;
- `secret`: the keyring password the node was written with;
- `store.car`: the converter's output for that node (with `--include-keys`),
  which the Rust tests verify and import.

Seven fixtures:

- `encrypted`: the Go default, a store encrypted at rest through its keyring,
  holding four collections: a plain one, a `@branchable` one, one with a unique
  and an ordered index, and one with an `@encryptedIndex`; its documents include
  one updated twice, one deleted and one whose fields Go encrypted;
- `plain`: the same with at-rest encryption off (`--no-encryption`);
- `chunked`: the same from a node whose block store chunks values
  (`cmd/go-fixture-node`, which `defradb start` cannot set), so every block is
  reassembled from a chunk sequence;
- `migrated`: `Note` with a lens migration from a wasm module, and `Embedding`
  with a COSINE/HNSW vector index: the two things a store's blocks alone do not
  carry;
- `relations`: a one-to-many pair and a self-reference: `User.dogs` and
  `Dog.parent` are fields no definition block carries, so only the version's
  state record states them;
- `policied`: a collection under a document access-control policy, which the
  converter must refuse: it holds the refusal and no `store.car`;
- `unique`: two documents sharing the value of a unique index Go added over
  them, which the converter must refuse: it holds the refusal and no
  `store.car`.

The archives are not byte-identical between runs, because each run's node has a
fresh keyring identity and signs its commits with it; `expected.json` is, and
`documents.json` differs only in its CIDs and DocIDs.

From `tools/go-convert`, `go test ./...` converts every archived fixture again
and requires the committed `store.car`, so a change to the format or the records
fails there first. The Rust oracle tests read the same files, or the ones
`DEFRA_CONVERT_FIXTURES` names, which CI points at fixtures generated in that
run.
