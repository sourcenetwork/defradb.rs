# `defradb-convert`: a Go node's collections and documents to a block backup

A Go DefraDB node's collections and documents move to defradb.rs by converting
its stopped store into a block backup, which `defradb client backup import`
restores. The `defradb-convert` binary ships in every release's
`defradb_<version>_<platform>.tar.gz` archive beside `defradb`, built for the
same four platforms (`linux_amd64`, `linux_arm64`, `darwin_amd64`,
`darwin_arm64`). One binary does it:

```
DEFRA_KEYRING_SECRET=<keyring password> defradb-convert <go-root> -o <file.car> [--include-keys] [--lock-broken-access [--locked-owner <did>]]
```

`<go-root>` is the Go node's root directory, holding `data/` (the Badger store)
and `keys/` (the keyring). The node must be stopped: the store is opened
read-only, and a store whose value log still needs replaying, because the node
was not shut down cleanly, is refused with a message saying to start it once and
stop it cleanly.

The conversion writes every collection's definition and every version of it,
with each version's state record: the active version, its indexes, its encrypted
indexes, whether the collection is branchable, the policy it is under, whether
a view is materialized, whether a collection is embedded-only, its automatic
embedding configuration, field defaults and size constraints, the collection
set a circular schema makes, and every relation field, both sides, with the
shape of each field no definition block carries. A view query's lens transform
blocks travel with its definition block, so the transform is registered on
restore. A version a lens migration was given is written with the record naming
the versions it joins and the blocks of the wasm it runs, so reads through the
migration still migrate.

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
showed it. A document ACP store with no LOCK file is refused rather than opened,
because LevelDB would write one.

### Rules the Rust node cannot carry

