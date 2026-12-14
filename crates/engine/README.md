# Engine

The machinery the database runs on: query planning and execution, access
control, and storage over regolith. A crate here is a complete subsystem that
the database composes.

| Crate | What |
|-------|------|
| [query](query) | Query engine (GraphQL, BM25) |
| [acp](acp) | Access Control Policy |
| [datastore](datastore) | Data persistence abstractions |
| [blockstore](blockstore) | IPLD block storage |
| [storage](storage) | Storage layer over regolith, the one engine |
