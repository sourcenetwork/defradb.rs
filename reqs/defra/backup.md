# `defra.backup.car`: Block backups

- **Parents:** ["defra"]

A backup is a file holding the blocks a node's documents are made of, not their values. Importing it into another node gives back the same documents: the same document IDs, the same commits and signatures, the same CRDT state, and the same answers to every query. It replaces the JSON backup, which recreated each document under a new ID and lost its history. This is a Rust-only format; Go's JSON backup is not read or written.

These requirements describe the CAR backup that #3293 builds. `backup export` writes it (#4113) and `backup import` reads it (#4114). The JSON backup and its import are gone: a JSON backup, from an older version or from Go, is refused (`defra.backup.car.import.not_a_backup`), and a Go node's documents move to this node by replication, or by converting its stopped store into a block backup (`defra.backup.convert`), whose blocks and CIDs are the Go node's own.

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

A document whose older commits were removed, by downsample retention or by a collection's `@retention(maxDepth: N)` history pruning, can't be restored from its blocks. An export that reaches one fails with `cannot back up documents whose history was pruned: <docID>, <docID>`, naming every such document of the export in document ID order, and leaves no file. An incremental backup reaches only the documents it writes: a document the chain holds as the node has it has no entry and no block of its own in the file, so its history is the chain's and an incremental refuses only a document it would hold a block of whose history is pruned.

# `defra.backup.car.export.keys`: Encryption keys only on request

- **Parents:** ["defra.backup.car.export"]

An encrypted document's key is a block of its history; the export reads it from wherever the node keeps it (the encryption store, or the KMS key store) and writes it unencrypted. An export that would include one fails with `the backup would hold plaintext encryption keys: export with --include-keys to allow it`, and leaves no file. With `--include-keys` (HTTP `"includeKeys": true`, FFI option `include_keys`) the keys are written and the encrypted documents export like any other.

An export whose file is encrypted (`defra.backup.car.encrypt`) is not asked for `--include-keys` and never refuses for one: the keys it writes are sealed by the archive's own encryption, so they are written by default and the refusal above applies to a plaintext file alone.

# `defra.backup.car.encrypt`: Encrypted backups

- **Parents:** ["defra.backup.car"]

A backup file may be encrypted with age (`age-encryption.org/v1`), to one or more X25519 recipients or to a passphrase, and every command that reads a backup reads an encrypted one when its caller gives it an identity or a passphrase. The whole file's plaintext is an ordinary, unchanged backup: `age -d` with the identity yields a file `defradb backup verify` accepts, and the seek table, the frames' checksums and the trailer's CID are those of the plaintext, so the same chain CID names a file whether it is stored encrypted or not and one chain may mix them.

Encryption belongs to whoever keeps the file, never to the node: `defradb client backup export --encrypt-to <recipient>...` and `defra_backup_export`'s recipients encrypt the file as it is written, `defradb client backup import --key-identity <file>` and `defra_backup_import`'s identity decrypt it as it is read, and `POST /api/v0/backup/export` and `POST /api/v0/backup/import` keep sending and taking a plaintext file so that no key ever crosses the network to the node. The CLI encrypts the response body as it arrives, in memory, and never writes the plaintext to disk first, so in that path the plaintext crosses the network before it is encrypted: it is protected only by the API's TLS, and the API carries it in the clear when TLS is not configured (`api.tls_enabled()` decides). A caller that keeps the file on the node's own disk, or that encrypts it where it is written (the FFI and the in-process export), never sends it. `defradb backup verify`, `inspect` and `compact` take the same identity or passphrase for the files they read.

What a caller gives is prepared before the command reads or writes its first byte, and before an import starts its import turn, so a key that cannot be read is refused with nothing written and nothing restored: an identity file read whole, its keys unwrapped once, and a passphrase held only in memory. Neither is ever written to a log, an error, or a file, and no error text echoes one. A local import's permission check opens a read-only transaction of its own before any key file is opened, and a key file is opened only once the caller's permission allows the command (`defra.backup.car.access`); that decision writes nothing. The archive's first bytes may be read to tell whether it is encrypted (and, for an encrypted file, its age header may be unwrapped before the import starts the node's import turn): no backup section is fed to an import, and no import transaction is opened, until that check accepts the key.

A file that is encrypted and is read without an identity or a passphrase fails with `the backup is encrypted: give its identity with --identity (--key-identity for a client backup command) or the FFI identity option, or its passphrase with --passphrase-file`. An identity or passphrase given for a standalone file that is not encrypted fails with `this backup is not encrypted: an identity or passphrase was given for a file that has none`; the refusal is a lone file's, because one chain may mix encrypted and plaintext members (`defra.backup.car.incremental`): a member of a chain is read with the key any member names, and a plaintext one is read as it is. A key the environment names (`DEFRA_BACKUP_IDENTITY`, `DEFRA_BACKUP_PASSPHRASE`) is no key the caller named, so it never refuses a plaintext file either. An identity file whose keys do not open the file fails with `the backup's identity does not decrypt it`, a passphrase that does not open it with `the passphrase does not decrypt the backup`, and a file whose age header does not parse, or which ends inside its plaintext, with `the backup's encryption header is corrupt` and `the encrypted backup is truncated`. Both refusals of `defra.backup.car.encrypt.keys` come before any backup section is fed to the import. An open that did not succeed is never reported as success by a later call: a refused open keeps its source, so a later open tries it again and refuses the same way until one succeeds, while an open dropped mid-job leaves the decryption interrupted.

# `defra.backup.car.encrypt.recipients`: Encrypting to recipients

- **Parents:** ["defra.backup.car.encrypt"]

`--encrypt-to <recipient>` (repeatable, FFI `recipients` as a comma-separated list) encrypts a file to each `age1…` X25519 recipient named. Each is parsed before the export's first byte, and a malformed one fails with `invalid age recipient: <text>`, the text echoed because it is the caller's own public input. An export names recipients or a passphrase, never both: naming both fails with `an encrypted backup takes age recipients or a passphrase, not both`. An encrypted file names no recipient in the clear and asks for no key the caller does not have.

# `defra.backup.car.encrypt.passphrase`: Encrypting to a passphrase

- **Parents:** ["defra.backup.car.encrypt"]

`--passphrase-file <file>` (`DEFRA_BACKUP_PASSPHRASE` when the command names no key of its own) encrypts the file, or opens it, with the file's whole contents but its last newline, read once before the first byte is read or written; an export that names a recipient or an identity keeps the environment's passphrase out of its cipher. A non-UTF-8 `DEFRA_BACKUP_PASSPHRASE` is refused without echoing its bytes rather than treated as unset; an empty `DEFRA_BACKUP_PASSPHRASE` is refused when an export would encrypt with it and when an encrypted file is opened with it, and an empty passphrase file is refused on either path: the refusal is `the backup passphrase is empty`. A passphrase is used for a human's file: age's scrypt recipient, with the work factor age chooses. A passphrase file that cannot be read fails with `failed to read the passphrase file <path>: <reason>` and a file whose passphrase does not open it fails with `the passphrase does not decrypt the backup`; the passphrase itself is never echoed.

# `defra.backup.car.encrypt.keys`: A key is given for the file that needs it

- **Parents:** ["defra.backup.car.encrypt"]