Some document access control rules have no faithful form on the Rust node: a
policy it would refuse to add (read within the Rust node's bounds: 64 KiB, one
YAML document, alias expansion, value types), a policied collection whose
policy the store does not hold (or of a node that ran on remote ACP, with no
local store), an archived relationship, a subject the Rust node cannot name,
and a relationship the Rust node's import would refuse against its policy. The
converter collects every one over the whole store and, by default, refuses the
store once, before writing anything, with a line per rule naming it (policy,
relation, object, subject), the collection and every DocID it is on (and a
`@branchable` collection's own history), so the store can be fixed on the Go
node in one pass. It also names, with its rule, every further object
`--lock-broken-access` would lock because a relationship on it names a locked
one.

`--lock-broken-access` converts such a store anyway. Everything no broken rule
is on is carried as above. Every object a broken rule is on (every document
under a broken policy, the ones no one registered included, or the one object a
broken relationship is on) is carried locked: its only relationship is `owner`
to the node's own identity, and every other relationship it had on the Go node
is dropped, a grant to every actor included. An object a carried relationship
of which names a locked object (`article:<docID>#reader`, `article:<docID>`) is
locked too, until none does: the locked object's relationships are dropped, so a
permission that subtracts what it grants (`read = reader - blocked`) would
otherwise grant more than on the Go node. The node's identity is the key
the Go node's keyring holds under `node-identity-key`, the identity the Go node
reported as its own (`defradb client node-identity`); a Rust node started on
that keyring (the Go root's `keys/`, copied, or named with `keyring.path`) has
it as its own identity too. `--locked-owner <did>` names another owner, such as
the identity of the node the backup is restored into, and hands the locked
documents to whoever holds that DID's key; it must be the `did:key` the Rust
node derives from an ed25519, secp256k1, P-256 or ML-DSA-65 public key (for
ed25519, of the canonical encoding of a point, not of small order; for
secp256k1 and P-256, of the uncompressed point on its curve), checked on every
run. With neither (a Go node that ran without a keyring), a locking conversion
is refused.

The backup holds each locked document registered to its owner with no other
relationship, and who reads, updates or deletes it on the node the backup is
restored into follows from that registration. A broken policy a collection is
under is carried under the same ID as the Rust node's own default policy for
the collection's resource (`owner`, `admin`, `reader`, `updater`, `deleter`),
and every object under it is locked; a broken policy no collection is under is
dropped. The converter prints the owner, each locked object with the rules on
it, each policy it carried as the default policy, and each policy it dropped.

The lock holds where every restored rule does: on a node on local document
ACP, for the documents the restore creates. A node that already holds one of
the documents fails the import at that document's relationship and keeps its
own registration of it, and a peer that receives a locked document's blocks
by replication registers it by its own rules, as it does any policied
document. The lock holds once the import has completed; after an import that
failed, treat the documents it created as unprotected until one completes.

To open a locked document on the Rust node, whoever holds the owning identity's
key acts as it, with the client's `--identity <type>:<hex key>` or an HTTP
bearer token signed with that key, and shares it through the normal access
control. For the default owner, the node's own identity, that can also be
`--identity-name node-identity-key` on the node's keyring:

```sh
defradb client --identity-name node-identity-key acp document relationship add \
    --collection Article --docID <docID> --relation reader --actor <owner DID>
```

Any relation but `owner` the document's policy declares can be granted (the Go
policy's relations, or `reader`, `updater`, `deleter` or `admin` on the default
stand-in), and taken back with `relationship delete`; the owner also reads,
updates and deletes the document. With node access control on, the node's own
identity holds every node permission and needs no grant; the identities it
shares a document with need the node permissions any reader does
(`get-collection`, `read-document`). A `--locked-owner` that is not the node's
identity needs `add-dac-relation` (and `delete-dac-relation`) from a node
administrator, as any identity sharing a document does.

Ownership itself cannot move off the owning identity through the CLI or HTTP
API today: neither has an ownership transfer, and `owner` is never added or
deleted as a relationship. An identity a locked document is shared with holds
the relations it is granted, never ownership; only an embedding program moves
ownership, with the embedding API's `ActingFor::transfer_dac_object_owner`.

A store holding a migration placeholder is refused by name: Go mints placeholder
versions it holds no definition of. So is a policy the Rust node would refuse to
add (read within the Rust node's bounds: 64 KiB, one YAML document, alias
expansion, value types), a policied collection whose policy the store does not
hold (such as a node that ran on remote ACP), an archived relationship, a
subject the Rust node cannot name, a relationship the Rust node's import would
refuse against its policy, and a document ACP store with no LOCK file. A backup
path inside the source node's root is refused before anything is written, since
the conversion never changes the store it reads.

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
  with a block-store chunk size the Go CLI cannot set, for a fixture,
  `cmd/go-fixture-archive/` archives a relationship in a stopped node's
  document ACP store, which Go defradb never does, for the `broken` fixture, and
  `cmd/age-data-keys/` (`agekeys/`) makes a copied node's at-rest data keys
  older, for the tests. No release holds any of the three.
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
  which the Rust tests verify and import;
- `refusal.txt`: for a fixture the converter refuses, its refusal;
- `node-identity`: for the `broken` fixture, the DID the Go node reported as
  its own identity, which owns what its locking conversion locks.

Eight fixtures:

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
  `store.car`;
- `broken`: rules the Rust node cannot carry beside ones it can. `Article` is
  under the fixture policy: of the owner's documents, one is shared with a
  reader and one with every actor (both carried as they are); one is shared with
  `did:example:stranger`, which Go takes and the Rust node refuses; one is
  shared with every actor and that actor; and one, shared with the reader, is
  archived after the node stops. One more was added with no identity. `Note` is
  under a policy the Rust node refuses (`description: null`), with one document
  the owner added and one added with no identity, and so is `Diary`, a
  `@branchable` collection with one document of the owner's. Its node identity
  is the Rust harness's node identity 9, added to its keyring before it first
  starts, so a Rust test restores into a node with that identity. It holds the
  default refusal in `refusal.txt` and the `--lock-broken-access` conversion in
  `store.car`.

The archives are not byte-identical between runs, because each run's node has a
fresh keyring and signs its commits with keys it makes; `expected.json` is, and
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
