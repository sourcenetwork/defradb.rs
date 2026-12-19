package car

import (
	"encoding/binary"
	"fmt"
	"math"

	"github.com/klauspost/compress/zstd"
)

// SeekTableEntry is one frame's compressed and uncompressed sizes.
type SeekTableEntry struct {
	Compressed   uint32
	Uncompressed uint32
}

// The seek table's constants, which the Zstandard seekable format and the Rust
// codec's reader fix.
const (
	skippableMagic = 0x184D_2A5E
	seekableMagic  = 0x8F92_EAB1
	footerLen      = 4 + 1 + 4
	entryLen       = 8
	descriptor     = 0
	skippableHead  = 8
)

// frameWriter cuts the CAR stream into independent zstd frames of whole
// sections, each compressed on its own with its checksum and content size.
type frameWriter struct {
	encoder *zstd.Encoder
	target  int
	buf     []byte
	entries []SeekTableEntry
	closed  bool
}

func newFrameWriter(target, level int) (*frameWriter, error) {
	encoder, err := zstd.NewWriter(nil,
		zstd.WithEncoderLevel(zstd.EncoderLevelFromZstd(level)),
		zstd.WithEncoderConcurrency(1),
		zstd.WithZeroFrames(true),
	)
	if err != nil {
		return nil, err
	}
	return &frameWriter{encoder: encoder, target: max(target, 1)}, nil
}

// section hands over one whole section and returns the frames it finished.
func (w *frameWriter) section(section []byte) ([][]byte, error) {
	if len(w.buf) > 0 && len(section) >= w.target {
		first, err := w.flush()
		if err != nil {
			return nil, err
		}
		w.buf = append(w.buf, section...)
		second, err := w.flush()
		if err != nil {
			return nil, err
		}
		return append(first, second...), nil
	}
	w.buf = append(w.buf, section...)
	if len(w.buf) >= w.target {
		return w.flush()
	}
	return nil, nil
}

// finish closes the last frame and returns it with the seek table.
func (w *frameWriter) finish() ([][]byte, error) {
	if err := w.close(); err != nil {
		return nil, err
	}
	chunks, err := w.flush()
	if err != nil {
		return nil, err
	}
	table, err := encodeSeekTable(w.entries)
	if err != nil {
		return nil, err
	}
	return append(chunks, table), nil
}

// close releases the encoder, once finish has flushed it.
func (w *frameWriter) close() error {
	if w.closed {
		return nil
	}
	w.closed = true
	return w.encoder.Close()
}

// flush compresses everything buffered as one frame.
func (w *frameWriter) flush() ([][]byte, error) {
	if len(w.buf) == 0 {
		return nil, nil
	}
	compressed := w.encoder.EncodeAll(w.buf, nil)
	entry := SeekTableEntry{Compressed: uint32(len(compressed)), Uncompressed: uint32(len(w.buf))}
	if uint64(entry.Compressed) != uint64(len(compressed)) {
		return nil, fmt.Errorf("frame is too large: %d bytes compressed", len(compressed))
	}
	w.entries = append(w.entries, entry)
	w.buf = w.buf[:0]
	return [][]byte{compressed}, nil
}

// encodeSeekTable returns the skippable frame holding the table: each frame's
// sizes, then the count, the descriptor and the seekable magic.
func encodeSeekTable(entries []SeekTableEntry) ([]byte, error) {
	payloadLen := len(entries)*entryLen + footerLen
	// The head holds the payload's length as a uint32, and the whole frame is
	// the head and the payload.
	if uint64(payloadLen) > math.MaxUint32-skippableHead {
		return nil, fmt.Errorf("seek table names too many frames: %d", len(entries))
	}
	out := make([]byte, 0, skippableHead+payloadLen)
	out = binary.LittleEndian.AppendUint32(out, skippableMagic)
	out = binary.LittleEndian.AppendUint32(out, uint32(payloadLen))
	for _, entry := range entries {
		out = binary.LittleEndian.AppendUint32(out, entry.Compressed)
		out = binary.LittleEndian.AppendUint32(out, entry.Uncompressed)
	}
	out = binary.LittleEndian.AppendUint32(out, uint32(len(entries)))
	out = append(out, descriptor)
	out = binary.LittleEndian.AppendUint32(out, seekableMagic)
	return out, nil
}
