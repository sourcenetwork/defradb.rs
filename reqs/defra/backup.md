# `defra.backup.car`: Block backups

- **Parents:** ["defra"]

A backup is a file holding the blocks a node's documents are made of, not their values. Importing it into another node gives back the same documents: the same document IDs, the same commits and signatures, the same CRDT state, and the same answers to every query. It replaces the JSON backup, which recreated each document under a new ID and lost its history. This is a Rust-only format; Go's JSON backup is not read or written.

These requirements describe the CAR backup that #3293 builds. `backup export` writes it (#4113) and `backup import` reads it (#4114). The JSON backup and its import are gone: a JSON backup, from an older version or from Go, is refused (`defra.backup.car.import.not_a_backup`), and a Go node's documents move to this node by replication, whose blocks and CIDs are the same, not by a backup.

# `defra.backup.car.access`: Who may export and import

- **Parents:** ["defra.backup.car"]

With node ACP enabled, exporting a backup needs the node permission `backup-export` and importing one needs `backup-import`, on every client: the embedded node, HTTP, the CLI and FFI. The node owner and the node's admins hold both, as they hold every other node permission; another identity holds one only once it is granted it. An identity without the permission, or no identity, is refused before anything is read or written, with `not authorized to perform operation. Permission: backup-export` for an export and `not authorized to perform operation. Permission: backup-import` for an import. A backup holds every document whatever its document ACP, so neither permission comes with `read-document` or `update-document`. With node ACP disabled, only a node in development mode exports or imports; any other node refuses with `operation not permitted whilst development mode is disabled` (HTTP status 403).

An import refused for either reason reads no byte of the file and writes nothing; the refusal comes before the upload is taken, so over HTTP it answers before the body is read.

# `defra.backup.car.export`: Exporting

- **Parents:** ["defra.backup.car"]

`defradb client backup export <file> [-c <collection>]... [--include-keys]`, `POST /api/v0/backup/export` and `defra_backup_export` write a backup.

# `defra.backup.car.export.contents`: An export holds whole documents with their history

- **Parents:** ["defra.backup.car.export"]

An export with no collection named holds every collection. For each document it holds every block of its history: the composite and field blocks, the `@immutable` block, delete blocks, and the signature and encryption blocks they name. It also holds each collection's definition with every version, the active version, its indexes, encrypted indexes and policy, the lens migrations between versions, the local document ACP policies and relationships, and the blocks of every `@branchable` collection's own history. Short IDs, indexes, journals and P2P settings are not in it: an import rebuilds or keeps its own.

# `defra.backup.car.export.collections`: Exporting chosen collections

- **Parents:** ["defra.backup.car.export"]

`-c Book -c Author` (HTTP `"collections": ["Book", "Author"]`) exports those collections only, with their definitions and the policies they use. A collection with `@chunk` fields brings its chunk collection along. An unknown name fails with `failed to get collection: collection not found. Name: Invalid` before anything is written.

# `defra.backup.car.export.snapshot`: An export sees one moment

- **Parents:** ["defra.backup.car.export"]

Writes go on during an export. The export reads the node at one moment: a document created, updated or deleted while it runs appears either as it was before that write or as it was after it, never half applied, and every block a document's latest commit names is in the file, or, for an incremental backup, in the file or its parent chain.

# `defra.backup.car.export.pruned`: Pruned history is refused

- **Parents:** ["defra.backup.car.export"]

A document whose older commits were removed, by downsample retention or by a collection's `@retention(maxDepth: N)` history pruning, can't be restored from its blocks. An export that reaches one fails with `cannot back up documents whose history was pruned: <docID>, <docID>`, naming every such document of the export in document ID order, and leaves no file.

# `defra.backup.car.export.keys`: Encryption keys only on request

- **Parents:** ["defra.backup.car.export"]

