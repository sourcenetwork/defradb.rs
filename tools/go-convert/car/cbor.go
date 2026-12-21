// Package car writes the backup archive the Rust node reads: a zstd-framed
// CARv1 stream of records and blocks, followed by a seek table.
package car

import (
	"bytes"
	"fmt"
	"math"
	"sort"

	"github.com/ipfs/go-cid"
)

// The DAG-CBOR major types this package writes.
const (
	majorUint  = 0
	majorBytes = 2
	majorText  = 3
	majorArray = 4
	majorMap   = 5
	majorTag   = 6
)

// linkTag is the CBOR tag DAG-CBOR uses for a CID link.
const linkTag = 42

// Value is one item of a DAG-CBOR document.
type Value interface {
	encodeTo(dst []byte) ([]byte, error)
}

// Uint is an unsigned integer item.
type Uint uint64

// Bytes is a byte-string item.
type Bytes []byte

// Text is a text-string item.
type Text string

// Bool is a boolean item.
type Bool bool

// Null is the `null` item.
type Null struct{}

// Link is a CID link item, written as tag 42 over `0x00 ++ cid bytes`.
type Link cid.Cid

// Array is a list item.
type Array []Value

// Map is a map item whose entries are sorted by their DAG-CBOR encoded key, as
// the format requires.
type Map map[string]Value

// Entry is one field of a Struct, kept in declaration order until encoding
// sorts it by the encoded key the format fixes.
type Entry struct {
	Key   string
	Value Value
}

// Struct is a map whose entries are built in declaration order.
type Struct []Entry

// Field appends one field to the struct, so a record reads as its wire shape.
func (s Struct) Field(key string, v Value) Struct {
	return append(s, Entry{Key: key, Value: v})
}

func encodeHead(dst []byte, major byte, n uint64) []byte {
	switch {
	case n < 24:
		return append(dst, major<<5|byte(n))
	case n <= 0xff:
		return append(dst, major<<5|24, byte(n))
	case n <= 0xffff:
		return append(dst, major<<5|25, byte(n>>8), byte(n))
	case n <= 0xffffffff:
		return append(dst, major<<5|26, byte(n>>24), byte(n>>16), byte(n>>8), byte(n))
	default:
		return append(dst,
			major<<5|27,
			byte(n>>56), byte(n>>48), byte(n>>40), byte(n>>32),
			byte(n>>24), byte(n>>16), byte(n>>8), byte(n))
	}
}

func (u Uint) encodeTo(dst []byte) ([]byte, error) { return encodeHead(dst, majorUint, uint64(u)), nil }
func (b Bytes) encodeTo(dst []byte) ([]byte, error) {
	return append(encodeHead(dst, majorBytes, uint64(len(b))), b...), nil
}
func (t Text) encodeTo(dst []byte) ([]byte, error) {
	return append(encodeHead(dst, majorText, uint64(len(t))), t...), nil
}
func (b Bool) encodeTo(dst []byte) ([]byte, error) {
	if b {
		return append(dst, 0xf5), nil
	}
	return append(dst, 0xf4), nil
}
func (Null) encodeTo(dst []byte) ([]byte, error) { return append(dst, 0xf6), nil }

func (l Link) encodeTo(dst []byte) ([]byte, error) {
	c := cid.Cid(l)
	raw := c.Bytes()
	dst = encodeHead(dst, majorTag, linkTag)
	dst = encodeHead(dst, majorBytes, uint64(len(raw)+1))
	return append(append(dst, 0), raw...), nil
}

func (a Array) encodeTo(dst []byte) ([]byte, error) {
	dst = encodeHead(dst, majorArray, uint64(len(a)))
	return encodeItems(dst, a)
}

func (m Map) encodeTo(dst []byte) ([]byte, error) {
	s := make(Struct, 0, len(m))
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, k := range keys {
		s = append(s, Entry{Key: k, Value: m[k]})
	}
	return s.encodeTo(dst)
}

func (s Struct) encodeTo(dst []byte) ([]byte, error) {
	type encoded struct{ key, value []byte }
	entries := make([]encoded, 0, len(s))
	for _, entry := range s {
		key, err := Text(entry.Key).encodeTo(nil)
		if err != nil {
			return nil, err
		}
		if entry.Value == nil {
			return nil, fmt.Errorf("field %q has no value", entry.Key)
		}
		v, err := entry.Value.encodeTo(nil)
		if err != nil {
			return nil, err
		}
		entries = append(entries, encoded{key: key, value: v})
	}
	// A struct is encoded in its fields' sorted order, not the order it was
	// built in: the format fixes map order by each key's encoded bytes.
	sort.SliceStable(entries, func(i, j int) bool {
		return bytes.Compare(entries[i].key, entries[j].key) < 0
	})
	dst = encodeHead(dst, majorMap, uint64(len(entries)))
	for _, entry := range entries {
		dst = append(append(dst, entry.key...), entry.value...)
	}
	return dst, nil
}

func encodeItems(dst []byte, items Array) ([]byte, error) {
	for _, item := range items {
		var err error
		dst, err = item.encodeTo(dst)
		if err != nil {
			return nil, err
		}
	}
	return dst, nil
}

// Encode returns the DAG-CBOR bytes of the item.
func Encode(v Value) ([]byte, error) { return v.encodeTo(nil) }

// NegInt is a negative integer item, written as major type 1 over -1-n.
type NegInt uint64

func (n NegInt) encodeTo(dst []byte) ([]byte, error) {
	return encodeHead(dst, 1, uint64(n)), nil
}

// Float is a floating point item.
type Float float64

func (f Float) encodeTo(dst []byte) ([]byte, error) {
	bits := math.Float64bits(float64(f))
	return append(dst, 0xfb,
		byte(bits>>56), byte(bits>>48), byte(bits>>40), byte(bits>>32),
		byte(bits>>24), byte(bits>>16), byte(bits>>8), byte(bits)), nil
}

// Cid is a CID as a DAG-CBOR byte string, the shape a record holds one in.
// Only a block's links and the CAR header's roots are tag-42 links.
type Cid cid.Cid

func (c Cid) encodeTo(dst []byte) ([]byte, error) {
	raw := cid.Cid(c).Bytes()
	dst = encodeHead(dst, majorBytes, uint64(len(raw)))
	return append(dst, raw...), nil
}
