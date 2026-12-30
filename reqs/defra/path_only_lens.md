# `defra.lens`: Content-addressed lens execution

- **Parents:** ["defra"]

# `defra.lens.nan_canonical`: Lens float results have one NaN representation

- **Parents:** ["defra.lens"]
- **Scenarios:** ["collection_version::nan_canonical::arithmetic_nan_bits_are_canonical_through_a_registered_lens", "collection_version::nan_canonical::arithmetic_nan_bits_are_canonical_through_an_inverse_migration"]

Every lens engine canonicalizes NaN results produced by WASM floating-point
arithmetic in transforms and inverse transforms. A module that reinterprets
those results into integer bits observes a positive quiet NaN with zero payload.
This does not promise deterministic results for other operations, including
relaxed SIMD, or canonicalize NaN constants that undergo no arithmetic.

# `defra.lens.atomic_registration`: Listing and execution observe one Wasm registration

- **Parents:** ["defra.lens"]
- **Scenarios:** ["wasm::tests::removal_observes_a_whole_registration", "wasm::tests::a_lens_removed_during_a_call_lives_until_the_call_ends"]
- **Scope:** "The native tests in crates/foundation/lens/src/wasm/tests.rs remove a registration during publication or while a call holds its pipeline. Testo cannot stop a Wasmtime store at either boundary."

After registration and removal finish, the transform is either absent from both listing and lookup, or its listed modules match its executable pipeline. This holds for derived and explicit IDs. Removing the ID prevents new calls from using the removed registration without interrupting calls that already acquired it.

# `defra.lens.prepared_path_bytes`: Path-only lenses execute their prepared bytes

- **Parents:** ["defra.lens"]
- **Scenarios:** ["collection_version::prepared_path_lens::prepared_bytes_survive_replacement_deletion_and_restart", "collection_version::prepared_path_lens::transaction_commits_prepared_bytes_after_path_replacement", "collection_version::prepared_path_lens::migration_transaction_publishes_prepared_bytes"]

A lens module supplied with Path and without Module executes the bytes read
when it was prepared, including after the file is replaced or deleted and the
database reopens. Its listed and persisted configuration contains Module bytes
instead of Path, keeping module order, inverse flags and arguments. Its ID and
peer-visible blocks are unchanged from an equivalent bytes-only lens.
An explicit migration transaction publishes the prepared bytes even if the
file changes between configuring the migration and committing the transaction.
The DAG retains the original bytes; the JSON configuration and each listing
also carry `4 × ceil(N/3)` base64 bytes for an N-byte module, plus JSON overhead.

# `defra.lens.legacy_path_bytes`: Older path-only records recover from their DAG

- **Parents:** ["defra.lens"]
- **Scenarios:** ["collection_version::prepared_path_lens::legacy_path_recovers_stored_bytes_without_the_file", "collection_version::prepared_path_lens::legacy_missing_blocks_refuses_mutable_path_fallback"]

On reopen, an older path-only configuration resolves its bytes from its stored
lens DAG, never the filesystem. Missing, corrupt or mismatched blocks prevent opening
with `cannot recover path-only lens <ID> from stored blocks: <reason>; restore the lens blocks and configuration from a backup or peer`.
Storage read errors propagate without backup or peer restoration advice.
The stored configuration is not rewritten during this read. Modules already
containing Module, including modules also specifying Path, retain their existing
configuration and path-first precedence.

Go parity: the compatibility baseline selected by defra-version uses
host-go/store/block.go to write bytes obtained from Path into the lens DAG;
LoadLensModel reconstructs Path as a data URI from those bytes. Reload uses
that reconstructed config, not the original file. Rust retains its established
Module representation instead of introducing data URIs. Path-only listings
therefore return bytes; IDs, inverse flags, arguments and execution match the
stored DAG. Modules specifying both Path and Module retain their submitted
configuration and path-first execution semantics; the prepared-byte guarantee
applies only to path-only modules. A dual-source module can still execute a
changed file under the same ID after reopen.
Go's store.add passes the submitted config to repository.Add after writing the
DAG. Rust deliberately strengthens this initial registration boundary too,
instead of reproducing a mutable-path race before the first reload.
