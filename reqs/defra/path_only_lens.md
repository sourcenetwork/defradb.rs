# `defra.lens`: Content-addressed lens execution

- **Parents:** ["defra"]

# `defra.lens.pooling`: Sandboxed lenses reuse bounded allocator arenas

- **Parents:** ["defra.lens"]
- **Scenarios:** ["collection_version::lens_pooling::compatible_lenses_migrate_documents", "collection_version::lens_pooling::extra_memories_keep_working", "collection_version::lens_pooling::growing_tables_keep_working", "collection_version::lens_pooling::a_long_streaming_pipeline_keeps_working"]

Sandboxed, run-to-completion calls may reuse private Wasmtime pools. Each pool
belongs to exactly one compiled module, admits one instance and two async stacks,
and has a non-waiting exclusive lease. A busy pool never delays a call: the whole
pipeline selects on-demand allocation before instantiation or reading its input.
The selection never changes after execution starts, including after an error.
Streaming calls and pipelines longer than their call permit use on-demand allocation.

There are at most `min(max_concurrent_calls, 64)` private pools per logical lens
engine. Pooling requires a positive memory cap no larger than 64 MiB. A pool
reserves that cap plus a 64 KiB guard, one memory, one table with at most 20,000
elements, and two stacks. A module with an unbounded or larger table is eligible
only if it contains no table-growth instruction. Memory64, extra memories or
tables, start functions and stack switching use on-demand allocation.
The allocator's reachable call graph must prove that it cannot call a host
function, including through indirect calls. Analysis has fixed size and work
bounds; an inconclusive analysis chooses on-demand. The optimization only uses
bytes known to be the bytes compiled, never a second read of a mutable path.

Unsupported shapes, exhausted registration capacity, pool construction or
compatibility failures keep the valid on-demand registration and behavior.
The shared epoch source advances every live backend; module removal cannot
destroy a pool until its executing call releases it. No worker waits on another
call's allocator mutex, and no storage transaction coordination is added.
Supplying a source document or the end of input wakes the actual waiting source
pump, including when a long pipeline's join polls only children that were woken.
The source still holds at most one document and one terminal readiness signal.

# `defra.lens.nan_canonical`: Lens float results have one NaN representation

- **Parents:** ["defra.lens"]
- **Scenarios:** ["collection_version::nan_canonical::arithmetic_nan_bits_are_canonical_through_a_registered_lens", "collection_version::nan_canonical::arithmetic_nan_bits_are_canonical_through_an_inverse_migration"]

Every lens engine canonicalizes NaN results produced by WASM floating-point
arithmetic in transforms and inverse transforms. A module that reinterprets
those results into integer bits observes a positive quiet NaN with zero payload.
This does not promise deterministic results for other operations, including
relaxed SIMD, or canonicalize NaN constants that undergo no arithmetic.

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