`--key-identity <file>` (`DEFRA_BACKUP_IDENTITY` when the command names neither an identity nor a passphrase) names an age identity file whose `AGE-SECRET-KEY-1…` lines open the file; `defradb backup verify`, `inspect` and `compact` name it `--identity`, and `defradb client backup export|import` name it `--key-identity`, since their `--identity` is the caller's ACP key; a file with no key it needs fails with `the backup's identity does not decrypt it`. A command that names neither an identity nor a passphrase for an encrypted file is refused by `defra.backup.car.encrypt`'s first refusal, and one that names either for a standalone plaintext file by its second. A command that names both an identity and a passphrase uses the identity. An identity or passphrase named by the environment is loaded only when an encrypted file actually needs it, and reused for every encrypted member of a chain: a plaintext standalone file is read even when the environment names a missing identity file or an invalid non-UTF-8 passphrase. A parent's key is opened only when the export names a parent: a full export opens no key, so an environment identity never refuses it. A passphrase file is read once, and its passphrase serves both the cipher and the parents' keys. A key file is opened only once the caller's permission allows the command, wherever the node makes that decision on the same machine: `defra_backup_export` and `defra_backup_import` decide the permission before they open one, and `defradb backup import` of a store decides the node's permission before it reads the file's key. A client-side command reads its own machine's key files before it makes any request: `defradb client backup export|import` and the offline `backup verify|inspect|compact` open the file the caller names there, and the node they reach decides `backup-export` or `backup-import` when the request arrives, never having held a key. A named recipient or identity is the cipher the caller named, so the environment's passphrase is not used beside it; the environment's passphrase stands in only when the caller names no cipher.

# `defra.backup.car.seal`: A sealed trailer

- **Parents:** ["defra.backup.car"]

The node that makes a backup signs its trailer with the node identity's own key, and the signature travels in the trailer record itself: `defra.backup.car.format.records`'s trailer gains an optional `seal`, a map holding the signature's `type` and `identity` (`defra.backup.car.format.records`'s block signature header, as document blocks write it) and its `value`, so an older reader reads the file as it did and the trailer stays the file's last section. What is signed is the trailer's own claims, domain-separated so that a seal can never be replayed as a block signature: the bytes `defradb.backup.seal.v1`, then the trailer's `blocks` and `bytes` as unsigned 64-bit little-endian integers, then its `digest`, which is SHA-256 over the bytes of every section's CID in file order (the trailer's own section excluded), in that order. A seal so signed commits to every block, every record and the file's order, because each block's bytes must hash to its CID. The signature algorithm is the node identity's key type, Ed25519, secp256k1, secp256r1 or ML-DSA-65, and its identity field holds the hex public key as a document block's signature header does.

A node started without an identity writes no seal, and no import or check requires one: a file made by such a node verifies as before, and so does `defradb backup compact`'s: the compaction runs with no node, so it has no identity to seal with, and its file is reported unsealed. A node whose identity is a registered remote signer has an identity even though it holds no private key here, so its export is sealed through that signer, and an export it cannot seal (an identity registered nowhere this process can reach, or one naming no signer) fails rather than leaving the file unsealed the node meant to seal. A sealed file's seal is checked when its trailer is read, after the trailer's counts and digest: `defradb backup verify` checks it before it reports the file, and an import checks it as it reads the trailer, as it checks the trailer's digest, before it records the import. `defradb backup verify` names the signer; an import only refuses a seal that does not verify. A seal that does not verify fails with `backup trailer seal does not verify: signed by <did>`, and a seal naming an algorithm this version cannot verify with `backup trailer seal names <type>, which this backup's reader cannot verify`.

# `defra.backup.car.seal.verify`: A check names the seal's signer

- **Parents:** ["defra.backup.car.seal"]

`defradb backup verify` checks every file's seal as it checks the file, and prints `ok <trailer CID> sealed by <did>` for a sealed file and `ok <trailer CID> unsealed` for one with no seal. `--signer <did>` holds the files to that signer: a file sealed by anyone else fails with `backup trailer seal is signed by <did>, not by <expected>`, and a file with no seal fails with `backup <path> is not sealed, and --signer names <expected>`. Without `--signer` the signer is printed and any signer, or none, is accepted. `defradb backup inspect` prints `sealed by: <did>` or `sealed by: none` after the trailer CID. A file whose seal does not verify fails with `backup trailer seal does not verify: signed by <did>` and exits 1, as a damaged file does.

# `defra.backup.car.export.missing_keys`: Missing encryption keys are refused

- **Parents:** ["defra.backup.car.export"]

A document whose blocks are all on the node but one of which names an encryption block the node no longer holds can't be restored with its encrypted fields. An export that reaches one fails with `cannot back up documents whose encryption keys are missing: <docID>, <docID>`, naming every such document of the export in document ID order, and leaves no file. A document whose history was also pruned is named by `defra.backup.car.export.pruned` instead, which is checked first; this refusal comes before `defra.backup.car.export.keys`, whatever `--include-keys` says.

# `defra.backup.car.export.stream`: An export streams

- **Parents:** ["defra.backup.car.export"]

The node never holds the whole backup in memory. Before it sends any byte, the export checks its snapshot: every document it writes has a whole history and whole encryption keys, and no plaintext key would be written without `--include-keys`, walking block links without holding block bytes. Telling which documents changed reads every covered document's current heads once, in document ID order, so an incremental's check scans the documents the store holds; everything after that scan is bounded by the change: an unchanged document's history is not walked and none of its blocks is written, so the links walked and the bytes written cost the change, not the store. A full backup writes every document, so its walk and its bytes are the store's. So the refusals of `defra.backup.car.export.pruned`, `defra.backup.car.export.missing_keys` and `defra.backup.car.export.keys`, like an unknown collection or a missing permission, come back as an ordinary error response (HTTP status 400 or 403) with no backup body. Over HTTP the response body is then the backup, sent as it is produced. A failure after the first byte (a read error, the client going away) ends the body without a trailer, which every reader refuses as `backup is truncated: no trailer`. The CLI and FFI write it to `<file>.temp` and rename it to `<file>` once the export has finished, so a failed export leaves no file at `<file>`. The node itself writes no file. A caller that goes away while the export checks its snapshot (over HTTP, by closing its connection) stops it at the next document or the next page of a `@branchable` collection's history walk or purged-history walk, so the node does not finish the check for nobody.

# `defra.backup.car.export.long_history`: A long history exports in bounded memory

- **Parents:** ["defra.backup.car.export"]

A document with a long history, thousands of updates or millions, exports like any other: the file holds every block of its history, each after the blocks it names, and imports back into the same document with the same commits. The node never holds that history whole while it exports: what it holds for one document grows with about the square root of the history's length (times the number of fields updated together) and a few megabytes of block bytes, not with the history, so a document's history never has to fit in memory to be backed up. A short history, the usual case, is read once and written from memory; the file is the same either way.

One history is not held that way: a block merged from a peer keeps the priority it came with and nothing checks it, so a link may point at a block no lower than its own, and the key order the segments are cut at does not hold. Such a history is walked whole, holding every block's CID and the CIDs it names, never their bytes, and written after the blocks each one names; a document's block bytes still never have to fit in memory, but its history's CIDs do.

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

Besides document blocks, the file holds records: DAG-CBOR maps whose `$dbk` key names their kind. The header (`"header"`) gives the format version (`major`, `minor`), the kind (`"full"` or `"incremental"`), when it was made, the collections chosen, and for an incremental backup the trailer CIDs of its parent chain, full backup first. The header also names the node that made the backup, by its peer ID. A document entry (`"doc"`) gives a document's genesis CID, its collection ID and its heads, and its `_docID` when that is not the genesis one: a `@chunk` field's chunk document's `_docID` comes from the chunk it holds, not from any block, so an entry that named only its genesis could not name the document a chain holds it as. A collection entry (`"coll"`) gives a `@branchable` collection's heads. State records (`"state"`, `defra.backup.car.format.state`) carry collection versions, policies, relationships and lens configurations. The trailer (`"trailer"`), last, gives the number of blocks before it, their total bytes and the SHA-256 of their CIDs in file order; the trailer's own CID is not part of that digest, and it names the backup. Records hold CIDs as byte strings, not as links: the rule that a block comes after the blocks it names covers block links only. A reader refuses a major version it does not know with `unsupported backup format version: <major>`.

# `defra.backup.car.format.state`: State records carry definitions, not node-local bytes

- **Parents:** ["defra.backup.car.format"]

A state record holds what another node needs to rebuild a collection's state, by content, never as the exporting node's storage bytes: no short IDs, no key prefixes, no sequence numbers, no journal positions. Its `kind` is one of:

- `"version"`: `collectionId` (CID bytes), `versionId` (CID bytes, the collection definition block), `active` (bool), `indexes` (list of maps: `name` text, `unique` bool, `fields` list of maps with `name` text and `descending` bool, `kind` one of `"ordered"`, `"vector"` or `"fulltext"`, and `config`, the kind's whole configuration as the index description holds it: a vector index's dimensions, metric, algorithm and its parameters, a full-text index's analyzer settings; never the node's local index ID), `encryptedIndexes` (list of field names), `policy` (map with `id` text and `resource` text, or absent), `branchable` (bool, written only as `true` for a `@branchable` collection; absent reads as `false`, so a file written before the key reads unchanged), `collectionSet` (map with `id` CID bytes, the set's ID, and `relativeId` int, this version's place in it, or absent for a version whose relations are not circular; an explicit `null` is refused, and absent reads as no set), `relations` (list of maps with `name` text, `relationName` text, `primary` bool, and `uncarried`, absent for a field a definition block carries and otherwise a map with `target`, `crdt`, the `id` the version holds the field under when a patch numbered it, and, beside a custom code, `customCrdt`: `target` is a map of one key, `kind` for a scalar's numeric kind, `collection` for a relation to another collection with `id` CID bytes and `array` bool, `relative` for a relation to a set member with `relativeId` int and `array` bool, or `this` for a relation to the collection itself with `array` bool), and `fieldOrder` (list of field names, the order the version keeps them in, written with `relations` and only when it has one: a merge that rebuilds a version from blocks alone meets the fields in the blocks' order, which is neither the names' nor the patch's). An explicit `null` for `relations`, for a field's `uncarried` or its `id` or `customCrdt`, or for `fieldOrder` is refused: the writer writes each key only for a value, so a `null` is a record nobody wrote. Absent reads as no relation and as no order, so a file written before the keys imports as it did. A collection definition block commits to `@branchable` only under a governance root, so this record is where an import finds it. An index added after its collection version was created changes no version ID, so this record, not the definition block, is where an import finds it. A full-text index's `name` is its canonical `__fulltext__:<field>` name, as the node's index listing reports it.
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

