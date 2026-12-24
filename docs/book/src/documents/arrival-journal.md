# The arrival journal

The arrival journal answers a deceptively hard question: *in what order did documents
first appear on this node?* Clients that consume events (a search indexer, a projection
builder, an agent) need a durable, gap-free feed of arrivals, and ordinary key layout
cannot give it: documents arrive from local writes and P2P merges on different cores,
and "sorted by DocID" is not an arrival order.

![The arrival journal: creates append with no conflict, positions follow commit order](../diagrams/10-arrival-journal.png)

## The mechanism

Each collection has a journal, stored as a **Log** under `s/arrival/`
([`crates/database/db/src/event/arrivals.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/database/db/src/event/arrivals.rs)):

- `/arrival/{collection}/head`: the last cursor assigned, initially 0,
- `/arrival/{collection}/row/{cursor:020}`: one row per retained position, holding a DocID,
- `/arrival/{collection}/doc/{doc}`: the DocID's first cursor, even when it first arrives
  after a full truncate. A new document staged before a truncate can still commit after it.
- `/arrival/{collection}/generation/{floor}/{doc}`: the once key used when the first
  cursor was retired. The cutoff distinguishes a new arrival from its earlier one.

`/arrival-floor/{collection}` stores the last retired cursor outside the Log. A writer
reusing a DocID validates its read of this ordinary metadata key. A full truncate
publishes the cutoff after marking all documents and before purging them. If marking
fails, surviving documents keep their arrivals.

`/arrival-generation/{collection}/{doc}` is also outside the Log. It points to the
generation of a returning DocID's latest ticket. If the ticket was issued while an
earlier snapshot was being marked, it stays visible above that snapshot's cutoff.

Cleanup removes rows, not once keys. Storage grows by one key per distinct DocID,
one pointer per DocID that returns after retirement, and one more once key per
generation in which it returns. That history has no bound across repeated truncates.

A create (local or replicated) *appends* to the journal inside its own transaction, with
the document as the once key. The engine assigns positions in commit order: concurrent
appends do not conflict with one another, and a local create racing a P2P merge of the
same document keeps exactly one row. Position
keys are zero-padded to a fixed width (`{cursor:020}`, `crates/engine/storage/src/backends/
[regolith](https://sourcenetwork.github.io/regolith/)/log_layout.rs`) so they sort in position order; the layout is frozen: a store
keeps reading its journal across releases.

## Retention and cursor order

A truncate without a filter removes arrivals through the head it reads, without resetting
the cursor. A filtered truncate, delete or purge keeps the rows. For example, if a full
truncate removes cursors 1 and 2, reading after 0 returns an empty page with `next` and
`head` both 2. Re-creating the first document with the same DocID assigns cursor 3.
Reading after 0 or after 2 now returns that row, even with `limit: 1` or a `docID` filter.

A snapshot holds consecutive rows from the oldest retained cursor to `head`. A later arrival
commits at a position above `head` (positions are assigned in commit order and become
visible in sequence order), so absent a full truncate, a reader that stored its cursor
at 43 will see row 44 next, never a hole at 44 filled in later. This is an invariant, not
a hope: a missing row inside the read range is a hard error ("missing arrival row"),
never silently skipped.

## The API: `_documentArrivals`

The GraphQL system collection exposes the journal:

```graphql
{
  _documentArrivals(collection: "Users", after: 42, limit: 100) {
    head
    next
    entries { cursor docID }
  }
}
```

At the GraphQL surface an omitted `limit` defaults to 256, and a `limit` of zero or
above 1024 is rejected (as is a `docID` list longer than 1024); the lower-level database
read clamps its page to the 1024 ceiling. The result carries `head`,
the next cursor, and ACP-filtered entries (each entry's document is checked before it is
returned). The client consumes a page, processes it, stores its cursor durably, and
continues: the same discipline as a CDC log, minus a server-side session.

> **Why a log the engine assigns instead of a table the database numbers.** Two
> writers on two cores cannot number rows without a serialization point. The engine's
> commit-ordered append *is* the serialization point, but it costs nothing extra: the
> position is assigned in the same ordered step of the commit that makes the document
> visible, so the journal order and the visibility order are the same order, by
> construction. The once key gives exactly-one-row-per-document without a unique index,
> and retained positions become visible in sequence order.
