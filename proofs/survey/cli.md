# Survey: `crates/entry-points/cli/`

## Purpose
The `defra` binary's library half: clap-based command parsing (`crates/entry-points/cli/src/cli.rs`,
`commands/`), config loading (`config/`), logging, and a set of `*_adapter` /
`*_syncer` / `*_pusher` modules. The adapters implement traits defined in other
crates (`p2p`, `acp`, `db`, `db_merge`) by delegating to the real logic there.
This is the composition root that wires concrete DB/blockstore/transport types
into the node at `start` time and forwards client commands over HTTP.

## State machines
`CliSdlPublish` models two commands competing for the same output path.
Only one ordinary creator can claim a missing file. If the file already
exists, neither may replace it without `--overwrite`.

The transport adapters delegate their protocol decisions:
- `transport_version_syncer.rs` — recursive CID ancestry
  walk (`VecDeque` + `HashSet`), but the merge decision lives in
  `db::merge::DbMergeHandler`; this is the same walk B3 abstracts from
  `dag_fetcher.rs`.
- `transport_doc_pusher.rs` — one-line delegation to
  `db::merge::push_existing_docs`.
- Document ACP for the HTTP server is no longer in this crate: `defradb start` hands HTTP one `crates/database/db/src/client/db_client.rs` `DbClient`; its NAC adapter is `crates/surfaces/http/src/nac_adapter.rs`.

## Candidates
The registry lists `cli` as the sole crate for these families:

| name | kind | property | already-modeled | priority |
|------|------|----------|-----------------|----------|
| Client endpoint | validation | Accept only HTTP and HTTPS endpoints for identity-bearing requests. | `ClientEndpoint.tla`, `ClientEndpoint.lean` | modeled |
| CLI root directory | path resolution | Use the selected config and resolve relative datastore and keyring paths once. Absolute paths stay unchanged. | `CliRootdir.tla`, `CliRootdir.lean` | modeled |
| Go config layout | key translation | Map Go keys to Rust keys without overwriting explicit Rust settings. | `GoConfigLayout.lean` | modeled |
| Legacy network config | migration | Preserve peer restrictions and binds. Check the effective value after applying command-line flags. | `LegacyNetConfig.tla`, `LegacyNetConfig.lean` | modeled |
| Legacy Rust network config | key cleanup | Remove retired and migrated keys before strict parsing. Keep unrelated keys so the parser still checks them. | `LegacyRustNetConfig.tla`, `LegacyRustNetConfig.lean` | modeled |
| SDL publication | file creation | Preserve an existing file and refuse the losing creator unless replacement was requested. | `CliSdlPublish.tla`, `CliSdlPublish.lean` | modeled |

The two behaviors a reviewer might flag are not owned here:
- version-sync ancestry walk → covered by **B3 filtered-replication** (`Converge`,
  `INV_DagComplete`) which abstracts `db_merge`/`dag_fetcher.rs`.
- doc-push replication → covered by the **replicator-lifecycle** slice
  (`Replicator_DESIGN.md`), abstracting `push_existing_docs`.

## Verdict
**The CLI owns endpoint validation, configuration, root resolution and SDL publication.**
Config loading gives explicit Rust settings precedence over Go keys and
migrates legacy network restrictions before removing the old keys.
It anchors the root so commands can use a datastore or keyring path without
prefixing it twice. The path model covers path components, not filesystem
aliases or symlink traversal. `validate_endpoint` checks the scheme.
`SdlGenerateArgs::write_output` claims the destination at creation time
rather than trusting a prior check that the file was missing.

The remaining command parsing and adapter wiring are glue. Protocol logic (DAG sync,
replication, ACP gating, merge convergence) lives in `db_merge` / `p2p` / `acp`
and is already modeled or surveyed under those crates. Integration tests
(the testo `net` and `acp` suites, the legacy `basic` module) cover the command surface.