`defradb client backup import <file>`, `POST /api/v0/backup/import` with the file as the body, and `defra_backup_import` import a backup. The node reads the file as it arrives and holds a bounded part of it at a time, whatever its size: each block is checked and merged as it is read, never the whole file in memory. The import drives its own merges through the merge handler, taking its documents in the file's order: a batch's documents merge in the order the file names them, and a document record that fills a batch has its earlier documents' heads merged first. A head a shared merge transaction defers is merged again alone after the batch's runs finish, so a later document in that batch can be applied before an earlier one that deferred. It never uses the deferred re-drive or the P2P merge coordinator, which merge in arrival order. A file that would make the node hold more than that bound fails, before the node holds it: definitions, policies and records before the first document over 32 MiB or 65536 records with `backup prelude is larger than an import holds: over 33554432 bytes of definitions and policies or 65536 records`, more than 4096 signatures whose blocks have not come with `backup holds more than 4096 signatures whose blocks have not come`, and more than 1048576 heads named and not yet held with `backup names more than 1048576 heads it has not held yet`, and a collection record for a collection its version records do not hold as `@branchable` - they are the only collections with one, so a file of them cannot grow what an import holds - with `backup collection record for <cid> names a collection its version records do not hold as @branchable`.

A batch ends at 1024 pending records or 65536 pending heads named by them, whichever comes first; both counts are checked between records, so one record naming more than 65536 heads is not cut by the head count. Separately, 16 MiB bounds the block bytes of the heads queued for one merge as they are loaded: a head that would take that bound over drains the queued heads first, into merges of at most 16 MiB each, and a single head's block larger than 16 MiB merges on its own. A document record whose held heads fill that 16 MiB merge-input bound is drained inside its own span, and every batch's merges run, in the file's order, before the next batch's heads are held.

The import checks that its caller may still import in each transaction that writes a document's blocks, a merged mark, a lens migration or one of its merges: a `backup-import` permission revoked while it runs stops it with the error a refused import gives before that transaction's write, and a batch it had not merged when the permission went commits nothing, so no document merges after the revocation. A collection definition's blocks and the indexes built for it are stored without the check: they carry no document. What was written before stays. An embedded node runs the import as one of its requests: shutdown refuses an import that has not started, with `the network runtime is shutting down`, and waits for one under way to end. When the import fails over HTTP early in a large file, the CLI and the HTTP client report the import's error, not the connection the node closed on the rest of the upload.

Over HTTP the import is exempt from the server's request timeout and from its request body limit: its only size limit is `max_backup_size` (`defra.backup.car.import.size`). The request timeout bounds instead the wait for each piece of the upload: when it is above 0, an upload that sends nothing for that long is refused with 408 and `backup upload sent nothing for <timeout> s`, which ends the import as a refused one, so it no longer keeps what it and earlier refused imports left from the orphan sweep (`defra.orphan_gc.import`). An embedded node's import and `defra_backup_import`, which read the file themselves, have no such wait. The CLI streams the file as the request body with its length declared, on a client with no whole-request time limit, and sends it once, never retrying it. When the node takes no more of the file, and has not answered, for two minutes, the CLI gives up with `the backup import stalled: the server took nothing for 120 s`.

# `defra.backup.car.import.faithful`: An import gives back the same documents

- **Parents:** ["defra.backup.car.import"]

Imported into an empty node, a backup gives every document the `_docID` it had. `_commits` returns the same commits with the same CIDs, heads and signatures, and each signature still verifies against its signer. Counters hold the same totals, LWW fields the same winners, and deleted documents stay deleted. Collection versions keep their IDs, the same version is active, lens migrations between them apply, indexes, unique indexes, full-text and vector indexes answer the same queries, and `@chunk` fields have the same chunk documents. An index an import restores is created on a generated chunk collection too, as the version it restores carries it, although a user's index creation on a chunk collection is refused (`defra.chunk.protect.admin_ops`). A `@branchable` collection stays `@branchable`, with or without a governance root, and its collection commits are the same. Every query returns what it returned on the exporting node.

A collection that is a downsample source restores its documents too, although the node refuses that collection's documents from peers.

# `defra.backup.car.import.relations`: A restored version keeps its relations

- **Parents:** ["defra.backup.car.import"]

Imported into a node with no schema, a backup gives every collection version back with the relations it had: for one-to-one, one-to-many, self-referencing and circular schemas, `collection describe` names the same fields with the same `RelationName`, `IsPrimary`, `Kind`, `Typ` and `FieldID`, and the same `CollectionSet`, as the source node does, and every value survives a second export and import.

A collection definition block carries only the fields that hold a document value, so a relation's secondary side, the field that reads the other way, is in no block at all: a version rebuilt from blocks alone has neither. The backup's version record is where it comes from (`defra.backup.car.format.state`). It states the set each version belongs to (`defra.backup.car.import.relations.set`) and each relation field, both sides, with the fields the blocks leave out (`defra.backup.car.import.relations.fields`). An import applies all of it to the version its blocks rebuilt, before any document is restored, so the node answers the same queries as the source: `Dog { owner { name } }` and `User { dogs { name } }` both name their relation, a self-reference inside a set resolves through it, `patch-collection` on the restored version adds a field to the definition it has, and `backup export` writes the same metadata again.

An import that finds one of the record's relation fields missing from the version its blocks rebuilt refuses the file with `the backup's version holds relation field <name>, which the version this node restored from its blocks does not, and no definition block of the backup carries it`, rather than serve a collection whose definition lost a field the source answered with.

A version the node already serves under its name keeps the definition it serves when the operator declared that collection: a relation's secondary side is local-only, so a file never rewrites the half of a definition a peer's merge leaves alone (`defra.backup.car.import.populated`). A collection an import activated is the import's own: a later file of the same chain, or a corrected retry after a failed stream, reconciles the relation metadata it carries onto the version that import activated, and the node serves the restored definition without a restart.

# `defra.backup.car.import.relations.set`: A circular schema's set comes back

- **Parents:** ["defra.backup.car.import.relations"]

A version whose relations are circular at creation belongs to a collection set, and its membership is in no definition block: the set block names its members' IDs and nothing says which member a version is. The backup's version record carries the set's ID and this version's relative ID, and an import sets both on the version it restores, so `collection describe` shows the source's `CollectionSet` and a self-reference that resolves through the set finds its target by it rather than by a relation name.

# `defra.backup.car.import.relations.fields`: A relation's local-only fields come back

- **Parents:** ["defra.backup.car.import.relations"]

A relation side that holds an array is uncarried even when primary: a field block states its target collection but not that the side holds many, so the record carries the target with its array flag and the import restores that bit on the field the block rebuilt. For each relation field the version record carries `name`, `relationName` and `primary`, and for a field no definition block carries (`uncarried`) the field's whole shape: its kind (a scalar's numeric kind, a relation's collection ID, a member's relative ID, or the collection itself, each with whether it holds an array), its CRDT type, and the FieldID a patch numbered it with, since a block a patch writes for such a field states no kind at all. An import sets `relationName` and `primary` on the field the blocks rebuilt and adds the field they do not carry, then puts the version's fields in the order the record states (`fieldOrder`), which is the source's: a collection's parser writes them by name, and a patch appends the fields it adds to a version already ordered, so neither the blocks nor the names say where a field belongs. A field the record does not name, one only the version the node already held has, keeps a place after the named ones. A file whose record states no order is placed `_docID` first and the rest by name, as such a file always was. A record that states the order for a version the node's merge could not place also states the FieldID the field belongs under, and an import takes it, so the restored version numbers the field as the source's does. An explicit `null` for a field's `id` or `customCrdt`, or for `fieldOrder`, is refused rather than read as absent: the writer writes each key only for a value, so a `null` is a record nobody wrote. A restored version's fields are then in the source's order and both sides of the relation read.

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

An import interrupted part way (the node stopped, the connection dropped) finishes when it is run again from the start: the second run checks every block again, applies nothing of a head the node has merged, judges no such head again, and skips each record already applied, so the node keeps no progress of its own beyond what it stored and merged and the documents it marked as created by the backup. A failure the file or node deterministically refuses, such as a collection or policy clash or an index that cannot be built, fails the same way on a rerun until it is corrected; running again resumes interruptions and corrected failures. An upload that stops early settles the documents whose records already ended, without recording the archive complete: a read error, an HTTP body failure or a dropped sender ends the import, waits for what it can settle, and leaves the archive unrecorded so a later run finishes it. A block the import stores counts as merged on the node only once the head that applies it is merged, so a block a refused, failed or cut-short import leaves is still taken from a peer: syncing the document with a peer that holds its history applies that history as it would on a node that never saw the file. A head the node holds unmerged, one another backup stored as plain history of a document it purged among them, is merged. A completed import records its backup's trailer CID on the node, and importing a backup the node has recorded changes nothing: no counter is applied twice, no commit is added, and no relationship is added or removed, even one granted or revoked on the node since the first import. A file with a recorded header and another trailer applies nothing either, and fails once its trailer is read with `backup was imported before with trailer CID <recorded>, and this file's trailer CID is <trailer>`.

