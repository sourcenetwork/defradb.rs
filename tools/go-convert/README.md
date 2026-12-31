# `defradb-convert`: a Go node's collections and documents to a block backup

A Go DefraDB node's collections and documents move to defradb.rs by converting
its stopped store into a block backup, which `defradb client backup import`
restores. The `defradb-convert` binary ships in every release's
`defradb_<version>_<platform>.tar.gz` archive beside `defradb`, built for the
same four platforms (`linux_amd64`, `linux_arm64`, `darwin_amd64`,
`darwin_arm64`). One binary does it:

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
A document stored at an older collection version is read through the lens
migrations to the active one first, run on the wasm the backup carries, as the
restored node will index it; one a lens cannot be run for refuses the store,
naming the document and its version. Such a store is refused naming the
collection, the index, the first two documents holding each shared value and
the value; make the values differ on the Go node or drop the index.

Document access control is carried from the node's local document ACP store
(`local_document_acp/`, opened read-only like the rest): every policy it holds,
as a policy record written after the version records, and every relationship on
an object the backup holds (a carried document by its DocID, a `@branchable`
collection by its collection ID), its owner included, as relationship records
written last. A Go node keeps a policy as the definition its creator gave it,
and a Rust node keeps the policy it builds from one, so the converter builds
the policy from the Go definition exactly as the Rust node's `add_policy` would,
under the Go node's policy ID, and every collection keeps naming it. The
restored node then shows each identity the documents and commits the Go node
showed it. The converter refuses, by name, a policy the Rust node would refuse
to add (read within the Rust node's bounds: 64 KiB, one YAML document, alias
expansion, value types), a policied collection whose policy the store does not
hold (such as a node that ran on remote ACP), an archived relationship, a
subject the Rust node cannot name, and a relationship the Rust node's import
would refuse against its policy. A document ACP store with no LOCK file is
refused rather than opened, because LevelDB would write one.

A store holding a migration placeholder, a collection with a field default or
an array size constraint, a GraphQL interface collection, a view whose query has
a lens transform, a collection that generates embedding vectors automatically,
or a materialized view is refused by name: Go mints placeholder versions it
holds no definition of, Go stores field defaults and size constraints only in
the collection version, no block carries the embedded-only bit of a GraphQL
interface collection, a view's transform is registered on the Rust node only
from a lens record (which a version migration writes, a view never does), Go
keeps an embedding configuration out of the definition block the format
carries, and the block a view is does not say whether it is materialized. A
backup path inside the source node's root is refused before anything is
written, since the conversion never changes the store it reads.

The same store converts to the same bytes when given the same `--created` time,
so a fixture's backup is reproducible, on any machine.

Not carried, and what the operator does instead on the Rust node:

- short IDs, sequences and index entries: the Rust node allocates its own and
  rebuilds every index from the restored documents;
- searchable-encryption indexes: re-created on the Rust node, since the tags
  they keep are the Go node's own;
- node access control (NAC): the operator re-grants it;
- relationships on an object the backup does not hold: the Rust exporter leaves
  them out too;
- the node's keys and identity.

## Layout

- `car/` writes the archive: the DAG-CBOR items and records, the zstd frames
  with their seek table, and the reader that finds a block's links.
- `store/` reads the stopped node: the read-only Badger open with its at-rest
  key, the systemstore's collection versions, the blockstore's blocks (chunked
  ones reassembled), the peer ID from the keyring, and the read-only document
  ACP store (`acp.go`).
- `convert/` is the conversion itself: the collection order, each definition's
  blocks links-first, each version's state record, each document's history
  (`documents.go`), the unique-index pre-check (`unique.go`), the document
  access control (`acp.go`) and the Rust node's build of a policy (`policy.go`).
- `cmd/defradb-convert/` is the binary; `cmd/go-fixture-node/` runs a Go node
  with a block-store chunk size the Go CLI cannot set, for a fixture;
  `cmd/age-data-keys/` (`agekeys/`) makes a copied node's at-rest data keys
  older, for the tests. No release holds either.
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
  documents and commits, with the Go node's own answer to it, and the client
  identity (a seed of the Rust harness) it was asked as, when one was;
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
- `policied`: `Article` under a document access-control policy, beside a plain
  `User`: of its four documents the owner shares one with a reader, one with
  every actor and keeps one, and one was added with no identity; `Journal`, a
  `@branchable` collection the owner added under the same policy, with one
  document; with the policy's text, `policy.yaml`, and each query asked as the
  owner, the reader, a stranger and no one;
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

The testo tests in `tests/testo/backup/convert_store.rs` run the converter
themselves. `cargo nextest run` builds it and `age-data-keys` once per run; on a
machine without Go, `DEFRA_CONVERT_BINARY` and `DEFRA_CONVERT_AGE_BINARY` name
built ones.
