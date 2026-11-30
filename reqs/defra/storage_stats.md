# `defra.storage_stats.live` Live storage statistics

`GET /api/v1/storage/stats` returns the same logical byte-count report as offline
`defradb storage stats`, using one read-only snapshot of the running node. The
report includes collection, field, index, and store aggregates without document
values. It works with in-memory and on-disk nodes. When node access control is
enabled, callers without `read-document` receive HTTP 401 with
`not authorized to perform operation. Permission: read-document`.

`defradb client storage stats` prints the report as JSON using the configured
server URL and client identity. Its `--versions` flag sends `versions=true`,
which includes document and version counts. Omission or `versions=false` leaves
those counts null. A value other than `true` or `false` fails with HTTP 400 and
`versions must be true or false`. A scan failure returns HTTP 500 and
`storage statistics scan failed`.