# `defra.backup.car.import.batched`: An import commits documents in batches

- **Parents:** ["defra.backup.car.import"]

An import commits a file's documents a batch at a time, not one by one: it stores their blocks a few megabytes to a write, merges the heads of up to 1024 documents together, each through the merge handler with every check a lone merge makes, and then marks merged, in one write, the blocks each head that merged applied, never before its merge committed. A batch ends at 1024 pending records or 65536 pending heads named by them, whichever comes first; both counts are checked between records, so one record naming more than 65536 heads is not cut by the head count. Separately, 16 MiB bounds the block bytes of the heads queued for one merge as they are loaded: a head that would take that bound over drains the queued heads first, into merges of at most 16 MiB each, and a single head's block larger than 16 MiB merges on its own (`defra.backup.car.import`). A document record whose held heads fill that 16 MiB merge-input bound is drained inside its own span, and every batch's merges run, in the file's order, before the next batch's heads are held. It also ends early for a head the file holds after its record, which merges after the documents before it, and a block several documents share, a field set alike, does not end one. With the node's default durability a restore therefore syncs its log a few times a batch, not several times a document. Interrupted at any point, it finishes as `defra.backup.car.import.resume` says, and gives the same documents as an import that was never interrupted. An import that stops on a damaged or cut-off part of its file first restores the documents whose records ended before it. A document that fails to merge, or whose head the file does not hold (`backup head <cid> is not in the backup`), stops the import with that document's own error, the first in file order when several fail; a head the file has not held by the trailer is judged missing there, with any merge failure of the trailer's batch in file order. The documents before it stay restored, and a later document already merged stays merged.

# `defra.backup.car.import.access_control`: Owners and relationships come back

- **Parents:** ["defra.backup.car.import"]

With local document ACP, an imported document has the owner it had, and every relationship granted on it since is restored: an identity that could read or update it on the exporting node can on the importing node, and no other can. A relationship is restored only on a document or collection the backup created on this node, or a file of the chain before it; a purge clears the document's creation marks, so a document purged and added again under the same DocID takes no earlier grant: an incremental writes the complete relationship set again, unchanged documents included, while it writes no entry for those documents, so the chain's earlier files are what mark them created, and only if it suits its policy as a relationship added on the node must (a relation its policy does not declare fails with `relation not found: <relation> in resource <resource>`): a relationship on a document the node held before fails with `backup relationship names document <docID>, which this import did not create`. A `@branchable` collection with a policy has its owner back too: its creator's registration, a relationship whose object is the collection ID, is restored when the backup covers that collection and the import created it, or a file of the chain before it did, and the node serves it `@branchable` under the relationship's policy and resource; a relationship naming a collection this import did not create fails with `backup relationship names collection <collectionID>, which this import did not create`. A document or collection an import creates is marked created for the identity of the caller that ran it, and only a later import by that same identity (or by another anonymous caller) counts it as its own creation: an import by another identity is refused the relationships on it with the same error. All anonymous callers share one created mark value (the empty identity), and a document's created mark is written once: a later import by another identity neither claims nor overwrites it. With remote ACP (Vera), the backup carries no relationships; the importing node reads them from the chain.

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

# `defra.backup.car.import.local_file`: Importing a backup on the node's machine

- **Parents:** ["defra.backup.car.import"]

`defradb backup import --local <file>` restores a backup into the node's own store on the machine the command runs on, with no HTTP, using the config's `datastore.path` and the node's own settings. The file is read a piece at a time, in order, straight into the import this requirement's parent describes, so what the file holds and what it refuses are the same. The store is opened for this one command, so no node may run on it: a store a node holds is refused, before anything is read or written, with `the store at <dir> is in use: stop the node on it before importing a backup into it`. A node that keeps its store in memory refuses with `a local import needs a store on disk, and this node keeps its store in memory`.

Document ACP is the node's, decided from its config: a node on local document ACP restores policies, owners and relationships as the parent describes, and a node on none stores the same policies and relationships but decides nothing with them. A node whose document ACP is remote (`vera`, `vera-embedded`) refuses, before anything is read, with `a local import needs the node's document ACP to be local or none: this node's document ACP is <type>`, because the provider the store's merges would decide by is not reachable with no node running.

The import's own writes run as one identity: the node's, whose identity is the one its keyring holds, as `defradb start` runs the store with it; a store whose keyring holds none runs them as the caller `--identity` names, which owns node access control a store does not yet enforce, with `acp.node_owner` unset, as the identity `defradb start` runs as owns it (`defra.acp.node.owner`). A store with no keyring identity and no `--identity` runs them as no one, which is only valid with node access control not deciding: in development mode with `acp.node_enable` unset and no `node_owner`, the import restores with node access control deciding nothing. The command never creates an identity. `--identity` is the caller, and `--key-identity` / `--passphrase-file` are the file's, read as `defra.backup.car.encrypt` says. A store whose node access control it is asked to enable, and which holds neither a node identity nor `--identity` to own it, is refused before the file is read: the NAC is initialized as `defradb start` initializes it, and treating a fresh store with node access control enabled and no owner, that initialization fails with `failed to initialize NAC: can not start nac without identity`, which the command reports as `invalid config: ...`; that refusal stands before the import writes anything. A store whose node access control is already enabled, and which holds neither a node identity nor `--identity` to write as, is refused before the file is read with `a local import into a store whose node access control is enabled needs an identity to write as: name one with --identity, or let `defradb start` give the store a node identity`, so the import does not fail part way through as no one.

Who may import is the HTTP import's rule: with node access control enabled the identity `--identity` names, and no identity when it names none, needs the `backup-import` permission and is refused with `not authorized to perform operation. Permission: backup-import` before the file is read and before the import writes anything; without node access control only a node in development mode imports, with `operation not permitted whilst development mode is disabled`. The store is opened, and so migrated, before either is decided. A store whose NAC was never configured keeps none: `defradb start` starts a NAC it was never asked to enable disabled, and so does this command. A store whose node access control is enabled, or is first enabled here with an owner, has its policy initialized with that owner, since node access control is what decides; a store already enabled keeps the policy and owner it has. On a store that holds no node identity, the caller the import's own writes run as also needs `patch-collection`, `new-index`, `new-encrypted-index` and `set-migration`, and is refused with `not authorized to perform operation. Permission: <permission>` before the file is read and not part way through after its definitions were merged; a caller lacking `backup-import` is refused for that first, since it is what the import decides. A run refused before it reads leaves the store holding none of the file; a run that is cut short after it read, or that fails for a cause corrected before a rerun, leaves what it merged, and the same command on the whole file finishes it (`defra.backup.car.import.resume`). A deterministic refusal, such as `collection <name> exists with a different collection ID`, `policy <id> exists with a different body`, or `backup index <name> on collection <collection> could not be built: <reason>`, fails the same way on a rerun until the cause is corrected.

