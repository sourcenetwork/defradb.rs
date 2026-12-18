package car

import (
	"fmt"
	"unicode/utf8"

	"github.com/ipfs/go-cid"
)

// The record kinds: the `$dbk` strings the format fixes.
const (
	HeaderTag  = "header"
	DocTag     = "doc"
	CollTag    = "coll"
	StateTag   = "state"
	TrailerTag = "trailer"

	VersionTag      = "version"
	RelationshipTag = "relationship"
	LensTag         = "lens"
)

// The charge one decoded item costs in the reader's budget: the width of the
// widest slot a record keeps an item in.
const itemBytes = 96

// The two B-tree node widths a map's decode is charged: the widths of the
// reader's `BTreeMap<String, Ipld>` nodes, each rounded up to the alignment of
// the value it holds, as the reader rounds them.
const (
	mapLeaf     = 1344
	mapInternal = 1440
)

// Header is the file's first record: the format version and what it holds.
type Header struct {
	// Kind is `full` or `incremental`. Only `full` can be imported.
	Kind string
	// Created is the Unix millisecond the backup was taken at.
	Created uint64
	// Collections names the collections chosen; empty means every one.
	Collections []string
	// Node is the exporting node's peer ID.
	Node string
}

// Encode returns the record's DAG-CBOR bytes.
func (h Header) Encode() ([]byte, error) {
	kind := h.Kind
	if kind == "" {
		kind = "full"
	}
	collections := make(Array, 0, len(h.Collections))
	for _, name := range h.Collections {
		collections = append(collections, Text(name))
	}
	return Encode(Struct{}.
		Field("$dbk", Text(HeaderTag)).
		Field("major", Uint(1)).
		Field("minor", Uint(0)).
		Field("kind", Text(kind)).
		Field("created", Uint(h.Created)).
		Field("collections", collections).
		Field("node", Text(h.Node)).
		Field("parents", Array{}))
}

// IndexField is one field an index orders by.
type IndexField struct {
	Name       string
	Descending bool
}

// IndexDef is one index of a collection version. Config is the kind's whole
// configuration, written as the record's `config` value.
type IndexDef struct {
	Name   string
	Unique bool
	Fields []IndexField
	// Kind is `ordered`, `vector` or `fulltext`.
	Kind   string
	Config Value
}

// LensRef is one module a migration applies: the block holding its wasm, its
// direction, and its arguments.
type LensRef struct {
	Wasm      cid.Cid
	Inverse   bool
	Arguments map[string]Value
}

// LensState is a migration between two collection versions.
type LensState struct {
	Source      cid.Cid
	Destination cid.Cid
	Lenses      []LensRef
}

// Encode returns the record's DAG-CBOR bytes.
func (l LensState) Encode() ([]byte, error) {
	lenses := make(Array, 0, len(l.Lenses))
	for _, ref := range l.Lenses {
		arguments := make(Map, len(ref.Arguments))
		for key, value := range ref.Arguments {
			arguments[key] = value
		}
		lenses = append(lenses, Struct{}.
			Field("wasm", Cid(ref.Wasm)).
			Field("inverse", Bool(ref.Inverse)).
			Field("arguments", arguments))
	}
	// These are CIDs as byte strings, as every record names a CID: only a
	// block's links are tag-42 links.
	return Encode(Struct{}.
		Field("$dbk", Text(StateTag)).
		Field("kind", Text(LensTag)).
		Field("source", Cid(l.Source)).
		Field("destination", Cid(l.Destination)).
		Field("lenses", lenses))
}

// VersionState is a collection version's state record.
type VersionState struct {
	CollectionID     string
	VersionID        string
	Active           bool
	Indexes          []IndexDef
	EncryptedIndexes []string
	Branchable       bool
}

// Encode returns the record's DAG-CBOR bytes.
func (v VersionState) Encode() ([]byte, error) {
	collectionID, err := cid.Parse(v.CollectionID)
	if err != nil {
		return nil, fmt.Errorf("collection ID %q: %w", v.CollectionID, err)
	}
	versionID, err := cid.Parse(v.VersionID)
	if err != nil {
		return nil, fmt.Errorf("version ID %q: %w", v.VersionID, err)
	}
	indexes := make(Array, 0, len(v.Indexes))
	for _, index := range v.Indexes {
		fields := make(Array, 0, len(index.Fields))
		for _, field := range index.Fields {
			fields = append(fields, Struct{}.
				Field("name", Text(field.Name)).
				Field("descending", Bool(field.Descending)))
		}
		indexes = append(indexes, Struct{}.
			Field("name", Text(index.Name)).
			Field("unique", Bool(index.Unique)).
			Field("fields", fields).
			Field("kind", Text(index.Kind)).
			Field("config", index.Config))
	}
	encrypted := make(Array, 0, len(v.EncryptedIndexes))
	for _, field := range v.EncryptedIndexes {
		encrypted = append(encrypted, Text(field))
	}
	record := Struct{}.
		Field("$dbk", Text(StateTag)).
		Field("kind", Text(VersionTag)).
		Field("collectionId", Cid(collectionID)).
		Field("versionId", Cid(versionID)).
		Field("active", Bool(v.Active)).
		Field("indexes", indexes).
		Field("encryptedIndexes", encrypted)
	// The flag is written only when set: an absent key reads as false.
	if v.Branchable {
		record = record.Field("branchable", Bool(true))
	}
	return Encode(record)
}

