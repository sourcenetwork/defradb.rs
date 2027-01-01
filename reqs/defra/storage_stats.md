# `defra.storage_stats.live` Live storage statistics

`GET /api/v1/storage/stats` returns a logical byte-count report of the running
node, read from one read-only snapshot. The report includes collection, field,
index, and store aggregates without document values. It works with in-memory
and on-disk nodes. When node access control is enabled, callers without
`read-document` receive HTTP 401 with
`not authorized to perform operation. Permission: read-document`.

The report reads committed state only: a request naming a transaction in
`x-defradb-tx` fails with HTTP 400 and
`storage statistics do not run in a transaction`.

`defradb client storage stats` prints the report as JSON using the configured
server URL, client identity and transaction. Its `--versions` flag sends
`versions=true`, which includes document and version counts. Omission or
`versions=false` leaves those counts null. A value other than `true` or `false`
fails with HTTP 400 and `versions must be true or false`.

# `defra.storage_stats.vector_pending`: Storage statistics count a DiskANN index's pending backlog

- **Parents:** ["defra.storage_stats.live"]
- **Scenarios:** ["vector_merge::a_backlog_over_the_merge_budget_drains_in_rounds", "node::storage_stats::storage_stats_counts_a_diskann_indexs_pending_vectors"]

The entries of a DiskANN index's pending log, the vectors written since its last merge that its graph does not hold yet, are attributed to the collection that owns the index. Its `datastore_by_kind` has a `vector_pending` entry whose `keys` is the number of pending entries across the collection's DiskANN indexes and whose `key_bytes` and `value_bytes` are their size. The entry is absent when nothing is pending. The log's head counter counts as `indexes`, and no pending-log key is left in `unattributed_datastore`. A merge lowers the count by the entries it truncated: the entries of the vectors it linked, up to the last it read, and those of vectors deleted while pending. A linked vector's later entries stay and are counted until a merge links it again.

# `defra.storage_stats.view_output`: Storage statistics count a stored view's output as the view's

- **Parents:** ["defra.storage_stats.live"]
- **Scenarios:** ["view::generation::cleanup::refreshes_leave_one_generation_of_rows"]

The keys a stored view serves its items from, its position keys as well as its rows, are attributed to the view's collection and counted under its `datastore_by_kind` `indexes`, one key per item of every generation the node still holds, and none is left in `unattributed_datastore`. A view `Output` over `Source { value }` with three source documents shows `indexes` `keys` `3` once its build completes; after a refresh it shows `3` again once the sweep removes the generation the refresh replaced (`defra.view.gc.replaced_output`), and `4` once a fourth source document is written and the view refreshed. A position key naming a collection the node does not hold stays in `unattributed_datastore`.
