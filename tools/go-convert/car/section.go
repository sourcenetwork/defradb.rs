package car

import (
	"crypto/sha256"
	"encoding/binary"
	"fmt"
	"hash"

	"github.com/ipfs/go-cid"
	"github.com/multiformats/go-multihash"
)

// The format's fixed numbers, which this writer and the Rust codec share.
const (
	// MaxSection is the most bytes one section may hold.
	MaxSection = 32 << 20
	// MaxDecode is the most a record's decode may hold.
	MaxDecode = 32 << 20
	// FrameTarget is the uncompressed size a frame aims for.
	FrameTarget = 4 << 20
	// CompressionLevel is the zstd level frames are compressed at.
	CompressionLevel = 3

	dagCborCodec = 0x71
	sha2_256     = 0x12
)

// RecordCID is the CIDv1 DAG-CBOR SHA2-256 CID of the bytes.
func RecordCID(bytes []byte) (cid.Cid, error) {
	digest := sha256.Sum256(bytes)
	hash, err := multihash.Encode(digest[:], sha2_256)
	if err != nil {
		return cid.Undef, err
	}
	return cid.NewCidV1(dagCborCodec, hash), nil
}

// VerifyBlock refuses a block whose bytes do not hash to its CID.
func VerifyBlock(c cid.Cid, bytes []byte) error {
	if c.Version() != 1 {
		return fmt.Errorf("block %s is not a CIDv1", c)
	}
	want, err := RecordCID(bytes)
	if err != nil {
		return err
	}
	if !want.Equals(c) {
		return fmt.Errorf("block %s does not match its bytes (CID %s)", c, want)
	}
	return nil
}

// TrailerDigest folds the sections written so far into the counts and digest
// the trailer carries.
type TrailerDigest struct {
	hasher hash.Hash
	blocks uint64
	bytes  uint64
}

// NewDigest returns a digest with nothing folded in.
func NewDigest() *TrailerDigest { return &TrailerDigest{hasher: sha256.New()} }

// Section folds one section's CID bytes into the digest and its payload into
// the counts.
func (d *TrailerDigest) Section(c cid.Cid, payloadLen int) {
	d.hasher.Write(c.Bytes())
	d.blocks++
	d.bytes += uint64(payloadLen)
}

// Blocks is the number of sections folded in.
func (d *TrailerDigest) Blocks() uint64 { return d.blocks }

// Bytes is the total payload bytes of the sections folded in.
func (d *TrailerDigest) Bytes() uint64 { return d.bytes }

// Digest is the SHA-256 over the sections' CID bytes, in file order.
func (d *TrailerDigest) Digest() [32]byte {
	var out [32]byte
	copy(out[:], d.hasher.Sum(nil))
	return out
}

// encodeVarint appends the minimally-encoded varint of n.
func encodeVarint(dst []byte, n uint64) []byte {
	return binary.AppendUvarint(dst, n)
}