The command holds a piece of the file and what the import itself holds, never the whole file. A run cut short before its completion record commits leaves what it merged and records nothing, and running the same command again on the whole file finishes it (`defra.backup.car.import.resume`); a run whose file or node deterministically refuses it fails the same way on a rerun until corrected. A read error stops the import through the same abort-and-wait path and is reported as the read error, after the completed pending documents are settled, not masked by the stopped import. Before an import records completion it resumes and awaits every relevant active-version index build left in progress, leaving indexes already built alone, and records completion only after those builds finish. A run interrupted after that record commits applies nothing on the next run, which finds the import recorded.

# `defra.backup.car.verify`: Verifying a backup without a node

- **Parents:** ["defra.backup.car"]

`defradb backup verify <file>...` checks backup files with no node running. It checks every frame's checksum, every block against its CID, the trailer's counts and digest, and that every block a block names is in the file (or, for an incremental backup, in the files before it on the command line). With `--signatures` it also checks every signature. It prints `ok <trailer CID> sealed by <did>` for each good sealed file, `ok <trailer CID> unsealed` for one with no seal, and exits 0. A damaged file prints the same error an import would give (`backup is truncated: no trailer`, `backup block does not match its CID: <cid>`, `backup frame <n> is corrupt`, `backup block <cid> has an invalid signature`) or `backup block <cid> names <cid>, which is not in the backup`, and exits 1.

# `defra.backup.car.verify.chain`: Verifying a chain

- **Parents:** ["defra.backup.car.verify"]

`defradb backup verify --chain <file>...` checks that the files form one chain, in order, as it checks each file: every file after the first is an incremental, and its header's `parents` are exactly the trailer CIDs of the files before it, in order; the first is a full backup with no parents; every file covers the collections of the first and names the node that made it. A file that breaks the chain prints `backup <path> is an incremental with no parent before it` when it is the first, `backup <path> is a full backup, but the chain before it is not empty` when a later file is full, `backup <path> names parents <cid>, <cid>, not the files before it` when its parents are not the chain's, `backup <path> was made by another node than <path>` when its node differs from the first's, and `backup <path> covers <collections>, not those of <path>` when its collections differ from the first's, and exits 1. Without `--chain` the files need not form a chain, and only each file's own links are checked as `defra.backup.car.verify` says.

# `defra.backup.car.inspect`: Inspecting a backup

- **Parents:** ["defra.backup.car"]

`defradb backup inspect <file>` prints, without a node, the header (format version, kind, creation time, collections, parent), each collection the backup holds with its document and block counts (an empty collection with `0 documents, 0 blocks`), the number of frames, the uncompressed and compressed sizes, and the trailer CID.

# `defra.backup.car.incremental`: Incremental backups

- **Parents:** ["defra.backup.car"]

`defradb client backup export <file> --parent <full backup> [--parent <incremental backup>]...`, `POST /api/v0/backup/export` with the chain's records ahead of the export's answer, and `defra_backup_export` with its `parents` (comma-separated paths) write an incremental backup: only what changed since the parent chain, which is the full backup and every incremental backup taken after it, in order. The header's `parents` are the chain's trailer CIDs, full backup first. The chain is checked as `defra.backup.car.verify.chain` checks it. An incremental backup covers the same collections as its parent chain: `-c` must name the collections the full backup's header names (none for a full backup of every collection), or the export fails with `an incremental backup must cover the same collections as its parent` before anything is written. So the relationships an import removes, those the chain held that the incremental does not, are always on documents the incremental covers.

