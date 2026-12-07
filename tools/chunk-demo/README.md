# Folio and the Chunk Library

A reading app on live DefraDB nodes, and an explorer of the `@chunk` feature
under it. A small local server starts `defradb` processes, proxies the UI's
calls to them, parses uploaded books and embeds questions with Ollama. It is a
demo, not product code, and not a workspace member.

## Folio (http://127.0.0.1:7700/)

- **Shelf**: your books with generated covers, reading progress and how many
  passages still wait for their vector. Add books by dropping `.txt`, `.md`,
  `.html` or `.epub` files, or pick a classic from Project Gutenberg.
- **Reader**: one page or a two-page spread, turned with the arrow keys, a
  click on the page edge or a swipe. Contents, page size and theme (light,
  sepia, dark). The app server cuts the book into pages from its `body`; the
  position is a character offset, saved in the `Reading` collection.
- **Highlights**: select text to keep a highlight with a colour and a note, in
  the `Highlight` collection. "Find similar" asks the library about it.
- **Ask**: a question in plain words returns the passages closest to it across
  the library (a `SIMILARITY` search over `Book__body_chunk`), and opens the
  book at the passage. Three modes: by meaning, by the words typed (a `_ilike`
  match ranked by BM25 in the app, which needs no model), or both merged by
  reciprocal rank fusion; every passage names the mode that found it and its
  score.
- **Devices**: every node the app starts replicates `Book`, `Reading` and
  `Highlight` with the others, so progress and highlights follow the reader. A
  **shelf device** is the exception: it holds one shelf and nothing else.

### One shelf on one device

Add a shelf device on
[Your devices](http://127.0.0.1:7700/#/devices), then open a shelf and pick
**Send this shelf**. That shelf's books, their chunks, their highlights, the
reading positions and the covers travel to that device, and nothing else does;
the library keeps every book. A shelf device does not join the blanket links, so
nothing arrives until a shelf is sent to it.

The filter is one `shareKey` per book, minted when the book is written and
`@immutable` so a replicator may name it. A shelf is the set of its books' keys,
and sending a shelf again replaces that device's replicator, since a replicator's
filters are fixed when it is created.

Both ways a shelf can change after a sync behave as follows, and this is what the
app does rather than what one might hope:

- **A book added to the shelf after the sync waits for the next send.** It does
  not reach the device on its own; send the shelf again and it appears, along
  with the earlier books, which are not duplicated.
- **A book taken off the shelf is deleted from the device on the next send.** The
  replicator cannot retract it, so the send deletes it there, which takes its
  chunks and reading data with it. The library is untouched: the book, its
  chunks and the shelf entry all stay on this side.

A book added before this demo tracked shelves has no key, and an immutable field
cannot be filled in later, so no shelf can carry it. The send names how many such
books it left behind instead of failing, and the device's card lists them.

The card for a shelf device reads what that device actually holds, not what was
sent to it, so a leftover is visible rather than assumed away.

## The explorer (http://127.0.0.1:7700/explorer.html)

- **Library**: the books on the selected node, with size, words, chapters,
  commits, the number of documents in `Book__body_chunk` and how many have their
  vector already. Add a book from a
  Gutenberg list or paste your own text.
- **Book**: the text by chapter, colored by chunk. Click text to light its
  chunk, or a chunk to find its text. The inspector shows the real chunk
  document and its vector. Edit a paragraph: the app reads the chunk collection
  before and after the update and shows what was kept, deleted and created.
  The history draws the book's `_commits`.
- **Collections**: the `Book` and `Book__body_chunk` tables, paged, with the
  GraphQL each one sends.
- **Search**: rank books by their best chunk, or list the top passages, with the
  query, the real `@explain(type: execute)` output and a pipeline drawn from its
  numbers.
- **Nodes**: up to four nodes side by side editing one `Article`, replicating
  over pinc. Save, disconnect and connect, add a node, or edit on two nodes at
  once, and watch them converge on the same text, head and chunk IDs.
- **Storage**: what db0 holds on disk. A snapshot copies db0's files and reads
  the copy offline with `defradb storage stats --versions`, so the node keeps
  running. It shows the four stores by size, each collection's bytes (documents,
  versions, indexes, blocks) with a per-field table, and what one chunk costs and
  how much of that is the embedding. It needs db0 on disk, not
  `CHUNK_DEMO_MEMORY=1`.

The database stores no chunk order or position. The app places each chunk by
matching its `text` in the body, and reads chapters from the `# ` headings.

## Run it

Prerequisites:

- Node 24 or newer (it runs the TypeScript directly), or bun.
- A `defradb` binary: `cargo build -p cli --profile release-fast`. The server
  looks for `target/release-fast/defradb` in this repository; set `DEFRADB_BIN`
  to use another.
- Ollama with an embedding model, for meaning search: `ollama serve` and
  `ollama pull nomic-embed-text`. Without it the app still runs, the schema has
  no `@embedding`, the Ask page says why for meaning and blended search, and
  word search still works.

```bash
DEFRADB_BIN=/path/to/defradb node tools/chunk-demo/server.ts
```

Then open http://127.0.0.1:7700. Stop it with Ctrl-C; that stops every node it
started. db0 keeps its data in `.cache/data/db0`, so books survive a restart; nodes added later live in memory. To start fresh, move `.cache/data` away. A changed `CHUNK_DEMO_MAX_CHARS` or model needs a fresh start, since db0 keeps the schema it was made with.

Settings, all optional:

| Variable | Default | |
|---|---|---|
| `DEFRADB_BIN` | `target/release-fast/defradb` | the node binary |
| `CHUNK_DEMO_PORT` | `7700` | the demo server's port |
| `CHUNK_DEMO_HOST` | `127.0.0.1` | `0.0.0.0` puts Folio on the Wi-Fi, with a token |
| `CHUNK_DEMO_MAX_CHARS` | `1200` | `@chunk(maxChars)` for `Book` |
| `OLLAMA_URL` | `http://localhost:11434` | |
| `CHUNK_DEMO_MODEL` | `nomic-embed-text` | the embedding model |
| `CHUNK_DEMO_DATA` | `.cache/data` | where db0 keeps its data |
| `CHUNK_DEMO_MEMORY` | unset | `1` keeps db0 in memory too |

Gutenberg downloads are cached in `tools/chunk-demo/.cache/`.

### On a phone

`CHUNK_DEMO_HOST=0.0.0.0 node tools/chunk-demo/server.ts` binds every
interface. The terminal then prints each LAN address with a token in it, and the
code for the first, which the home page also shows as "Open on your phone".
Opening that link once leaves a cookie, so the next visit is the bare address.
A request without the token gets a page that asks for it. The token is made
fresh on each start, and the DefraDB nodes stay on `127.0.0.1` either way.

## Sanity tests

```bash
cd tools/chunk-demo && node --test test/*.test.ts
```

They start the server with one node, add a small book, check its chunk count,
edit it, and search for it when Ollama is up.
