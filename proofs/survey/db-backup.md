# Survey: `crates/database/db (backup)/`

> **Now a module, not a crate.** `db-backup` was folded into `db` as `crates/database/db/src/backup/`.

## Purpose
Block backups (#3293): a backup is a framed, zstd-compressed CAR of every block a
node's documents are made of, plus state records. Public API: `export_backup` /
`export_backup_as` (`car_export`), `import_backup` / `import_backup_as`
(`car_import`, which return a `BackupUpload` the caller pushes the file into),
`Verifier` and `Inspector` (`car_check`), and `print_dump`. The JSON
export and import Go wrote are gone.

## Responsibilities
- Export: read one snapshot, refuse pruned history, write the header, definitions,
  state records, lens blocks, each document's whole history, collection blocks,
  relationships and the trailer, in restore order.
- Import: authorize (`backup/access.rs`), read the file as it arrives through
  `car::ArchiveReader`, check each block's CID and signature, restore definitions,
  policies, versions and lenses, store each document's blocks and merge its heads
  through the merge handler in file order, install relationships, and record the
  trailer CID.

## State machines
The import's `Restore` walks Header -> Prelude -> Lenses -> Body; a re-run skips
blocks already merged and a recorded backup whole.

## Models
`BackupAccess.tla` (who may export or import), `BackupSnapshot.tla`,
`BackupRestoreOrder.tla`, `BackupRestoreResume.tla`, `BackupIncremental.tla`,
`BackupCreatedMarks.tla`, `BackupMetadataRestore.tla`,
`CarSection.lean`, `BackupFrames.lean`, `BackupRecordKind.lean` and
`BackupVersionState.lean`, `Cid/SignedGenesis.lean`
(`restore_keeps_the_creators_id`); registry entries in
`proofs/src/registry/car_block_backup.rs` and `backup_access.rs`.