The export reads the chain's document entries, one entry a file at a time, merging them in DocID order so a document's state is the last entry for it along the chain, and holds one document's walk at a time; it never holds the chain's CIDs or entries whole. A file writes the chunk collections' documents before the others (`defra.backup.car.format.order`), so the export reads the two parts apart, each part's entries DocID-ordered. The CLI and FFI read the parent files themselves; over HTTP the CLI sends every file's entries as the request body, each file's marked apart, and the node reads them as they arrive. Every replay pass checks the parent file's seal and trailer CID again against the trailer the headers validated; a parent changed in place between passes fails with `backup trailer is <actual>, not the validated parent's trailer <expected>` before any of its records reach the export or compaction. A parent path replaced after its header was checked cannot change the entries the export compares against: the source, and the spooled chain body's writer, read the open handle whose header and trailer were checked, not a newly opened path. A body that marks a number of files other than the parents it declares fails with `an incremental backup names <n> parents but its body holds <m> files`, and a body that stops before its end marker fails with `a chain body is cut short before its end`. Over HTTP the node decides `backup-export`, and that backups are enabled, before it reads the body; the body is spooled to a temporary file, never held whole, no larger than the node's `max_backup_size` (unlimited by default, as for an import), and each entry frame is refused past the bytes a record may take (`a parent entry's frame is larger than the 33554432 bytes a record may take`) or with none at all (`a parent entry's frame is empty`). The node trusts the parents' entries its caller sends it: the caller owns the chain it supplies, and `defra.backup.car.verify.chain` checks the files' links to one another, not that each file's entries match its contents. The chain's header alone is read for every file of it, small and checked before the export's first byte.

Go DefraDB has no block backup at all, so no Go behavior is ported here: the incremental backup, the chain's check, the chain import and the compaction are Rust's own.

# `defra.backup.car.incremental.contents`: An incremental backup holds every new block

- **Parents:** ["defra.backup.car.incremental"]

An incremental backup holds the blocks the node has now that its parent holds not at all, and none its parent holds; a block it holds may link to blocks only its parent or an earlier file of the chain holds. Its prelude is the exception: every file carries its own collection definitions, versions, policies, lens configurations and their blocks, which a restore applies before its first document, so those blocks are rewritten in each file. Beyond that prelude, an incremental's size is proportional to the change since its chain, not to the store: it holds an entry only for a document whose heads differ from the chain's, a new document included, and none for a document the chain already holds as the node has it. A full backup holds an entry for every document it covers. Every file holds a collection entry for every `@branchable` collection it covers, even an unchanged one: an import finds a collection's relationships only through its entry. A changed collection's blocks follow its entry; an unchanged one's history is the chain's.

A document's state after a chain is the last entry for it along the chain's files, in order; a document no file of the chain names is not in the chain at all. So the export merge-joins the chain's files against its own scan, one cursor a file, each part in DocID order (`defra.backup.car.format.order`): the smallest DocID the cursors hold is taken, every cursor holding it yields its entry, and the last file's entry is the document's state. A `@branchable` collection's entry, which every file writes, is read apart from the merge, as many as there are collections, a later file's winning; an unchanged one's history is the chain's. The export holds one cursor a file and one entry a cursor, never a file's entries or the chain's. A document whose heads equal the chain's last entry is unchanged: it is inherited from the chain, with no entry and none of its blocks. A document whose heads differ, or that no file of the chain names, is changed: its entry is written and its blocks are walked. A document the node no longer holds, though the chain does, is written as an entry naming no heads; a document the node holds with a deleted head is written as its head names it, so a delete is a change like any other.

Whether a block is new is decided by a walk with two frontiers, one from the document's heads now and one from the heads the parent names for it, each block taken from the highest priority first, the way `git rev-list new ^old` uses generation numbers. The old frontier follows only links, and every block it reaches is old: not carried, and not descended into from the new side. The new frontier follows every block it reaches that the old frontier has not reached, and each of those is carried. The walk ends when the new frontier is empty. It holds one document's two frontiers at a time, never a file's blocks or a chain's CIDs.

The walk cannot miss a block: a block is old only once the parent's heads reach it by their links, so a block the document's heads reach and the parent does not is carried, whatever priority it carries. That is what catches a block a peer delivers late, below the parent's heads and at a priority no higher than its parent's. The walk cannot resend a block of the chain either, as long as every block's links go to a lower priority than the block, which the node's own writes ensure: a block a peer stored at a higher priority than the parent's heads can make the old frontier fall behind, and the file then holds a chain block again. An import applies that block again and changes nothing; nothing is lost.

A carried block is written after the blocks it links that are carried too, and a link the chain holds is not written. Definitions, lens blocks, version, policy, relationship and lens records are complete as of its snapshot, not a change list, and every file of a chain writes them again. Importing a full backup and then each incremental backup in order is add-only (#4493): it merges each file's entries like a peer's blocks and never removes a document the target holds. A headless entry, the record an export writes with no heads for a document the source node no longer holds, adds nothing and deletes nothing: the target keeps the document and any local update to it, so a document the source purged (deleted) survives on the target, and one the target does not hold stays absent. An incremental's live entries still merge, so a document the source updated or deleted by a commit is the merged history of the chain and the target, and an unchanged document is the chain's.

# `defra.backup.car.incremental.parent`: An incremental backup needs its parent

- **Parents:** ["defra.backup.car.incremental"]

`defradb client backup import <file>...` and `defradb backup import --local <file>...` import a chain, in order: the full backup first and each incremental after its parent. Importing an incremental backup into a node that has no record of importing its parent (the record a completed import leaves) fails with `incremental backup needs its parent <trailer CID> imported first`, naming the first of its parents the node has no record of, before anything is written. An incremental export whose parent's header names another node fails with `the parent backup was made by another node`.

# `defra.backup.car.compact`: Compacting a chain into one full backup

- **Parents:** ["defra.backup.car"]

`defradb backup compact <file>... --output <file>` writes one full backup holding everything the chain holds, with no node running: the files are read in order, a full backup and its incrementals, and checked as `defra.backup.car.verify.chain` checks them. The compacted file's header is a full one with no parents; its documents are the chain's merged state, a later file's entry winning, each document's entry naming the heads the last file that names it gives, followed by every block of the chain's blocks for it once, each after the blocks it links, with signature and encryption metadata leaves written as they are rather than decoded as document blocks; a collection's entry and history are the same; the definitions, versions, policies, lens configurations and relationships are the newest file's. It is written as a full backup is, and importing it into an empty node gives the same documents as importing a full backup taken from the source node after the last file: a document the source purged since the base is named with no heads there, so an add-only import adds nothing for it, while importing the chain in order keeps the document the base restored. A chain that does not verify, or a compacted backup whose documents a file of the chain holds only partly, fails with the error of the check that refused it. The command holds one file's frame and one document's blocks at a time: the compacted file is never held whole in memory. A file whose trailer carries a seal has it checked as `defra.backup.car.seal` checks it, so a chain a compaction reads is a chain `defradb backup verify` accepts; a file with no seal is read as before. Its output is plaintext, so a chain that holds an encryption block is refused with `the backup would hold plaintext encryption keys: export with --include-keys to allow it` unless the caller gives `--include-keys`. The blocks it gathers are spooled to a scratch file with no name, so a compaction killed mid-gather leaves no plaintext key on disk under a name.

# `defra.backup.store`: Store backups

- **Parents:** ["defra"]

A store backup is a copy of a node's whole store on disk, taken for disaster recovery of that node: not documents and their blocks, as a block backup holds, but the storage engine's own files, in a backup directory of the node's. Backups in one directory share every file they have in common, so a backup of a store that changed little since the last one adds little. A store encrypted at rest stays sealed in its backups. A store backup is restored only into an empty store directory, with no node running on it, and the node started there then answers every query as the node did when the backup was taken.

A store backup holds the store and nothing else. The node's keyring (the at-rest encryption key, the node identity's key and the searchable encryption key) and an embedded Vera node's `vera` and `vera-worker` directories are not in it: back them up alongside it, since a store encrypted at rest does not open without its key and a node restored without its identity is a different node.

# `defra.backup.store.directory`: The backup directory

- **Parents:** ["defra.backup.store"]

The backup directory is `datastore.backup_path` in `defradb start`'s config (`backups` under the root directory when unset, a relative path read from the root directory, and no backup directory when set to an empty string), `NodeBuilder::with_backup_dir` for an embedded node, and the `backup_dir` node option over FFI. A node whose backup directory is its store directory, or inside it, refuses to start with `backup directory <dir> is inside the store directory <store dir>: choose a directory outside it`.

# `defra.backup.store.access`: Who may back up the store

- **Parents:** ["defra.backup.store"]

With node ACP enabled, creating, listing and purging store backups need the node permission `backup-store`, on every client: the embedded node, HTTP, the CLI and FFI. The node owner and the node's admins hold it, as they hold every other node permission; another identity holds it only once it is granted it. An identity without it, or no identity, is refused before the store or the backup directory is read or written, and a create or purge whose caller lost the permission while it waited for the node's turn (`defra.backup.store.create`) is refused then, having changed nothing, with `not authorized to perform operation. Permission: backup-store` (HTTP status 401). `backup-export` and `backup-import` do not grant it, and it grants neither. With node ACP disabled, only a node in development mode serves them; any other node refuses with `operation not permitted whilst development mode is disabled` (HTTP status 403). A create or purge that passed its check once it got its turn finishes even if the permission is taken away while it runs, as an export already streaming does.

A store backup holds every document whatever its document ACP, so the permission comes with no document permission and none is asked for.

# `defra.backup.store.create`: Creating a store backup

- **Parents:** ["defra.backup.store"]

`defradb client storage backup create`, `POST /api/v0/storage/backups`, `defra_store_backup_create` and the embedded node's `create_store_backup` back up the running node's store into its backup directory, creating the directory when it does not exist. The answer names the backup: `{"id": <n>, "createdAt": <unix seconds>, "files": <tables copied>, "bytes": <their size>}`. A backup that was created but whose description then cannot be read answers `{"id": <n>, "error": "<why>"}`: the backup is there, and lists and restores as any other. Ids start at 1 and each backup's is one past the largest the directory holds.

Writes go on while a backup is created. The backup holds every write acknowledged before the create was asked for, and no write is half in it: a write acknowledged while it runs is in it whole or not at all. The copying runs off the database's workers, so queries and writes keep being served while a large store is copied. A file the store holds that an earlier backup in the directory already holds is not copied again. While a backup copies, the store's compaction waits for the copy to end: a long backup under heavy writes can slow writes down, and then refuse them as a store that cannot compact does, until the copy ends.

A create, and a purge, take as long as the store and the backup directory call for. Neither is bound by the HTTP request timeout, and the CLI waits for the answer however long it takes and sends the request once, never again on a failure, so a create it reports failed did not run twice. Over HTTP a create's body is never read, and a purge's body holds at most 1024 bytes, or `max_body_size` when that is smaller, whatever the request timeout: a larger one answers 413, and purges nothing. With a request timeout set, a purge's body must also arrive within it: one still arriving when it passes answers 408, and holds no concurrency slot while it arrives.

Creates and purges on one node take turns: one waits for the one before it to end, so neither sees the other's work half done. The access check of `defra.backup.store.access` is made again once a create or purge has its turn. A backup directory another process is creating, purging or restoring from at the same moment refuses with `backup directory <dir> is in use by another process`, and changes nothing.

A node that stops while a backup is under way closes its store without waiting for a backup that has not yet captured the store, and that backup ends with an error. Once a backup has captured the store, its copy holds the store's compactions off, so a stop that has to end a compaction waiting behind the copy waits for the copy to end; the stop is bounded by the copy, never longer.

A store backup runs outside any transaction: over HTTP one that names a transaction refuses with `store backups do not run in a transaction` (HTTP status 400), and the CLI refuses `--tx` with the same text before it sends any request.

Over HTTP a create, list or purge a node cannot run answers with the status its cause calls for: a backup directory in use by another process 409, a node shutting down 503, a store or backup directory that is full 507, a failure of the storage engine 500.

# `defra.backup.store.list`: Listing store backups

- **Parents:** ["defra.backup.store"]

`defradb client storage backup list`, `GET /api/v0/storage/backups`, `defra_store_backup_list` and `list_store_backups` answer every backup in the node's backup directory, oldest first, each as `create` names it. A backup whose description cannot be read is listed as `{"id": <n>, "error": "<why>"}` rather than left out; a backup a purge under way deletes while the list reads is left out, as it is gone. A backup directory that does not exist holds no backup: the list is `[]`. A list does not wait for a create or a purge under way.

# `defra.backup.store.purge`: Purging old store backups

- **Parents:** ["defra.backup.store"]

`defradb client storage backup purge --keep <n>`, `POST /api/v0/storage/backups/purge` with `{"keep": <n>}`, `defra_store_backup_purge` and `purge_store_backups` delete every backup but the `n` newest, and every file no remaining backup holds. `--keep 0` deletes them all. The backups kept list and restore as before. A purge waits for a create under way on the node to end, and a create waits for a purge, so a purge never deletes a file a backup being created has copied.

# `defra.backup.store.memory`: A node without a store on disk has no store backups

- **Parents:** ["defra.backup.store"]

A node that keeps its store in memory refuses to create, list or purge store backups with `store backups need a store on disk, and this node keeps its store in memory`. An embedded node with a store on disk built without a backup directory refuses with `store backups need a backup directory, and this node was started without one`. Both refusals come after the access check. Over HTTP both answer 400.

# `defra.backup.store.restore`: Restoring a store backup

- **Parents:** ["defra.backup.store"]

A store backup is restored offline, with no node running on the store directory, by `defradb storage restore`.

# `defra.backup.store.restore.command`: The restore command

- **Parents:** ["defra.backup.store.restore"]

`defradb storage restore [--from <backup dir>] [--id <n>] [--into <store dir>]` restores a store backup with no node running: backup `n` (the newest readable one when `--id` is not given) from `<backup dir>` (the config's backup directory when not given) into `<store dir>` (the config's store directory when not given). It prints `restored store backup <n> into <store dir>`. A node started on the store directory then answers every query, documents, commits and indexes alike, as the backed-up node did when the backup was created.

# `defra.backup.store.restore.source`: The backup a restore reads

- **Parents:** ["defra.backup.store.restore"]

A backup directory holding no backup refuses with `backup directory <dir> holds no store backup to restore`, and an id it does not hold with `backup directory <dir> holds no store backup <n>`. A restore holds the backup directory as a create or a purge does, for its whole run, so a node's create or purge in it meanwhile is refused, and a backup directory a node is creating or purging in refuses the restore with `backup directory <dir> is in use by another process`. A backup directory that is the store directory or inside it refuses with `backup directory <dir> is inside the store directory <store dir>: choose a directory outside it`, and a store directory inside the backup directory with `store directory <store dir> is inside the backup directory <dir>: restore into a directory outside it`, before either is touched. A restore refused for its backup directory or its backup writes nothing: the store directory is as it was (one that did not exist still does not), and the backup directory gains at most the lock file every backup directory a node wrote into already holds.

# `defra.backup.store.restore.live`: A restore never writes into a store in use

- **Parents:** ["defra.backup.store.restore"]

A restore writes the store in place, into the store directory itself, so a store directory that is a mounted volume or a link to a directory restores as any other. It first marks the store directory as being restored, durably, and removes the mark last, once the store is whole; a node started on a marked store directory refuses to open it, with `a store restore into <dir> was cut short: run defradb storage restore again`, and changes nothing in it. The store directory must not exist or be empty. One that holds a store, the stopped node's own included, refuses with `store directory <dir> already holds a store: restore into an empty directory`, and one that holds anything else with `store directory <dir> is not empty: restore into an empty directory`; both leave it as it was. A restore into the store directory of a running node refuses with `store directory <dir> is in use by a running node: stop the node before restoring into it`, before it writes anything, and the node keeps running unchanged. A restore holds the store directory's lock, the one an open store takes, from before it writes until the store is whole, so no node opens the store directory while it runs; once it holds the lock it looks at the store directory again, so a store a node made and closed there, or another restore finished there, since the restore first looked is refused as above and kept. A node whose open a restore overtook refuses with `store directory <dir> is being restored by another process`.

A restore cut short (killed, or a crash) leaves the store directory marked, so no node opens the store half restored. The next restore into the same store directory clears what the one cut short wrote, keeping the mark until its own store is whole, and restores as any other. A restore that fails before its store is whole (a full disk, a missing key, a failure of the storage engine) removes what it wrote, the mark last, and leaves the store directory as it found it, except for the store directory's lock file, which stays (a store directory the restore made is left holding only that file, which a node or a restore takes as empty); one that found the store directory marked by a restore cut short leaves it marked. One that cannot remove all it wrote logs a warning naming the store directory, which stays marked until a restore into it runs again. A restore whose store is whole but whose mark cannot be removed fails and removes nothing: the store stays, marked, until a restore into it runs again. A second restore into the store directory while one runs, and a node started on it meanwhile, refuse with `store directory <dir> is being restored by another process`.

# `defra.backup.store.restore.encrypted`: Restoring a store encrypted at rest

- **Parents:** ["defra.backup.store.restore"]

A backup of a store encrypted at rest is restored with the at-rest key provider the config names (`datastore.at_rest_encryption` and the keyring's `encryption-key`, with its previous keys), and the restored store is sealed under its current key. Restored without a key, it refuses with `store backup <n> is encrypted at rest: restore it with the node's at-rest encryption key`, and the store directory holds at most its lock file.