An encrypted document's key is a block of its history; the export reads it from wherever the node keeps it (the encryption store, or the KMS key store) and writes it unencrypted. An export that would include one fails with `the backup would hold plaintext encryption keys: export with --include-keys to allow it`, and leaves no file. With `--include-keys` (HTTP `"includeKeys": true`, FFI option `include_keys`) the keys are written and the encrypted documents export like any other.

# `defra.backup.car.export.missing_keys`: Missing encryption keys are refused

- **Parents:** ["defra.backup.car.export"]

A document whose blocks are all on the node but one of which names an encryption block the node no longer holds can't be restored with its encrypted fields. An export that reaches one fails with `cannot back up documents whose encryption keys are missing: <docID>, <docID>`, naming every such document of the export in document ID order, and leaves no file. A document whose history was also pruned is named by `defra.backup.car.export.pruned` instead, which is checked first; this refusal comes before `defra.backup.car.export.keys`, whatever `--include-keys` says.

# `defra.backup.car.export.stream`: An export streams

- **Parents:** ["defra.backup.car.export"]

The node never holds the whole backup in memory. Before it sends any byte, the export checks its snapshot: every document's history and encryption keys are whole and no plaintext key would be written without `--include-keys`, walking block links without holding block bytes. So the refusals of `defra.backup.car.export.pruned`, `defra.backup.car.export.missing_keys` and `defra.backup.car.export.keys`, like an unknown collection or a missing permission, come back as an ordinary error response (HTTP status 400 or 403) with no backup body. Over HTTP the response body is then the backup, sent as it is produced. A failure after the first byte (a read error, the client going away) ends the body without a trailer, which every reader refuses as `backup is truncated: no trailer`. The CLI and FFI write it to `<file>.temp` and rename it to `<file>` once the export has finished, so a failed export leaves no file at `<file>`. The node itself writes no file. A caller that goes away while the export checks its snapshot (over HTTP, by closing its connection) stops it at the next document or the next page of a `@branchable` collection's history walk or purged-history walk, so the node does not finish the check for nobody.

# `defra.backup.car.format`: The file format

- **Parents:** ["defra.backup.car"]

What any tool can read in a backup file.

# `defra.backup.car.format.car`: A zstd-compressed CAR

- **Parents:** ["defra.backup.car.format"]

A backup file is a CARv1 stream compressed with zstd. `zstd -d` decompresses it, and go-car's `car ls` lists its blocks. The CAR header is `{version: 1, roots: [<CID>]}`, its single root being the CID of the backup header record, a block of the file. Every block's CID is a CIDv1 over its bytes with the DAG-CBOR codec (0x71) and SHA2-256, lens configuration, WASM and chunk blocks included, exactly as the node that wrote them computed it.

# `defra.backup.car.format.frames`: Independent frames with a seek table

- **Parents:** ["defra.backup.car.format"]

The CAR stream is cut between blocks into zstd frames of about 4 MiB uncompressed, each compressed on its own with its checksum. After the last frame, a zstd skippable frame holds the seek table: each frame's compressed and uncompressed size. A reader can start at any frame.

# `defra.backup.car.format.records`: Header, document entries and trailer

- **Parents:** ["defra.backup.car.format"]

Besides document blocks, the file holds records: DAG-CBOR maps whose `$dbk` key names their kind. The header (`"header"`) gives the format version (`major`, `minor`), the kind (`"full"` or `"incremental"`), when it was made, the collections chosen, and for an incremental backup the trailer CIDs of its parent chain, full backup first. The header also names the node that made the backup, by its peer ID. A document entry (`"doc"`) gives a document's genesis CID, its collection ID and its heads. A collection entry (`"coll"`) gives a `@branchable` collection's heads. State records (`"state"`, `defra.backup.car.format.state`) carry collection versions, policies, relationships and lens configurations. The trailer (`"trailer"`), last, gives the number of blocks before it, their total bytes and the SHA-256 of their CIDs in file order; the trailer's own CID is not part of that digest, and it names the backup. Records hold CIDs as byte strings, not as links: the rule that a block comes after the blocks it names covers block links only. A reader refuses a major version it does not know with `unsupported backup format version: <major>`.

