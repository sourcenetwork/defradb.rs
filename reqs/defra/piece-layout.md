# `defra.piece.layout`: How a piece is laid out in the store

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

A piece can be bigger than one stored value may be, so it is laid out by a rule the format fixes, the same for every node and every release: a piece no longer than 196608 bytes (192 KiB) is stored whole under its piece key, and a longer one is stored as a header under that key and as 196608-byte parts under the piece's part keys, the last part shorter. The length this test reads is the piece's own length in stored bytes, never its plain length: an encrypted value's pieces are cut and named over the stored bytes (`defra.piece.access.encrypted`), so a piece is one thing to lay out whatever field it belongs to. The part size is a constant of the format rather than a node setting, so the bytes under a piece key are a function of the piece alone and a piece one node wrote reads on another. Layout never reaches a value's `{hash, size}` or its piece-list root. A value is read by range at `GET /api/v0/collections/<C>/document/<docID>/blob/<field>` with a `Range` header.

# `defra.piece.layout.split`: A piece over 192 KiB is stored as numbered parts

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

The 512 KiB piece of a value is stored as a header under its piece key and three parts under its part keys: 196608 bytes, 196608 bytes and 131072 bytes. Its name and its length are those of the piece, and no part is a piece of its own: `query { Recording { audio { hash size } } }` answers `{"audio": {"hash": "<hash>", "size": 524288}}`, `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=196608-196711` answers 206 with those 104 bytes, which are the first bytes of the piece's second part, and the piece list names one piece of 524288 bytes, not three.

# `defra.piece.layout.whole`: A split value reads back whole and by range

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A piece reads back the same bytes however it is laid out, and a range read that begins and ends inside one piece returns exactly those bytes. A `Range: bytes=100000-400000` request over a value of one 524288-byte piece stored as three parts answers 206 with bytes 100000 to 400000, 300001 bytes, and `Content-Range: bytes 100000-400000/524288`, which spans the end of the first part (0–196607), the whole of the second (196608–393215) and the first 6785 bytes of the third (393216–400000). The layout a piece gets follows from its own stored length and nothing else — 196608 bytes or fewer stored whole, 196609 or more in parts — so no value has two layouts to compare: a piece of exactly 196608 stored bytes has no part and sits whole under its piece key, and a piece of 196609 is a header and two parts, of 196608 bytes and one. That is the one boundary, and it reads the piece's stored length whether the field is encrypted or not, since an encrypted value's pieces are cut over its stored bytes like any others. A value joining a whole piece and a split one reads as any other: over a 655360-byte value whose list is one 131072-byte piece and one 524288-byte piece, `Range: bytes=131071-131072` answers 206 with the last byte of the first piece and the first byte of the second.

# `defra.piece.layout.same_root`: Two nodes of different profiles store a piece the same way

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

The part size is 196608 bytes on every node whatever its store profile or memory budget, a node with a small write buffer and one with a large one alike, so two nodes that hold the same stored bytes store the same keys with the same values and report the same `{hash, size}` and the same piece names, and each serves the other the pieces it asks for. Uploading the same 1 MiB of bytes to both fields that keep them in the clear answers 200 `{"hash": "<hash>", "size": 1048576}` with one `<hash>`, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-1048575` answers 206 with the same 1048576 bytes on either node; a value written to an encrypted field on each node is stored under a fresh nonce per write, so the same plaintext may give the two nodes different pieces and different piece-list roots under one `{hash, size}` (`defra.piece.same`). A store that holds no value of 196608 bytes cannot hold a part whole, so a node started on one refuses the piece store at startup with `a piece part is 196608 bytes, over the <n> a store value holds` rather than failing a read later. None of the shipped store profiles is such a store, since a profile sizes the store and leaves the server's 64 MiB value ceiling alone (`defra.storage.tuning`), so this refusal is reached by configuring a store with a smaller ceiling than the part size rather than by choosing a profile.