# `defra.backup.convert`: Moving a Go node's collections and documents here

- **Parents:** ["defra.backup.car"]

A Go node's collections and documents move to defradb.rs by converting its stopped store into a block backup, not by replication and not by Go's JSON backup. `tools/go-convert`'s `defradb-convert <go-root> -o <file.car> [--include-keys]` opens the node's store read-only, with its at-rest encryption key from `keys/encryption-key` read through Go's own keyring and the keyring password in `DEFRA_KEYRING_SECRET` as the Go node reads it, and writes a backup `defradb backup verify` accepts and `defradb client backup import` restores. A backup path inside the node's root, directly or through a symlinked directory, is refused before anything is written: the conversion never changes the source store it reads.

The conversion writes every collection's definition, every version of it, and each version's state record: the active version, its indexes, its encrypted indexes, whether the collection is branchable, the policy it is under, and for a version with relations the collection set it belongs to and every relation field, both sides, with the shape of each field no definition block carries. The document access-control policies the node's local document ACP store holds follow the version records (`defra.backup.convert.go.policy`). Each migration a version was given is written as a lens state record with the modules it runs and their wasm blocks, so a read through the migration still migrates after the restore. Then it writes every document with its whole history (`defra.backup.convert.go.documents`), each `@branchable` collection's own history, and last every relationship on an object it holds (`defra.backup.convert.go.relationships`).

A store holding no collection is refused with `the store holds no collection: is it a DefraDB node's data directory?`, and a store whose value log still needs replaying, because the Go node was not stopped cleanly, with a message saying to start it once with `defradb start` and stop it cleanly before converting. A store holding a migration placeholder is refused by name, since Go mints a version it holds no definition of. A collection in a relation set converts: its version's record carries the set and every relation field, both sides with the shape of each field no definition block carries, so a set member restored from it is the member it was and answers from both sides of its relations (`defra.backup.car.import.relations`, #4214).

Six more shapes of collection are refused the same way, by name, because the backup would restore less than the Go node served. A view whose query carries a lens transform, naming the view: the Rust node registers a view's transform only from a lens state record, which the conversion writes for a version migration and not for a view's query, so the restored view would answer every query with a transform it does not hold. A materialized view, naming the view: the definition block a view is does not carry whether it is materialized, so the import would restore a live view that shows a source write without a refresh. A collection that generates embedding vectors automatically, naming the collection and the fields: Go keeps that configuration out of the definition block and the backup format has no record for it, so the restored collection would generate none from the text it is configured to embed. A collection with a field default, naming the collection and the fields: Go stores defaults only in the collection version, not in a field's definition block, so a restore would lose them. A collection with an array size constraint, naming the collection and the fields: Go stores the constraint only in the collection version, so a restore would not enforce it. A GraphQL interface collection, naming it: Go marks it embedded-only, and no definition block carries that bit, so a restore would serve it as a directly queryable collection.

The same store converts to the same bytes: the backup is stamped with the `--created` time the converter is given, so a conversion of one store twice, on any machine, is one file. Without it the stamp is the time of the conversion, and the file differs between runs.

What is not carried, and what the operator does on the Rust node instead:

- short IDs, sequences, index entries, index epochs and action records: the Rust node allocates its own and rebuilds every index from the restored documents (`defra.backup.convert.go.unique`);
- searchable-encryption indexes: the Rust node re-creates them, since the tags they keep are the Go node's own;
- node access control (NAC): the operator re-grants it;
- a document access-control relationship on an object the backup does not hold: the Rust exporter writes none either;
- the node's keys and identity.

# `defra.backup.convert.go.definitions`: A converted backup holds each collection's definitions

- **Parents:** ["defra.backup.convert"]

The backup a Go store converts to holds each collection's definition blocks, every version of them, in the order an import needs: each block after the blocks it links. Each version's state record follows, saying whether the version is active, its indexes with their names, uniqueness, fields, kinds and configurations, its encrypted-index fields, whether the collection is branchable, the collection set a circular schema makes, and for a version with relations every relation field, both sides, with the shape of each field no definition block carries and the order the version keeps its fields in. Every block's CID is the Go node's own, so an imported version's ID is the Go node's version ID.

# `defra.backup.convert.go.indexes`: A converted backup's indexes are the Go node's

- **Parents:** ["defra.backup.convert"]

An ordered index arrives with its name, uniqueness and fields, and its kind's configuration (`{"Unique": <bool>}`), never the Go node's local index number; a vector index arrives with the Go node's kind configuration. An import builds every one on the restored node, so a converted collection refuses a duplicate value through a unique index and answers a filtered query through an index as the Go node did.

