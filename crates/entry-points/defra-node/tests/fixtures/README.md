# v0.15 storage migration fixture

`v015_populated.regolith.tar.zst.b64` is a zstd-compressed tar of a regolith
store holding a database generated with DefraDB.rs v0.15.3 (`42d99dc1`). It
contains this schema:

```graphql
type Task {
  task_id: String @index(unique: true)
  status: String @index
  note: String
}
```

The generator inserted three tasks and then updated `task-1`, producing a
multi-height commit graph. The integration test verifies document and index
reads, unique-index enforcement, writes, updates, commit-history lookup through
the old public DocID alias, reopen idempotence, and transactional rollback when
a legacy block is missing.

v0.15 did not derive a DocID from the genesis block, so all three documents are
stored under an ID that is not their genesis's. The upgrade re-keys each one:
the genesis ID becomes the primary ID and the v0.15 ID stays as an alias, which
`rekeys_legacy_doc_ids_to_their_genesis_id_with_an_alias` asserts.

## Provenance

v0.15.3 wrote to Redb, and this fixture began as `v015_populated.redb.zst.b64`.
Redb is no longer a backend, so the 66 key-value pairs were read out of the
original Redb file once and written into a regolith store, unchanged. The
migration under test is the document-layout one in
`crates/database/db/src/definition/migration/shortid.rs`, which is about key layout and
not about the storage engine, so it exercises the same code on the same bytes.

The Redb original is in git history at `0c8597b4^`, along with the backend that
could read it. Reading a v0.15 Redb file is a capability the tree no longer has:
a database still in that format has to be exported and reimported rather than
opened in place.

A regolith store is a directory, so this fixture is a tar rather than the single
file the Redb one was. The base64 wrapper keeps a small historical fixture
reviewable and portable through source-only packaging. Decode it with:

```sh
base64 --decode v015_populated.regolith.tar.zst.b64 | zstd --decompress | tar -x
```

# Stores written by the previous release

`legacy_wrapped.regolith.tar.zst.b64` and `legacy_plain.regolith.tar.zst.b64`
are regolith stores written by main at `8a38e96f2` (regolith `8f462e83`, 0.1.8),
through `defra_node::NodeBuilder::data_path`. The wrapped one was built with
`with_at_rest_encryption_key([0x5a; 32])`, so every value went through the
per-value `EncryptedStore` wrapper; the plain one without a key. Both hold:

```graphql
type Author {
  name: String @index
  age: Int
  rating: Float
  active: Boolean
  tags: [String]
  meta: JSON
  joined: DateTime
  points: Int @crdt(type: pcounter)
  books: [Book]
}

type Book {
  title: String @index(unique: true)
  pages: Int
  author: Author
}
```

The generator added three authors and three books, updated one author's age
and tags, incremented another's counter twice (once with a rating change), and
deleted one book. `legacy_expected.json` holds each query
`legacy_store_rewrite.rs` runs and their expected current results. The two
stores contain identical documents. The generator was a test file added to a scratch
checkout of main for the purpose and is not kept in the tree; each archive is
`tar --sort=name --mtime=@0 -C <store> -cf - . | zstd -19 | base64 -w 76`.

# A store whose Blobs are text

`main_blobs.regolith.tar.zst.b64` is a regolith store written by the `defradb`
binary of main at `277f6f55e2`, before a Blob was named by its hash and size. It
kept a Blob as the text it was given and indexed that text (index format 8). It
holds:

```graphql
type Recording {
  title: String @index
  audio: Blob @index
  cover: Blob
}

type Clip {
  name: String
  data: Blob @index(unique: true)
}

type Shelf {
  name: String
  tomes: [Tome]
}

type Tome {
  title: String
  cover: Blob
  shelf: Shelf
}

type Person {
  name: String
  photo: Blob
  boss: Person @primary @relation(name: "boss")
  team: [Person] @relation(name: "boss")
}
```

Four recordings: `hello` (`48656c6c6f`), `world` (`776F726C64`, updated once),
`not hex` (the text `not hex!`, which main accepted) and `none` (no value). One
clip: `6869`. One shelf, `poems`, with the tome `odes` (`6f646573`). Two persons:
`ann` (`616e6e`) and `bob` (`626f62`), whose boss is `ann`.

Eight views name a Blob without members, as a view had to. Each comes live and
materialized, its name starting with `Live` or `Kept`:

- `Recording` over `Recording { title audio }`
- `Shelf` over `Shelf { name tomes { title cover } }`
- `Person` over `Person { name boss { name photo } }`
- `Group` over `Recording(groupBy: [title]) { title recs: GROUP { audio } }`

The materialized ones were refreshed, so their rows hold the text.
`old_blob_store.rs` opens it.
