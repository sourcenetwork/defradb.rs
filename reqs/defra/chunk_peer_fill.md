# `defra.chunk.embed.fill`: Another node fills in a chunk's missing vector

- **Parents:** ["defra.chunk.embed"]
- **Status:** proposed

A node that holds a live chunk with no vector, and that has opted in (`defra.chunk.embed.fill.opted_in`),
may ask its own model for that vector and write it as an ordinary update of the chunk. This is a
fallback for a chunk whose writer will never embed it — a writer with no model configured, a writer
that stopped, or a writer whose owed record was lost. It changes nothing about who normally embeds a
chunk: the node that wrote the chunk still owes its vector and still asks first
(`defra.chunk.embed.deferred`), and a node that has not opted in never asks for a chunk it did not
write. A fill-in is harmless when two nodes do it at once, because the two updates merge by
last-writer-wins and a node that finds a vector already written writes nothing
(`defra.chunk.embed.fill.duplicate`).

# `defra.chunk.embed.fill.discover`: A node finds the vectors its own owed log does not name

- **Parents:** ["defra.chunk.embed.fill"]

The set of chunks a node owes a vector is held in the collection's embedding log, and it is written
by the write that made the chunk. A chunk that arrived from a peer without a vector appears in that
log only if a later local write kept it (`defra.chunk.embed.deferred.kept`). A node therefore finds
fill-in candidates by reading its chunk collections rather than only that log: every live chunk of a
chunk collection with an `@embedding` whose vector field is unset or `null`, once a chunk has gone
that long without one. A chunk whose parent is not live here is not a candidate, and neither is one
this node cannot read the text of.

# `defra.chunk.embed.fill.opted_in`: Filling in another node's chunks is a setting of the node

- **Parents:** ["defra.chunk.embed.fill"]

A node asks its model for a chunk it did not write only when it was started with that behaviour
turned on. A node started without it asks the model only for the chunks it wrote or kept, as it does
today, and its embedding status counts only those. Turning the setting on never makes a node owe a
vector it did not owe: it makes the node offer to fill one in, after the wait.

# `defra.chunk.embed.fill.writer_first`: The writer's vector is asked for first

- **Parents:** ["defra.chunk.embed.fill"]

A node does not fill in a vector for a chunk it wrote itself: it owes that chunk a vector already,
and the owed work asks for it before the fill-in path is considered. For a chunk it did not write,
the node waits before asking, so that the writer — whose owed record exists and whose model is the
one the schema names — is given the chance to send the vector first. A chunk whose vector arrives
during the wait is dropped from the candidates at the next look, so the model is not asked for it.

# `defra.chunk.embed.fill.duplicate`: Two nodes that fill in one chunk leave one vector

- **Parents:** ["defra.chunk.embed.fill"]

Two nodes that hold the same chunk without a vector may both ask their models and both write an
update. Nothing is broken: each writes its vector in a transaction that reads the chunk again and
leaves alone a field that already holds one, so a node that finds a vector written in between writes
nothing and sends no update. Where both do write, the two vectors merge by last-writer-wins, as two
vectors of one text written by two writers already do
(`defra.chunk.embed.deferred.peer_order`), and every node that gets both ends with the same one. A
fill-in is never an error merely because another node did it too, and the node's embedding status is
not failed by it.

# `defra.chunk.embed.fill.access`: A filled-in vector follows the parent's access

- **Parents:** ["defra.chunk.embed.fill"]

The update that writes a filled-in vector is written by the node, with the node's own key when it
signs, as any vector update is (`defra.chunk.embed.deferred.signed`), and it is decided at the
chunk's parent, which is where a chunk's reads and its block ownership are decided. A node fills in a
vector only for a chunk whose parent it holds and whose text it can read; it never asks a model for a
protected or encrypted chunk it did not write, since it cannot show that it may read that text. A
reader who may not read the parent sees neither the chunk nor the vector that came from another node.

# `defra.chunk.embed.fill.search`: A chunk waiting to be filled in is still not found by a search

- **Parents:** ["defra.chunk.embed.fill"]

Filling in a missing vector changes nothing about a query in the meantime: a chunk without a vector
is still not found through the vector index and still scores `null` elsewhere, and fills only a short
page (`defra.chunk.passage.not_indexed`), exactly as a chunk whose writer has not embedded it does
(`defra.chunk.embed.deferred.search_meanwhile`). Once a filled-in vector lands, the same searches
find and rank the chunk without any further step.

# `defra.chunk.embed.fill.off`: A node that does not opt in asks for nothing

- **Parents:** ["defra.chunk.embed.fill"]

A node started without fill-in asks its model for no chunk it did not write, however long the chunk
has waited and whatever its own model is configured with, and the model's log shows no request for
it. Its embedding status reports `pending: 0, failing: 0` for a collection whose chunks all arrived
with their vectors, and reports only the chunks it owes for one whose chunks did not.
