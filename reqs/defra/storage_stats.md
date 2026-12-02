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