# `defra.backup.car.format.state`: State records carry definitions, not node-local bytes

- **Parents:** ["defra.backup.car.format"]

A state record holds what another node needs to rebuild a collection's state, by content, never as the exporting node's storage bytes: no short IDs, no key prefixes, no sequence numbers, no journal positions. Its `kind` is one of:

- `"version"`: `collectionId` (CID bytes), `versionId` (CID bytes, the collection definition block), `active` (bool), `indexes` (list of maps: `name` text, `unique` bool, `fields` list of maps with `name` text and `descending` bool, `kind` one of `"ordered"`, `"vector"` or `"fulltext"`, and `config`, the kind's whole configuration as the index description holds it: a vector index's dimensions, metric, algorithm and its parameters, a full-text index's analyzer settings; never the node's local index ID), `encryptedIndexes` (list of field names), `policy` (map with `id` text and `resource` text, or absent), `branchable` (bool, written only as `true` for a `@branchable` collection; absent reads as `false`, so a file written before the key reads unchanged). A collection definition block commits to `@branchable` only under a governance root, so this record is where an import finds it. An index added after its collection version was created changes no version ID, so this record, not the definition block, is where an import finds it. A full-text index's `name` is its canonical `__fulltext__:<field>` name, as the node's index listing reports it.
- `"policy"`: `id` (text) and `body` (text, the policy as it was added).
- `"relationship"`: `policy` (text), `resource` (text), `object` (text, the document ID, or the collection ID for a `@branchable` collection's own registration), `relation` (text) and `subject` (text, an identity's DID or `*`). A backup holds every relationship on the documents it covers, and on each `@branchable` collection it covers whose creator registered it under its policy, as of its snapshot, full or incremental: the relationship records are a complete set, not a change list. Importing a backup adds every relationship it holds and removes each one its parent chain held that it does not, so a grant revoked between a full backup and its incremental is revoked when the chain is imported. A relationship no backup in the chain held, such as one granted on the importing node, is never removed by an import.
- `"lens"`: `source` and `destination` (CID bytes, collection version IDs), and `lenses` (list of maps: `wasm` CID bytes of the module's lens block, `inverse` bool, `arguments` DAG-CBOR map).

One record decodes to at most 32 MiB, counting each value it holds, its strings' bytes and its maps' storage. An index's `config` past that, about 18,000 small objects such as `{"a": 1, "b": "x"}`, can't be backed up, and neither can a lens with more than about 69,000 arguments or about 32 MiB of argument text: a node keeps each lens argument's value as text, so a lens's size is its number of arguments and their text, not the objects inside them. The export is refused before the file's first byte, naming the collection and the index or the lens whose configuration to shrink. A document's own fields are blocks, not records, and are never held to this.

An import maps each to the node's own storage: it allocates its own short IDs and rebuilds its indexes from the documents.

# `defra.backup.car.format.order`: Blocks in the order an import needs them

- **Parents:** ["defra.backup.car.format"]

The header comes first, then the collection definitions with their versions oldest first, then collection versions, policies and lens configurations, then lens blocks. Chunk documents come next, without their deletes. Then, for each document, its entry, its encryption key blocks, and its blocks with each block after every block it links to: its parent commits, its field blocks, its signature block and its key. Then the chunk deletes, then each `@branchable` collection's entry and its blocks from the oldest up, then the relationships, and the trailer last. Every block a block names comes before it, or, in an incremental backup, is held by its parent chain, so a reader streaming the file (after the chain) meets each block with everything it needs already read. A `@branchable` collection keeps the history of a document purged from it, which its blocks link: that history's blocks come just before the first collection block that names one of them, each after the blocks it names, as plain blocks with no document entry, so an import stores them and creates no document. Like a document's, that history must be whole and its keys included on request, or the export is refused before its first byte.

# `defra.backup.car.import`: Importing

- **Parents:** ["defra.backup.car"]

`defradb client backup import <file>`, `POST /api/v0/backup/import` with the file as the body, and `defra_backup_import` import a backup. The node reads the file as it arrives and holds a bounded part of it at a time, whatever its size: each block is checked and merged as it is read, never the whole file in memory. The import drives its own merges through the merge handler in the file's order, never through the deferred re-drive or the P2P merge coordinator, which merge in arrival order. A file that would make the node hold more than that bound fails, before the node holds it: definitions, policies and records before the first document over 32 MiB or 65536 records with `backup prelude is larger than an import holds: over 33554432 bytes of definitions and policies or 65536 records`, more than 4096 signatures whose blocks have not come with `backup holds more than 4096 signatures whose blocks have not come`, and more than 1048576 heads named and not yet held with `backup names more than 1048576 heads it has not held yet`, and a collection record for a collection its version records do not hold as `@branchable` - they are the only collections with one, so a file of them cannot grow what an import holds - with `backup collection record for <cid> names a collection its version records do not hold as @branchable`.

The import checks before each of its writes that its caller may still import: a `backup-import` permission revoked while it runs stops it with the error a refused import gives, and what was written before stays. An embedded node runs the import as one of its requests: shutdown refuses an import that has not started, with `the network runtime is shutting down`, and waits for one under way to end. When the import fails over HTTP early in a large file, the CLI and the HTTP client report the import's error, not the connection the node closed on the rest of the upload.

Over HTTP the import is exempt from the server's request timeout and from its request body limit: its only size limit is `max_backup_size` (`defra.backup.car.import.size`). The request timeout bounds instead the wait for each piece of the upload: when it is above 0, an upload that sends nothing for that long is refused with 408 and `backup upload sent nothing for <timeout> s`, which ends the import as a refused one, so it no longer keeps what it and earlier refused imports left from the orphan sweep (`defra.orphan_gc.import`). An embedded node's import and `defra_backup_import`, which read the file themselves, have no such wait. The CLI streams the file as the request body with its length declared, on a client with no whole-request time limit, and sends it once, never retrying it. When the node takes no more of the file, and has not answered, for two minutes, the CLI gives up with `the backup import stalled: the server took nothing for 120 s`.

# `defra.backup.car.import.faithful`: An import gives back the same documents

- **Parents:** ["defra.backup.car.import"]

Imported into an empty node, a backup gives every document the `_docID` it had. `_commits` returns the same commits with the same CIDs, heads and signatures, and each signature still verifies against its signer. Counters hold the same totals, LWW fields the same winners, and deleted documents stay deleted. Collection versions keep their IDs, the same version is active, lens migrations between them apply, indexes, unique indexes, full-text and vector indexes answer the same queries, and `@chunk` fields have the same chunk documents. An index an import restores is created on a generated chunk collection too, as the version it restores carries it, although a user's index creation on a chunk collection is refused (`defra.chunk.protect.admin_ops`). A `@branchable` collection stays `@branchable`, with or without a governance root, and its collection commits are the same. Every query returns what it returned on the exporting node.

A collection that is a downsample source restores its documents too, although the node refuses that collection's documents from peers.

# `defra.backup.car.import.populated`: Importing into a node that has data

- **Parents:** ["defra.backup.car.import"]

Imported into a node that already has documents, a backup merges like blocks received from a peer: a document both hold ends with both histories merged, and documents only the node has are untouched. A block of a document the node held before is checked as a peer's is: one signed by an identity that may not update the protected document fails with `backup block <cid> was not merged: signer <did> lacks update permission on protected document <docID>`. Whether a document is one the node held is told from the document a head's own history belongs to, not from the genesis its record names: a record whose head belongs to another document fails with `backup head <cid> belongs to document <docID>, not to document <docID> its record names` before the head is merged. A head named again by the file before its block arrives fails with `backup names head <cid> in more than one document record` rather than letting a later record replace an earlier record's owner. A collection record names no document, so it may name only its collection's own heads: one naming a document's head fails with `backup collection record for <collectionID> names head <cid>, which belongs to document <docID>` before the head is merged. A collection of the same name with a different collection ID fails the import with `collection <name> exists with a different collection ID`, and a local policy ID holding a different policy fails it with `policy <id> exists with a different body`, both before any document is written. A backup that gives a policy to a collection version the node serves without one fails with `backup gives collection version <versionID> a policy, but this node serves it without one`, and one that gives `@branchable` to a collection version the node serves as a plain collection fails with `backup gives collection version <versionID> @branchable, but this node serves it as a plain collection`, both before any document is written. A version record naming a collection other than the one the node stores the version under fails with `backup gives collection version <versionID> as collection <collectionID>, but the node holds it as collection <collectionID>`, also before any document is written. A unique index the merged documents violate fails as a peer's merge would. An index the backup gives a collection that the node cannot build over the documents it holds, a unique index two of them share a value of, fails with `backup index <name> on collection <collection> could not be built: <reason>` before any document is written, and fails the same way when the import runs again. Every block must merge or be one the node holds already: any other skip or rejection fails with `backup block <cid> was not merged: <reason>`.

# `defra.backup.car.import.local`: An import stays on this node

- **Parents:** ["defra.backup.car.import"]

An import is not replication. Imported documents are not pushed to replicators, the node's replication filter does not drop any, and no peer is asked for a block or a key: everything comes from the file. A block the import stores and has not merged yet, or never merged because the import was refused, failed or cut short, is not one the governance sweep, which merges the node's unmerged commits as a peer's and forwards them, merges or forwards. That holds until a peer sends the block: once a peer's merge has taken it, merged or deferred, it is the peer's once no import runs, and the sweep merges and forwards it as it does any peer's block. A block a peer's merge defers while an import runs stays the import's, since that import may need it; the node remembers up to 1024 such blocks and releases them, making them the peer's, when the last running import ends. A release the import's end makes that fails, and a release that end never makes because it was cancelled, leave the blocks to the next import to end; a node that restarts forgets them, and the orphan sweep then reclaims what the list held (`defra.orphan_gc.import`). A peer's release that reads the marks and fails is only reported: the block never reached the list, and is released when a peer sends it again with no import running, or else when the orphan sweep reclaims it. A release whose own write fails keeps its block in the list, for the next import to end. A release - a peer's, or the import's own end - that remembers its block just as the last import's end finds the list empty releases it itself, there being no end left to release it; one whose write finds another import running puts its block back and re-checks the count at once, and releases it there and then unless an import still runs. Past 1024 the list drops the oldest, counted by the `defradb.backup.import.deferrals_forgotten` metric, which counts blocks dropped and not a block a peer sent again, that one taking the place it already holds without a count: a dropped block stays the import's until a peer sends it again. Where a block put back after a failed release, put back by a cancelled end, or found by a release with an import running, lands among blocks deferred since is best-effort, so at the bound the oldest may not be the first dropped. Whoever marks the block merged, or deletes it, leaves nothing of the import's behind. Subscribers see each imported document's update as they would a peer's merge. A downsampled view fed by a collection the import restores is not fed by the import's documents.

# `defra.backup.car.import.integrity`: A damaged file is refused

- **Parents:** ["defra.backup.car.import"]

Each block's bytes are checked against its CID before anything of its document is written: a mismatch fails with `backup block does not match its CID: <cid>`. A block whose signature does not verify fails with `backup block <cid> has an invalid signature`. A file that ends before its trailer fails with `backup is truncated: no trailer`, and a frame whose checksum fails with `backup frame <n> is corrupt`. A version, policy or lens record after the definitions ended fails with `backup <kind> record is out of order: it comes after the definitions ended`. When the trailer is read, the import checks its block count, byte count and digest against the blocks it read; a mismatch fails with `backup trailer does not match its contents`, and the import is not recorded as completed. A head whose history names a parent commit neither the file nor the node holds fails with `backup block <cid> names <parent>, which is not in the backup`, before the head is merged. Documents imported before a failure stay imported.

# `defra.backup.car.import.resume`: An import can be run again

- **Parents:** ["defra.backup.car.import"]

An import interrupted part way (the node stopped, the connection dropped) finishes when it is run again from the start: the second run checks every block again, applies nothing of a head the node has merged, judges no such head again, and skips each record already applied, so the node keeps no progress of its own beyond what it stored and merged and the documents it marked as created by the backup. A block the import stores counts as merged on the node only once the head that applies it is merged, so a block a refused, failed or cut-short import leaves is still taken from a peer: syncing the document with a peer that holds its history applies that history as it would on a node that never saw the file. A head the node holds unmerged, one another backup stored as plain history of a document it purged among them, is merged. A completed import records its backup's trailer CID on the node, and importing a backup the node has recorded changes nothing: no counter is applied twice, no commit is added, and no relationship is added or removed, even one granted or revoked on the node since the first import. A file with a recorded header and another trailer applies nothing either, and fails once its trailer is read with `backup was imported before with trailer CID <recorded>, and this file's trailer CID is <trailer>`.

# `defra.backup.car.import.access_control`: Owners and relationships come back

- **Parents:** ["defra.backup.car.import"]

With local document ACP, an imported document has the owner it had, and every relationship granted on it since is restored: an identity that could read or update it on the exporting node can on the importing node, and no other can. A relationship is restored only on a document the backup created on this node, and only if it suits its policy as a relationship added on the node must (a relation its policy does not declare fails with `relation not found: <relation> in resource <resource>`): a relationship on a document the node held before fails with `backup relationship names document <docID>, which this import did not create`. A `@branchable` collection with a policy has its owner back too: its creator's registration, a relationship whose object is the collection ID, is restored when the backup covers that collection and the import created it, and the node serves it `@branchable` under the relationship's policy and resource; a relationship naming a collection this import did not create fails with `backup relationship names collection <collectionID>, which this import did not create`. A document or collection an import creates is marked created for the identity of the caller that ran it, and only a later import by that same identity (or by another anonymous caller) counts it as its own creation: an import by another identity is refused the relationships on it with the same error. All anonymous callers share one created mark value (the empty identity), and a document's created mark is written once: a later import by another identity neither claims nor overwrites it. With remote ACP (Vera), the backup carries no relationships; the importing node reads them from the chain.

A node on remote document ACP cannot store policies or relationships of its own, so it refuses a backup that holds any (one exported from a node with local document ACP, with a collection that has a policy) rather than restore its documents without them. It fails with `backup holds document access control policies and relationships, which a node on remote document ACP cannot restore: import it into a node with local document ACP, or export it again without the collections that have a policy`. The policies come in the file before any document, so the refusal comes before the import writes anything.

# `defra.backup.car.import.encrypted`: Encrypted documents read back

- **Parents:** ["defra.backup.car.import"]

An encrypted document exported with `--include-keys` reads back decrypted on the importing node, for the identities allowed to read it, without asking any peer for its key.

# `defra.backup.car.import.missing_key`: A document whose key the file has not delivered is refused

- **Parents:** ["defra.backup.car.import"]

A backup's encryption keys come before the blocks that decrypt with them (`defra.backup.car.format.order`). An import that reaches a document whose encrypted field it cannot decrypt, because the file had not delivered the field's key by the time the document's blocks were merged, fails with `backup is missing the encryption key for document <docID>` instead of restoring the document without the field. The document is not restored; documents before it stay restored. A peer's merge is unchanged: it still skips a field it cannot decrypt.

# `defra.backup.car.import.not_a_backup`: A JSON or foreign file is refused

- **Parents:** ["defra.backup.car.import"]

A file that is not a backup, including a JSON backup from an older version or from Go, fails with `the file is not a DefraDB backup`, and nothing is written.

# `defra.backup.car.import.size`: A node may cap the size of an import over HTTP

- **Parents:** ["defra.backup.car.import"]

`defradb start --max-backup-size <bytes>` (config `api.max_backup_size`) caps the bytes a backup import may upload over HTTP. It is 0 by default, and 0 means no cap. Under a cap, an upload must declare its length: one that declares none is refused with `backup import needs a Content-Length when max_backup_size is set` (HTTP status 411), and one that declares more than the cap is refused with `backup is larger than max_backup_size: <n> bytes` (HTTP status 413), `<n>` being the cap; both refusals come before the body is read, so nothing is restored. The bytes are also counted against the cap as they stream, and the import fails with the same 413 error at the byte that passes it. The CLI declares the file's length, so the node refuses a backup over the cap before it reads any of it. The embedded node and FFI have no cap.

# `defra.backup.car.verify`: Verifying a backup without a node

- **Parents:** ["defra.backup.car"]

`defradb backup verify <file>...` checks backup files with no node running. It checks every frame's checksum, every block against its CID, the trailer's counts and digest, and that every block a block names is in the file (or, for an incremental backup, in the files before it on the command line). With `--signatures` it also checks every signature. It prints `ok <trailer CID>` for each good file and exits 0. A damaged file prints the same error an import would give (`backup is truncated: no trailer`, `backup block does not match its CID: <cid>`, `backup frame <n> is corrupt`, `backup block <cid> has an invalid signature`) or `backup block <cid> names <cid>, which is not in the backup`, and exits 1.

# `defra.backup.car.inspect`: Inspecting a backup

- **Parents:** ["defra.backup.car"]

`defradb backup inspect <file>` prints, without a node, the header (format version, kind, creation time, collections, parent), each collection the backup holds with its document and block counts (an empty collection with `0 documents, 0 blocks`), the number of frames, the uncompressed and compressed sizes, and the trailer CID.

# `defra.backup.car.incremental`: Incremental backups

- **Parents:** ["defra.backup.car"]

`backup export <file> --parent <full backup> [--parent <incremental backup>]...` writes only what changed since the parent chain: the full backup and every incremental backup taken after it, in order. An incremental backup covers the same collections as its parent chain: `-c` must name the collections the full backup's header names (none for a full backup of every collection), or the export fails with `an incremental backup must cover the same collections as its parent` before anything is written. So the relationships an import removes, those the chain held that the incremental does not, are always on documents the incremental covers.

# `defra.backup.car.incremental.contents`: An incremental backup holds every new block

- **Parents:** ["defra.backup.car.incremental"]

An incremental backup holds the blocks the node has now that no backup in its parent chain held, and none that one of them held; a block it holds may link to blocks only the chain holds. Whether a block is new is decided by the CIDs the parent files list, not by priority, so a block a peer delivered late, whatever priority it carries, is in it. That rule covers document and collection blocks only: its state records (collection versions, policies, relationships, lens configurations) are complete as of its snapshot, not a change list, and are written whether or not a parent file holds a record with the same CID. Importing a full backup and then each incremental backup in order gives the same node as importing a full backup taken at the time of the last.

# `defra.backup.car.incremental.parent`: An incremental backup needs its parent

- **Parents:** ["defra.backup.car.incremental"]

Importing an incremental backup into a node that has no record of importing its parent (the record a completed import leaves) fails with `incremental backup needs its parent <trailer CID> imported first`, before anything is written. An incremental export whose parent's header names another node fails with `the parent backup was made by another node`.
