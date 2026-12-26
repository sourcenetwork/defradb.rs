# DefraDB.rs

Rust implementation of [DefraDB](https://github.com/sourcenetwork/defradb) — a peer-to-peer document database with content-addressed CRDTs, access control, and GraphQL.

Targets embedded, edge, browser (WASM), and server deployments, with Go DefraDB's CLI, HTTP API and GraphQL behaviour.

Storage is [Regolith](https://github.com/sourcenetwork/regolith), an ACID,
pure-Rust embedded LSM-tree engine built for edge systems. It is the only
backend, and the same engine runs on a server, on an embedded device, and in a
browser tab: no C toolchain, no linker surprises, and nothing to select between.
Reads and scans stream rather than materialize, so memory is bounded by the page
being held and not by the size of the data.

## Status

Compatible with Go DefraDB v1.0.0-rc1. Full feature parity across CLI, HTTP API and GraphQL query engine. P2P replication runs on [pinc](https://github.com/sourcenetwork/pinc), which Go nodes do not speak.

## Features

- **GraphQL query engine** — queries, mutations, subscriptions, aggregates, explain - full coverage of the defradb test suite
- **P2P replication** — over [pinc](https://github.com/sourcenetwork/pinc) (encrypted, over UDP): blocks move on direct peer sessions; update announcements and KMS key exchange go through hubs (`defradb hub`) or directly between connected peers when no hubs are configured. A hub admits only the nodes it lists with `--member <peer-id>`; `--open` admits every node, as hubs did before members existed. `--diagnostics` serves a hub's counters, such as the peers it refused, at `GET /api/v1/hub/stats` (loopback by default)
- **Access control** — local Zanzibar engine, and remote via [`vera.rs`](https://github.com/sourcenetwork/vera.rs) (Commonware)
- **Full-text search** — (rust only) BM25 ranking with language-aware tokenization
- **Schema migration** — non-destructive evolution via WASM transforms (Lens)
- **Searchable encryption** — encrypted indexes with ACP integration
- **[Regolith](https://github.com/sourcenetwork/regolith) storage engine**: one ACID, pure-Rust LSM-tree store on every target, on disk or in memory
- **Postgres compatibility** — connect with `psql` or any Postgres client/ORM (experimental!)
- **WASM client** — full database client compiled to WebAssembly for browsers
- **FFI bindings** — C-compatible static library for embedding in Go and other languages
- **Docker** — multi-arch images at `ghcr.io/sourcenetwork/defradb-rs`

The browser ships English BM25 stemming and stop words. It accepts the
`@fulltext` default and any name that native builds resolve to English, such
as `en`. Existing non-English indexes do not block ordinary browser reads
or writes, but their postings are neither searchable nor maintained there.
Drop and recreate an index with English to search it in a browser, or rebuild
it on a native build to use its original analyzer.

## Building

Install [`just`](https://github.com/casey/just), then let it install everything else:

```bash
cargo install just    # one time, if you already have a Rust toolchain
just setup            # Rust, protoc, Go, a JDK, Lean/lake, the TLC jar, wasm tooling
```

Without Rust yet, install a prebuilt `just` first, since `just setup` is what
installs the toolchain:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://just.systems/install.sh \
  | bash -s -- --to ~/.local/bin      # or grab a binary from the just releases page
```

`just setup` needs no root and no package manager: every tool is fetched from its
official release into a git-ignored `.tooling/` inside the repo and put on `PATH`.
It is written for Linux and macOS on x86_64 and arm64, and is currently verified
on Linux x86_64. Downloads are pinned by version and checked against a SHA-256
before use. The host needs `bash`, `curl`, `tar`, `unzip` and `git`.

`just doctor` reports what resolved and what is missing.

### Nix

`just setup` cannot work on NixOS: the archives it downloads are prebuilt and
dynamically linked against a loader that does not exist there. Use the flake
instead, which provides the toolchain and every native build dependency
(`protoc`, `cmake`, `pkg-config`, OpenSSL, D-Bus):

```bash
nix develop                      # or `direnv allow`, via the tracked .envrc
cargo test -p cli
```

The toolchain comes from [fenix](https://github.com/nix-community/fenix)
rather than nixpkgs, which trails the `rust-version` in `Cargo.toml`.
The shell deliberately omits tooling that is version-matched elsewhere.
`just setup-cargo-tools` (`wasm-bindgen-cli` pinned to `Cargo.lock`,
`wasm-pack`, `cargo-nextest`), `just setup-go` and `just setup-tla` work
inside the shell: they build from source or unpack static binaries.
`just setup-jdk` and `just setup-lean` do not, because Temurin and elan ship
dynamically linked binaries that NixOS cannot load. Take those two from
nixpkgs instead, or enable `nix-ld`:

```bash
nix shell nixpkgs#temurin-bin nixpkgs#elan   # java for TLC, lake for Lean
```

`just setup` includes browser setup. On macOS, missing Firefox produces a
warning rather than blocking setup; install it in `/Applications` or
`~/Applications` before running `just test-wasm`.
Browsers already on `PATH` are also recognized. Run `just setup-browser` to
retry browser setup separately.

```bash
just build             # Build all crates
just build-release     # Release binary
just test              # Unit tests
just lint              # Lint (every lint and feature check CI runs)
just check-node-graph  # Feature-graph contracts for defra-node
just fmt               # Format
just gate              # fmt + lint + docs + tests, before asking for a review
just ci                # Reproduce the CI pipeline locally
```

### FFI release variants

Every release ships FFI families that differ in what they carry: **full**
(`defra-ffi_*`), with P2P over pinc, Lens migrations and Vera document ACP;
and **lean** (`defra-ffi-lean_*`), with P2P over pinc and neither Lens
migrations nor Vera. All of them
expose the same `defra.h`
and the same mobile JSON schema, so the choice is a size tradeoff and not an API
one: configuring a capability the build does not carry fails with an explicit
error naming the missing feature. The per-release capability matrix is in the
release notes on the
[releases page](https://github.com/sourcenetwork/defradb.rs/releases).

## Configuration

The CLI exposes GraphQL query guardrails on `defradb start`:

| Flag | Default | Description |
| --- | ---: | --- |
| `--query-max-depth` | `20` | Max GraphQL selection nesting depth (`0` = unlimited). |
| `--query-max-width` | `100` | Max fields at any GraphQL selection level (`0` = unlimited). |
| `--query-max-filter-depth` | `50` | Max recursive filter nesting depth (`0` = unlimited). |
| `--query-max-fragment-nesting` | `32` | Max fragments one spread chain nests, from 1 to what a query thread's stack holds (checked at startup; 85 on a debug build, 341 on release, with the default 2 MiB stack). Env `DEFRA_QUERY_MAX_FRAGMENT_NESTING`. |
| `--query-max-join-rows` | `1000000` | Max target documents one general join (`_join`) indexes before its query is refused (`0` = unlimited). Env `DEFRA_QUERY_MAX_JOIN_ROWS`. |

### YubiKey service identities

Build with `cargo build -p cli --features yubikey`. The backend uses PC/SC on
macOS, Linux, and Windows. On Linux, install the PC/SC development libraries
and run the PC/SC service. Use a YubiKey with PIV enabled and firmware 5.3 or
newer. Set `DEFRA_YUBIKEY_SERIAL` to the decimal serial number of the device.
The feature disables trace records from the `log` facade to keep PIV PIN
bytes out of diagnostics.

Set `DEFRA_YUBIKEY_MANAGEMENT_KEY` to the configured PIV management key in hex
for provisioning. Provision one slot at a time with exclusive administrative
use of the card. Slot names are `9a` and `9c`. The CLI creates P-256 keys with
PIN verification for every signature and no touch requirement, suitable for
unattended clients. Importing, exporting, and deleting private keys through
DefraDB are unavailable. Manage slot deletion with YubiKey tooling.

```sh
defradb identity new --keyring-backend yubikey --name 9c
defradb identity export --keyring-backend yubikey --name 9c --output json
```

Grant access to the exported P-256 DID and set `DEFRA_YUBIKEY_PIN` before
running the query. The client sends an ES256 bearer token signed by the card.

```sh
defradb client query --keyring-backend yubikey --identity-name 9c 'query { Users { name } }'
```

For an external client, `defradb identity token --keyring-backend yubikey
--name 9c --audience localhost:5432` prints a token for that address.
Treat the token as a secret. Only use these tokens with Rust nodes. The Go
node rejects ES256 bearers. Vera delegations require a secp256k1 identity.

If only one PIN retry remains, signing stops. Verify the correct PIN with
your PIV management tool to restore the retry counter. At zero retries, use
the PUK to unblock the PIN. Never guess the remaining PIN or PUK.

Run clients for a card under one service account. On Unix the first client
creates `/tmp/defradb-yubikey-<serial>.lock` with mode `0600`. For several
accounts, an administrator can provision an empty root-owned regular file at
that path with read access for the participating group. Never replace or
remove the file while a client is running. Because the Unix claim lives in the
shared temporary directory, any local account can pre-create that path and
deny a claim; it can deny the card's use but cannot acquire the card. Windows
clients use the machine ProgramData known folder and require a single service
account with access to the claim file. Other PC/SC tools do not observe these
locks.

For node access control, run
`defradb start --keyring-backend yubikey --identity 9c --node-acp-enable`
to use the slot's public DID as the initial NAC owner. It uses the
file keyring configuration and `DEFRA_KEYRING_SECRET` for the node's
operational keys, including its peer key and block signer. The card signs the
owner's client tokens.

## Telemetry (OpenTelemetry)

Opt in at compile time with `--features otel`:

```bash
cargo build --release -p cli --features otel
```

Mirrors Go DefraDB's `//go:build telemetry` tag — when not compiled in, zero OTel dependencies and zero runtime cost. When compiled in, **traces** export to `http://localhost:4318` (OTLP/HTTP) by default, same endpoint as Go.

Metrics export is planned alongside the first application metric.

| Flag / env var | Effect |
| --- | --- |
| `--no-telemetry` / `DEFRA_NO_TELEMETRY=true` | Disable exporters at runtime. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Override collector URL (standard OTel env var). |
| `OTEL_EXPORTER_OTLP_HEADERS` | Add headers, e.g. for auth. |
| `OTEL_SERVICE_NAME` / `OTEL_RESOURCE_ATTRIBUTES` | Override service name / extra attributes. |
| `OTEL_TRACES_SAMPLER` | Configure sampling (default: parent-based always-on, matching Go). |

When no collector is reachable, the OTel SDK's repeated export errors are suppressed and a single actionable hint — `OpenTelemetry export failed, ensure your OTLP collector is running and reachable` — is emitted once per process. This ports Go's `otel.SetErrorHandler + sync.Once` behavior (issue #977); genuine non-connectivity OTel errors still log normally.

### Embedded usage

Library consumers (via `defra-node`) own the OTel lifecycle and hand the resulting handle to the node. The node flushes it via `Drop` or via an explicit `shutdown()` — explicit is preferred because `Drop` blocks for up to ~5 s on the SDK's trace batch-thread join.

Add `telemetry` to your `Cargo.toml`:

```toml
[dependencies]
defra-node = { version = "0.5", features = ["otel"] }
telemetry  = { version = "0.5", features = ["otlp"] }
```

```rust
use defra_node::Node;
use telemetry::TelemetryConfig;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

let (handle, tracer) = telemetry::init(
    TelemetryConfig::new("my-service", env!("CARGO_PKG_VERSION"))
)?;

// Compose the OTel bridge onto your tracing subscriber so spans flow
// to the collector. `try_init()` returns Err if a global subscriber is
// already installed — preferred over `.init()` (which panics).
tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer())
    .with(telemetry::otel_layer(tracer))
    .try_init()?;

let node = Node::builder()
    .with_telemetry(handle)
    .build()
    .await?;

// ... use the node ...

// Explicit shutdown flushes the buffered batch. Drop is a safety net,
// but blocks the calling thread on the SDK batch-thread join (~5 s);
// call shutdown() explicitly from an async-aware path when possible.
// Note that the node should not be used after shutdown — subsequent spans
// go to a no-op tracer.
node.shutdown().await;
```

If the host process already runs its own OTel stack and you don't want `telemetry::init` to clobber your globals, use `.without_global()`:

```rust
let (handle, _tracer) = telemetry::init(
    TelemetryConfig::new("my-service", "1.0.0").without_global()
)?;
// You'd compose `_tracer` into a layer of your own choosing instead of
// installing it as the process-wide global tracer.
```

## HTTP transactions

`GET /api/v0/collections` returns the full definitions of the selected versions.
Document creation returns an array of document IDs. Supply `x-defradb-tx` to bind
REST document reads, writes and ID listings to an existing transaction, including
uncommitted schemas. Committing publishes those writes; discarding removes them.
Read-only and finalized transactions reject mutations. Transaction handles belong
to the identity that opened them; other callers receive the same not-found
response as an unknown handle. Renewed tokens for the same identity retain access.

## Testing

### Integration Tests

Rust-native tests that exercise the full node via CLI + HTTP API. Primary validation method.

```bash
cargo nextest run -p integration-test                           # All areas
cargo nextest run -p integration-test --test query                # A testo area (tests/testo/)
cargo nextest run -p integration-test --test legacy -- acp::negative:: # A legacy module (tests/legacy/)
```

Areas: `basic`, `query`, `acp`, `nac`, `p2p`, `fts`, `encryption`, `identity`, `backup`, `vera`

Vera integration uses the `vera` crate and Cargo feature, and the `vera` test
suite. Select it with `--document-acp-type vera` and configure it with the
`--vera-address`, `--vera-consensus-key` and `--vera-deployment-id` flags,
their `DEFRA_VERA_*` environment variables, or the `vera_*` configuration
fields (see `crates/engine/vera/README.md`).

### Go Compatibility Tests

FFI-based tests that build the Rust implementation as a C library and run Go's integration test suite against it. Validates behavioral compatibility between implementations.

```bash
cargo install --path tools/ffi-test
ffi-test run query/simple              # Run specific package
ffi-test status                        # Show pass rates
```

See `tools/ffi-test/README.md` for full usage.

## Performance

Every push to `main` measures the suite across Linux, macOS and a browser, and
publishes the run to the dashboard:

**https://sourcenetwork.github.io/defradb.rs/**

The run documents under `runs/` are the artifact; the page is a reader over
them, so any metric can be plotted across every run ever recorded. A family the
collector did not receive is drawn as an explicit gap and never as a zero, and a
timing taken on a runner that was not quiet is marked contaminated rather than
presumed comparable.

Every pull request gets a quick check commented back onto it: a few families on
Linux, measured against that PR's own merge base on the same runner with the
same build profile. Run the whole matrix on a branch with the **Performance**
workflow's `Run workflow` button.

```bash
just perf                     # measure this machine, build the dashboard locally
just perf-serve               # then read it at http://127.0.0.1:8099/
just perf-compare a.json b.json
cargo bench -p benches --bench document_write
```

## P2P Replication

### Protected writes with Vera ACP

For a policy-protected document, inbound updates and deletes require the
**verified signer of each composite block** to hold the corresponding Vera
`update` or `delete` permission. This also applies to ancestors, batch merges,
and explicit-replicator replay. An unsigned update is rejected. The receiving
node's read access is a separate check, not permission for the sender to write.
If document registration is not yet visible, strict-mode updates wait for a
retry rather than treating the document as public.

HTTP/JWT authentication and block signing are different identities: the JWT
identifies the caller for the local mutation, but the serving node signs the
replicated blocks. To edit an existing protected document through another node,
the owner must **grant that node's DID** a relation whose policy expression
permits `update` and/or `delete`, before issuing the mutation. For example, with
a policy where `writer` grants both permissions, add a `writer` relationship
for the serving node's DID on that document. `client node-identity` reports the
DID; do not substitute its transport peer ID. Grant read access as needed for
replication, but a `reader` relationship alone cannot authorize writes.

Only grant write access to trusted nodes: it authorizes their signatures, not
just requests made by a particular user. Without the grant, a local HTTP edit
can succeed while its replication is rejected and quarantined. Granting access
later does not automatically replay a quarantined update. This inbound write
gate intentionally differs from Go's serve-side-read-only replication checks.
On Local ACP, every signed protected genesis that names an owner registers its
signer as that owner on the receiving node, and later replicated updates are
checked against the document policy. A signed genesis that states it has no
owner registers nobody and is public on a non-branchable collection. The host's
genesis read-access opt-in chooses only the initial reader; unsigned blocks of
a collection under a policy are refused. On a signing Local ACP node, an
anonymous create is therefore owned by the node's signing DID.

### Filtered replication

A replicator can carry an optional per-collection predicate so a source node only **pushes** documents whose field matches:

```bash
defradb client p2p replicator add -c MyCollection \
  --filter-field agent_did --filter-value did:key:alice <peer-id>@<ip>:<port>
```

The filter field must be a scalar, `@immutable` LWW field on the collection.

**Filtered replication is a push-path selectivity optimization, not an access-control boundary.** A peer that also subscribes to the collection (`p2p collection add`) joins the collection's gossip topic and receives every document, bypassing the filter. Use ACP and encryption for confidentiality. The `--filter-value` is matched as a JSON string, so only string-valued fields can be filtered today.

## Storage Diagnostics

Query a running node through the CLI or send `GET /api/v1/storage/stats`
(`?versions=true` to include version counts). With Node Access Control enabled,
the request requires the `read-document` permission.

```bash
defradb --url localhost:9181 client storage stats
defradb --url localhost:9181 client storage stats --versions
```

For an offline report, stop the node and point the command at its on-disk store.

```bash
defradb --rootdir /path/to/node storage stats
defradb --rootdir /path/to/node storage stats --versions
```

The command opens the store read-only and prints JSON aggregates by namespace,
collection ID, field, and block kind. Counts describe logical key/value bytes,
not compressed disk usage; document values are never printed. Unknown or
ambiguous keys are reported separately. `--versions` counts document ownership of field blocks,
using memory proportional to the number of document/field pairs.

## Store Backups

A store backup copies a running node's whole store into its backup directory,
`datastore.backup_path` in the config (`backups` under the root directory by
default; an empty `backup_path` turns store backups off, and a directory
inside the store directory is refused at start). Backups in one directory
share the files they have in common, and a store encrypted at rest stays
encrypted in its backups. A backup copies the store alone: the keyring (the
at-rest encryption key, the node identity, the searchable-encryption key) and
an embedded Vera node's `vera` and `vera-worker` directories are not in it, so
back those up separately. While a backup copies, the store's compactions wait
for it, so heavy writing during a long backup slows, and stopping the node
then waits for the copy to end. With Node Access
Control enabled, the requests need the `backup-store` permission; without it,
only a node started with `--development` serves them.

```bash
defradb --url localhost:9181 client storage backup create
defradb --url localhost:9181 client storage backup list
defradb --url localhost:9181 client storage backup purge --keep 3
```

Over HTTP they are `POST /api/v1/storage/backups`, `GET /api/v1/storage/backups`
and `POST /api/v1/storage/backups/purge` with `{"keep": 3}`.

To restore one, stop the node and restore into a store directory that does
not exist or is empty. The newest backup is restored unless `--id` names
another; a restore refuses a directory that holds anything or that a running
node holds. It writes the store in place, so a mounted volume or a link to a
directory works as the store directory, and marks the directory until the
store is whole: a node refuses to start on a store directory a restore was
cut short in, and running the restore again clears it and restores whole.

```bash
defradb --rootdir /path/to/node storage restore --into /path/to/new-data
defradb --rootdir /path/to/node storage restore --id 2 --into /path/to/new-data
```

Embedded callers can use `DB::storage_stats` on a live read snapshot. Use this
API rather than the offline command for an at-rest-encrypted store.

## Documentation

- [DefraDB (Go)](https://github.com/sourcenetwork/defradb) — concepts, architecture, specifications
- [DefraDB Docs](https://docs.source.network/defradb) — user documentation
- `AGENTS.md` — development workflow and conventions
- [Getting a change to main](AGENTS.md#getting-a-change-to-main) — CI labels, review, the merge queue and batches

## License

Apache-2.0 OR MIT
