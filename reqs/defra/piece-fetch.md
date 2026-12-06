# `defra.piece.fetch`: Fetching a file's pieces from several peers at once

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

One piece in flight at a time pays a full round trip per piece, so throughput follows latency rather than the link. The node keeps several piece fetches in flight across the peers that hold parts of the value, and a read that moves on drops the fetches it no longer needs.

# `defra.piece.fetch.in_flight`: Several piece fetches run at once across peers

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A read of a value spread over several peers keeps more than one piece fetch in flight at a time, and its throughput grows with the number of pieces in flight. A node reading a value of 16 pieces from four peers that each answer in 50 ms fetches with four requests in flight and finishes in about four round trips, not sixteen, and its throughput is above one piece per round trip.

# `defra.piece.fetch.holders`: The node records which peer holds which piece

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A fetched piece is recorded against the peer it came from, and a later fetch for that piece asks a peer that is known to hold it. After one fetch through peer `B`, a request for a piece the node no longer holds is sent to `B` first, and a peer known not to hold a piece is not asked for it.

# `defra.piece.fetch.cancel`: A seek drops the fetches it no longer needs

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A read that seeks to another position drops the piece fetches for the position it left, and those fetches stop holding their slots. A player that reads at offset 0 and seeks to the last piece asks for the pieces at the new position, and the fetches for offset 0 stop arriving and leave the in-flight count.

# `defra.piece.fetch.verify`: A piece is verified before it is stored

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A piece whose bytes do not hash to the name it was asked for is refused with `piece bytes do not hash to the piece name. Name: <name>`, and none of its bytes are stored. The read then fails treating that peer as having sent nothing, and the local store holds no value under that name.

# `defra.piece.fetch.liar`: A peer that sends bad bytes is dropped

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

After a peer sends a piece that fails its hash, the node stops asking that peer for pieces, and the pieces it sent that did verify stay. The read goes on with the other holders and returns its range, and a later read of the same value asks that peer for nothing.

# `defra.piece.fetch.resume`: A resumed fetch asks only for what is missing

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A fetch that stopped part way, and is asked again, requests only the pieces it does not already hold, so verified pieces are not fetched twice: a read of a 16-piece value that stopped after 10 pieces asks a peer for the 6 it lacks.

# `defra.piece.fetch.partial`: A peer holding part of a value fetches only the rest

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A node that holds some of a value's pieces fetches the missing ones and reads the value complete. A node holding the value's list and half its pieces reads the whole value once the other half arrives, and it never asks a peer for a piece it already holds.

# `defra.piece.fetch.retry`: A retry goes to another holder

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A piece fetch that fails at one peer is retried at another peer that holds the piece, not at the one that failed: a piece peer `A` does not answer for is asked of peer `B`, and the read returns its bytes.

# `defra.piece.fetch.slow`: One slow peer does not hold the others back

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

While one peer answers slowly, the pieces the other peers hold keep arriving, so the read is not held to the slowest peer's rate: with four peers, one answering a piece in 5 s and the others in 50 ms, the fast peers' pieces arrive while the slow one is still in flight.

# `defra.piece.fetch.unpaced`: Piece transfer is not paced per document

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

Piece transfer does not go through the per-document replication pacing that limits a document's pushes, so a value's pieces are not queued behind it. A node that is pushing a large document slowly still serves a value's pieces at its link's rate, and a peer that holds the pace-limited document is not made slow at fetching pieces.
