# `defra.piece.layout`: How a piece and a list are laid out in the store

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

A piece and a piece list can be bigger than one stored value may be, and how the node lays them out is its own choice. Layout never reaches a root: two nodes that lay the same value out differently report the same root and serve each other's pieces, so a value written on one node reads whole on the other.

# `defra.piece.layout.split`: A value over the node's cap is stored as numbered sub-values

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A node whose value cap is 128 KiB stores the 512 KiB piece of a value as four numbered sub-values of 128 KiB each, and stores it whole again when read. Its root, its name and its length are those of the piece, and no sub-value is a piece of its own: an offset inside the piece finds the piece the piece list names, whatever the number of sub-values.

# `defra.piece.layout.whole`: A split value reads back whole and by range

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A piece stored as sub-values reads back whole, byte for byte, and a range read that begins and ends inside it returns exactly those bytes. A `Range: bytes=100000-200000` request over a value whose piece is stored as four sub-values answers 206 with those bytes, and the same request over a value whose piece is stored whole answers the same bytes.

# `defra.piece.layout.same_root`: Two layouts report the same root and serve each other

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A node with a 128 KiB cap and a node with a 1024 KiB cap that hold the same bytes report the same root and the same piece names, and each serves the other the pieces it asks for, so a client reads a value on either node with the root it learned from the other.

# `defra.piece.layout.option`: The layout is a node option, `split` by default

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A node lays pieces and lists out by the layout it is started with, and until it is set otherwise that layout is `split`, which stores a value over its cap as numbered sub-values and anything else as it is. A node started with the single-value layout stores a value over its cap as one stored value when its store allows it, and reports the same roots.

# `defra.piece.layout.change`: Changing the layout reads the values already stored

- **Parents:** ["defra.piece.layout"]
- **Scenarios:** []

A node restarted with another layout reads the values the earlier layout stored, so a value written as numbered sub-values reads whole after the node moves to the single-value layout, and one written whole reads whole after it moves to `split`. No root changes with the layout, so a reader of a value never learns which layout wrote it.
