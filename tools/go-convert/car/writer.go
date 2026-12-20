package car

import (
	"fmt"
	"io"

	"github.com/ipfs/go-cid"
)

// Archive writes a backup: the CAR header, then records and blocks, then the
// trailer, and finally the seek table.
//
// Memory is one section plus one frame: a caller hands over whole sections and
// gets the frames it finished, which it writes wherever it likes.
type Archive struct {
	out     io.Writer
	frames  *frameWriter
	section []byte
	digest  *TrailerDigest
	header  bool
	done    bool
}

// NewArchive returns a writer over out that cuts its stream into frames aiming
// at target uncompressed bytes and compressed at level. FrameTarget and
// CompressionLevel are the format's defaults.
func NewArchive(out io.Writer, target, level int) (*Archive, error) {
	frames, err := newFrameWriter(target, level)
	if err != nil {
		return nil, err
	}
	return &Archive{out: out, frames: frames, digest: NewDigest()}, nil
}

// Header writes the CAR header, which roots the header record's CID, and then
// the header record. It must be the first thing written.
func (a *Archive) Header(header Header) error {
	if a.header {
		return fmt.Errorf("a backup holds one header")
	}
	if a.done {
		return fmt.Errorf("the archive is finished")
	}
	bytes, err := header.Encode()
	if err != nil {
		return err
	}
	if err := checkRecord(bytes, false); err != nil {
		return err
	}
	recordCID, err := RecordCID(bytes)
	if err != nil {
		return err
	}
	carHeader, err := carHeaderBytes(recordCID)
	if err != nil {
		return err
	}
	// The CAR header is no block of the archive: no CID names it and the
	// trailer's digest leaves it out.
	if err := a.writeSection(cid.Undef, carHeader, false); err != nil {
		return err
	}
	if err := a.writeSection(recordCID, bytes, true); err != nil {
		return err
	}
	a.header = true
	return nil
}

// Block writes one block, refusing bytes that do not match its CID and bytes
// that are a record of their own kind: the reader would decode such a block by
// its tag and never as the block this call meant.
func (a *Archive) Block(c cid.Cid, bytes []byte) error {
	if err := a.open(); err != nil {
		return err
	}
	// The section's ceiling answers first, as the Rust writer's does: an
	// oversized block is one whatever its CID says.
	if len(bytes)+c.ByteLen() > MaxSection {
		return fmt.Errorf("section of %d bytes is over the %d byte maximum",
			len(bytes)+c.ByteLen(), MaxSection)
	}
	if err := VerifyBlock(c, bytes); err != nil {
		return err
	}
	if isRecord(bytes) {
		return fmt.Errorf("block %s is a backup record, not a block", c)
	}
	return a.writeSection(c, bytes, true)
}

// Record writes one record as a block of the archive.
func (a *Archive) Record(record []byte) error {
	if err := a.open(); err != nil {
		return err
	}
	if err := checkRecord(record, true); err != nil {
		return err
	}
	c, err := RecordCID(record)
	if err != nil {
		return err
	}
	return a.writeSection(c, record, true)
}

// Version writes one collection version's state record.
func (a *Archive) Version(state VersionState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Lens writes one migration's state record.
func (a *Archive) Lens(state LensState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Policy writes one document access-control policy's state record.
func (a *Archive) Policy(state PolicyState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Relationship writes one relationship's state record.
func (a *Archive) Relationship(state RelationshipState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Doc writes one document's entry.
func (a *Archive) Doc(state DocState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Coll writes one `@branchable` collection's entry.
func (a *Archive) Coll(state CollState) error {
	bytes, err := state.Encode()
	if err != nil {
		return err
	}
	return a.Record(bytes)
}

// Finish writes the trailer and the seek table, and answers the trailer's CID,
// which names the backup.
func (a *Archive) Finish() (cid.Cid, error) {
	if err := a.open(); err != nil {
		return cid.Undef, err
	}
	digest := a.digest.Digest()
	bytes, err := Encode(Struct{}.
		Field("$dbk", Text(TrailerTag)).
		Field("blocks", Uint(a.digest.Blocks())).
		Field("bytes", Uint(a.digest.Bytes())).
		Field("digest", Bytes(digest[:])))
	if err != nil {
		return cid.Undef, err
	}
	if err := checkRecord(bytes, false); err != nil {
		return cid.Undef, err
	}
	trailer, err := RecordCID(bytes)
	if err != nil {
		return cid.Undef, err
	}
	// The trailer is the last section and is not part of its own digest.
	if err := a.writeSection(trailer, bytes, false); err != nil {
		return cid.Undef, err
	}
	chunks, err := a.frames.finish()
	if err != nil {
		return cid.Undef, err
	}
	if err := a.write(chunks); err != nil {
		return cid.Undef, err
	}
	a.done = true
	return trailer, nil
}

func (a *Archive) open() error {
	if a.done {
		return fmt.Errorf("the archive is finished")
	}
	if !a.header {
		return fmt.Errorf("the archive has no header")
	}
	return nil
}

// writeSection writes `varint(len) ++ CID ++ payload`, folds it into the trailer
// digest when fold is set, and writes the frames it finished.
func (a *Archive) writeSection(c cid.Cid, payload []byte, fold bool) error {
	length := len(payload)
	if c.Defined() {
		length += c.ByteLen()
	}
	if length > MaxSection {
		return fmt.Errorf("section of %d bytes is over the %d byte maximum", length, MaxSection)
	}
	a.section = a.section[:0]
	a.section = encodeVarint(a.section, uint64(length))
	if c.Defined() {
		a.section = append(a.section, c.Bytes()...)
	}
	a.section = append(a.section, payload...)
	chunks, err := a.frames.section(a.section)
	if err != nil {
		return err
	}
	if err := a.write(chunks); err != nil {
		return err
	}
	if fold && c.Defined() {
		a.digest.Section(c, len(payload))
	}
	return nil
}

func (a *Archive) write(chunks [][]byte) error {
	for _, chunk := range chunks {
		if _, err := a.out.Write(chunk); err != nil {
			return err
		}
	}
	return nil
}

// carHeaderBytes is the CARv1 header naming one root, as `{version, roots}`.
func carHeaderBytes(root cid.Cid) ([]byte, error) {
	return Encode(Struct{}.
		Field("version", Uint(1)).
		Field("roots", Array{Link(root)}))
}