# `defra.backup.convert.go.branchable`: A branchable collection stays branchable

- **Parents:** ["defra.backup.convert"]

A collection the Go node declared `@branchable` is restored as one: its version record says so, and the restored collection's history is a DAG of its own, as the Go node's was.

# `defra.backup.convert.go.policy`: A policied collection keeps its policy

- **Parents:** ["defra.backup.convert"]

A collection under a document access-control policy is restored under the same policy, with the rules the Go node applied. The conversion reads the node's local document ACP store (`local_document_acp/`), read-only, and writes a policy record for every policy it holds, after every version record, each version record naming its policy's ID and resource as the Go node's version does. A Go node keeps a policy as the definition its creator added, a Rust node keeps the policy it builds from a definition: the record's body is the policy the Rust node's `add_policy` builds from the Go definition (`owner` injected first in each resource, each permission computed as `owner` and its expression, a `defra` policy's `read` through `write`, each relation's types as its subject restriction), under the Go node's policy ID rather than one the Rust node would derive, so every collection keeps naming it.

Each refusal comes before the file's first byte, naming what it refuses. A policy the Rust node would refuse to add, by the same checks, fails with `policy <id> (the policy of collection <name>) is one the Rust node refuses: <reason>: convert a store without it`, the parenthesis only for a policy a collection is under. A policied collection whose policy the store does not hold fails with `collection <name> is under policy <id>: the node's document ACP store does not hold the policy, so its rules cannot be carried`, and one of a node with no local document ACP store (one that ran on remote ACP) with `collection <name> is under policy <id>: the node keeps no local document ACP store (local_document_acp) to read the policy from: convert a node that ran on local document ACP`. A store with no policied collection converts whether or not it has a document ACP store.

# `defra.backup.convert.go.relationships`: Every identity sees what it saw on the Go node

- **Parents:** ["defra.backup.convert"]

The conversion writes, after everything else, a relationship record for every relationship the node's local document ACP store holds on an object the backup holds under its collection's policy and resource: a document by its DocID, and a `@branchable` collection by its collection ID. A relationship on any other object is left out, as the Rust exporter leaves it out. The owner of each document is one of them, so after the restore its owner is its owner. Records are sorted by policy, resource, object, relation and subject. A subject is written as the import reads it: an actor by its DID, every actor as `*`, the actors a relation of an object names as `<resource>:<id>#<relation>`, an object as `<resource>:<id>`, the ID quoted when it holds a `#`. A document the Go node never registered (one added with no identity) has none, and stays readable by every identity, as it was.

After a restore into a node on local document ACP, every identity reads the documents and the commits the Go node let it read, and no others: the owner all its documents, an identity granted a relation the documents that relation reaches, and an identity granted nothing the documents granted to every actor and those no one registered; `_commits` of a document hidden from it answers with none.

A relationship the Rust node has no form for is refused before the file's first byte, naming its relation, its object and its policy: an archived one with `the <relation> relationship on <resource> <id> of policy <policy> is archived, which the Rust node has no form for: convert a store without it`, and one whose actor is not a DID, or whose subject names an object or relation the import could not parse, with `the <relation> relationship on <resource> <id> of policy <policy>: <reason>`.

# `defra.backup.convert.go.lens`: A migration is restored, and still migrates

- **Parents:** ["defra.backup.convert"]

A collection version the Go node gave a lens migration keeps it: the backup holds a lens state record naming the version it runs from and the one it runs to, and the modules it applies with their arguments and the blocks of their wasm. The wasm is written whole in one block, whatever Go's own store chunked it into. After an import, a document written at the source version and read at the destination version comes back through the migration, as it did on the Go node.

# `defra.backup.convert.go.encrypted_indexes`: Encrypted indexes are named, not carried

- **Parents:** ["defra.backup.convert"]

A collection with an `@encryptedIndex` field is restored with that field still marked as carrying one, so the Rust node re-creates the index. The index's contents are not carried: the tags are the Go node's own.

# `defra.backup.convert.go.chunked`: A value-size-limited store converts as any other

- **Parents:** ["defra.backup.convert"]

A Go store that split blocks into chunks (a store whose values are size-limited, each chunk under `CID ++ 0x00` and the next under the key after it) converts to the same backup as one that held each block whole: every block is read back by its CID and checked against it. A chunk sequence with a gap, or whose bytes do not hash to its CID, is refused rather than converted into a block no node could read.

# `defra.backup.convert.go.offline`: A converted backup is checked with no node

- **Parents:** ["defra.backup.convert"]

`defradb backup verify <file>` accepts a converted backup: every frame's checksum, every block against its CID, every link in the file, every signature, and the trailer's counts and digest. `defradb backup inspect` names each collection the Go node held with the number of documents the backup holds for it, and `defradb client backup import` restores it into a running node, which then lists each collection at the Go node's version ID with its indexes, encrypted indexes and branchable flag.

# `defra.backup.convert.go.documents`: A converted backup holds every document with its history

- **Parents:** ["defra.backup.convert"]

The backup a Go store converts to holds every document the Go node held, in DocID order, each once under its own DocID (an alias the node registered for a document is passed over), after the collections, their state records and their lens blocks. A document is written as `defra.backup.car.format.order` writes one: its entry, then its encryption blocks, then every other block of its history (its composite and field commits, its delete commit, and the signature blocks they name), each after every block it links. The entry names the document's genesis (the composite commit with no parent), its collection and its heads, the composite heads the Go node held for it, and names its DocID only when its genesis does not. Every block is copied from the Go store byte for byte and checked against its CID, so an imported document has the Go node's DocID and `_commits` returns the Go node's commits with the Go node's CIDs, heights, field names and links, and each signature still verifies. Each `@branchable` collection's entry and its own history follow every document, each block after the blocks it links, so its `_commits` are the Go node's too.

A document the Go node deleted is carried with its delete commit and stays deleted after the import: a query passes over it and `showDeleted` returns it with `_deleted: true`. A document whose fields Go encrypted is carried with the encryption blocks its commits name, read from the store Go keeps them in, so the restored node reads its fields as the Go node did. A document of a value-size-limited store is carried as any other, each block reassembled from its chunks (`defra.backup.convert.go.chunked`). A document written at an older collection version is carried with the commits that name it, and reads through the version's migration as it did on the Go node.

A document with no head is passed over, as the Rust exporter passes one over. A document whose history reaches a block the store does not hold is refused, before the file's first byte, with `cannot convert documents whose history is not whole: <docID>, <docID>`, naming every such document (and every `@branchable` collection whose own history is not whole) in order. A document whose commits name an encryption block the store does not hold is refused, after those, with `cannot convert documents whose encryption keys are missing: <docID>, <docID>`. A document whose collection the store holds no definition of is refused, naming the document.

# `defra.backup.convert.go.keys`: Encryption keys only on request

- **Parents:** ["defra.backup.convert"]

An encrypted document's key is a block of its history, and the backup holds it in plaintext, as `defra.backup.car.export.keys` writes one. A conversion that would write one is refused, before the file's first byte, with `the backup would hold plaintext encryption keys: convert with --include-keys to allow it`, and leaves no file; with `--include-keys` the keys are written and the encrypted documents convert like any other.

# `defra.backup.convert.go.unique`: Documents that would break a unique index are refused

- **Parents:** ["defra.backup.convert"]

An import rebuilds every index from the documents it restores, so a converted store two of whose documents hold the same value of a unique index would restore a node that cannot build that index. Go holds such a store when the unique index was added over documents that already shared a value: it keeps the index, and its build over the documents it already held does not refuse the shared value. The conversion checks every unique index of each collection's active version over its live documents before the file's first byte, each document's values read as the index holds them: a scalar by its value (a time by its instant, a 32-bit float at its precision), an array by each of its distinct elements, a JSON value by each of its leaves, a JSON null among them, with the properties leading to it (an array element's position is not part of it), and a composite index by every combination of its fields' values. A nil, a missing field and an empty array are in no unique check, and neither is a deleted document, nor one with a head written at another version than the active one, whose values the restored node migrates before it indexes them and the conversion does not migrate: the import's own index build checks those. A store with a collision is refused with `the restored node could not build a unique index, because documents share its value (collection <name>, unique index <index>: documents <docID> and <docID> both hold <value>; ...)`, naming every colliding pair, one per index and value, in DocID order, and saying to make the values differ on the Go node or drop the index; it leaves no file.