// isRecord reports whether the bytes name a record kind.
func isRecord(bytes []byte) bool {
	kind, ok := recordKind(bytes)
	if !ok {
		return false
	}
	switch kind {
	case HeaderTag, DocTag, CollTag, StateTag, TrailerTag:
		return true
	}
	return false
}

// recordKind returns the bytes' `$dbk` value, when their top level is a map
// that holds one.
func recordKind(bytes []byte) (string, bool) {
	at, err := skipValue(bytes, 0)
	if err != nil || at != len(bytes) || !isMapHead(bytes) {
		return "", false
	}
	rest := headEnd(bytes)
	for rest < len(bytes) {
		key, next, err := textAt(bytes, rest)
		if err != nil {
			return "", false
		}
		valueAt := next
		after, err := skipValue(bytes, valueAt)
		if err != nil {
			return "", false
		}
		if key == "$dbk" {
			text, _, err := textAt(bytes, valueAt)
			if err != nil {
				return "", false
			}
			return text, true
		}
		rest = after
	}
	return "", false
}

// checkRecord refuses a record a reader would refuse: one over the decode
// budget the reader applies, or bytes that are not DAG-CBOR at all.
func checkRecord(bytes []byte, state bool) error {
	if len(bytes) > MaxSection {
		return fmt.Errorf("record of %d bytes is over the %d byte maximum", len(bytes), MaxSection)
	}
	charge, err := cost(bytes)
	if err != nil {
		return fmt.Errorf("record is not valid DAG-CBOR: %w", err)
	}
	if charge > MaxDecode {
		what := "record"
		if state {
			what = "state record"
		}
		return fmt.Errorf("%s of %d bytes decodes to %d bytes, more than the %d bytes one may hold",
			what, len(bytes), charge, MaxDecode)
	}
	return nil
}

// cost is what the reader charges to decode the bytes: every item at the width
// of its slot, every string its bytes, and every map its B-tree nodes.
func cost(bytes []byte) (uint64, error) {
	var charge uint64
	err := scan(bytes, func(major uint8, n uint64) {
		switch major {
		case 2, 3:
			charge = saturatingAdd(charge, saturatingAdd(itemBytes, n))
		case 5:
			charge = saturatingAdd(charge, saturatingAdd(itemBytes, mapNodes(n)))
		default:
			charge = saturatingAdd(charge, itemBytes)
		}
	})
	if err != nil {
		return 0, err
	}
	return charge, nil
}

// mapNodes is the node storage of a map of n entries: an empty map allocates
// nothing, eleven entries fit one leaf, and past that every node but the root
// holds at least five.
func mapNodes(n uint64) uint64 {
	switch {
	case n == 0:
		return 0
	case n <= 11:
		return mapLeaf
	default:
		return (1 + n/5) * mapInternal
	}
}

func saturatingAdd(a, b uint64) uint64 {
	if a > ^uint64(0)-b {
		return ^uint64(0)
	}
	return a + b
}

// scan steps over every item of the value and notes its major type and length.
// It refuses bytes that are not well-formed DAG-CBOR: no indefinite lengths, no
// breaks, nothing truncated. Every container is definite, so a container's
// items are counted into the one tally and no stack is needed: `left == 0` is
// the whole value, and anything past it is trailing bytes.
func scan(bytes []byte, note func(major uint8, n uint64)) error {
	at := 0
	// The items left to step over, including a definite container's.
	left := uint64(1)
	for {
		if left == 0 {
			if at != len(bytes) {
				return fmt.Errorf("%d trailing bytes", len(bytes)-at)
			}
			return nil
		}
		left--
		major, n, head, err := readHead(bytes, at)
		if err != nil {
			return err
		}
		end, err := itemEnd(bytes, major, n, head)
		if err != nil {
			return err
		}
		if note != nil {
			note(major, n)
		}
		at = end
		switch major {
		case 4:
			left = saturatingAdd(left, n)
		case 5:
			left = saturatingAdd(left, saturatingAdd(n, n))
		case 6:
			left = saturatingAdd(left, 1)
		}
	}
}

// readHead reads the item head at at: its major type, its length or value, and
// the offset after the head.
func readHead(bytes []byte, at int) (major uint8, n uint64, head int, err error) {
	if at >= len(bytes) {
		return 0, 0, 0, fmt.Errorf("truncated value")
	}
	first := bytes[at]
	major = first >> 5
	info := first & 0x1f
	head = at + 1
	if major == 7 && info >= 25 && info <= 27 {
		// A float's payload is not its length: the head is the one byte, and
		// itemEnd skips the 2, 4 or 8 bytes behind it.
		return major, uint64(info), head, nil
	}
	switch {
	case info < 24:
		return major, uint64(info), head, nil
	case info <= 27:
		width := 1 << (info - 24)
		if head+width > len(bytes) {
			return 0, 0, 0, fmt.Errorf("truncated head")
		}
		for i := range width {
			n = n<<8 | uint64(bytes[head+i])
		}
		return major, n, head + width, nil
	default:
		// An indefinite length or a reserved info value: DAG-CBOR has neither.
		return 0, 0, 0, fmt.Errorf("malformed head at %d", at)
	}
}

// itemEnd returns the offset after the item whose head ended at head.
func itemEnd(bytes []byte, major uint8, n uint64, head int) (int, error) {
	switch major {
	case 2, 3:
		if n > uint64(len(bytes)-head) {
			return 0, fmt.Errorf("truncated string")
		}
		if major == 3 && !validUTF8(bytes[head:head+int(n)]) {
			return 0, fmt.Errorf("text is not UTF-8")
		}
		return head + int(n), nil
	case 7:
		switch n {
		case 25, 26, 27:
			// A float: its payload follows the head, 2, 4 or 8 bytes of it.
			width := 1 << (n - 24)
			if head+int(width) > len(bytes) {
				return 0, fmt.Errorf("truncated float at %d", head-1)
			}
			return head + width, nil
		case 20, 21, 22:
			return head, nil
		default:
			return 0, fmt.Errorf("reserved simple value at %d", head)
		}
	default:
		return head, nil
	}
}

// skipValue returns the offset after the one whole item that starts at at.
func skipValue(bytes []byte, at int) (int, error) {
	major, n, head, err := readHead(bytes, at)
	if err != nil {
		return 0, err
	}
	end, err := itemEnd(bytes, major, n, head)
	if err != nil {
		return 0, err
	}
	left := uint64(0)
	switch major {
	case 4:
		left = n
	case 5:
		left = saturatingAdd(n, n)
	case 6:
		left = 1
	}
	for left > 0 {
		left--
		if end > len(bytes) {
			return 0, fmt.Errorf("truncated value")
		}
		major, n, head, err = readHead(bytes, end)
		if err != nil {
			return 0, err
		}
		end, err = itemEnd(bytes, major, n, head)
		if err != nil {
			return 0, err
		}
		switch major {
		case 4:
			left = saturatingAdd(left, n)
		case 5:
			left = saturatingAdd(left, saturatingAdd(n, n))
		case 6:
			left = saturatingAdd(left, 1)
		}
	}
	return end, nil
}

// textAt decodes one text item at at, answering it and the offset after it.
func textAt(bytes []byte, at int) (string, int, error) {
	major, n, head, err := readHead(bytes, at)
	if err != nil {
		return "", 0, err
	}
	if major != 3 {
		return "", 0, fmt.Errorf("value at %d is not text", at)
	}
	end, err := itemEnd(bytes, major, n, head)
	if err != nil {
		return "", 0, err
	}
	return string(bytes[head:end]), end, nil
}

// isMapHead reports whether the value at the front of bytes is a map.
func isMapHead(bytes []byte) bool { return len(bytes) > 0 && bytes[0]>>5 == 5 }

// headEnd returns the offset after the value's head.
func headEnd(bytes []byte) int {
	_, _, head, err := readHead(bytes, 0)
	if err != nil {
		return 0
	}
	return head
}

// validUTF8 reports whether the bytes are valid UTF-8.
//
// The standard library's check, not a hand-rolled one: it refuses a surrogate
// (U+D800..U+DFFF), an overlong encoding, and a code point past U+10FFFF, which
// are the sequences DAG-CBOR's text type does not hold either.
func validUTF8(bytes []byte) bool { return utf8.Valid(bytes) }
