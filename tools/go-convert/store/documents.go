package store

import (
	"bytes"
	"fmt"
	"sort"
	"strconv"

	"github.com/ipfs/go-cid"
)

// The rootstore namespaces documents live under, besides the systemstore and
// the blockstore.
const (
	DataPrefix       = 'd'
	HeadPrefix       = 'h'
	EncryptionPrefix = 'e'
)

// The object markers Go writes under a document's primary key.
const (
	liveMarker    = 0xff
	deletedMarker = 0xfe
)

// The systemstore and headstore key prefixes documents are read from.
var (
	docRefPrefix          = []byte("s/d/p/")
	docShortIDPrefix      = []byte("s/d/s/")
	collectionShortPrefix = []byte("s/collection/shortID/")
	fieldShortPrefix      = []byte("s/field/shortID/")
	docHeadPrefix         = []byte("h/d/")
	collectionHeadPrefix  = []byte("h/c/")
)

// The constants of Go's ascending uvarint encoding (`internal/encoding`), which
// keys every short ID: one byte for a value up to intSmall, else a byte giving
// the length and the value's big-endian bytes.
const (
	intZero  = 136
	intSmall = 109
	intMax   = 0xfd
)

// encodeUvarint appends v in Go's ascending uvarint encoding.
func encodeUvarint(b []byte, v uint64) []byte {
	if v <= intSmall {
		return append(b, byte(intZero+v))
	}
	width := 0
	for rest := v; rest > 0; rest >>= 8 {
		width++
	}
	b = append(b, byte(intMax-8+width))
	for shift := (width - 1) * 8; shift >= 0; shift -= 8 {
		b = append(b, byte(v>>shift))
	}
	return b
}

// decodeUvarint reads one ascending uvarint from the front of b.
func decodeUvarint(b []byte) ([]byte, uint64, error) {
	if len(b) == 0 || b[0] == '/' {
		return nil, 0, fmt.Errorf("short ID is missing")
	}
	length := int(b[0]) - intZero
	b = b[1:]
	if length >= 0 && length <= intSmall {
		return b, uint64(length), nil
	}
	length -= intSmall
	if length < 1 || length > 8 || len(b) < length {
		return nil, 0, fmt.Errorf("short ID is not an ascending uvarint")
	}
	var v uint64
	for _, t := range b[:length] {
		v = v<<8 | uint64(t)
	}
	return b[length:], v, nil
}

// DocRef is one document as Go's DocID index names it: its DocID and the short
// IDs its collection and it are stored under.
type DocRef struct {
	DocID             string
	CollectionShortID uint64
	DocShortID        uint64
}

// CollectionShortIDs maps each collection ID to the short ID the node keys its
// documents and heads under.
func (s *Store) CollectionShortIDs() (map[string]uint64, error) {
	ids := make(map[string]uint64)
	err := s.ScanPrefix(collectionShortPrefix, func(pair Pair) error {
		collectionID := string(pair.Key[len(collectionShortPrefix):])
		short, err := strconv.ParseUint(string(pair.Value), 10, 32)
		if err != nil {
			return fmt.Errorf("collection %s has short ID %q, which is not a number: %w",
				collectionID, pair.Value, err)
		}
		ids[collectionID] = short
		return nil
	})
	return ids, err
}

// FieldShortIDs maps each field ID of the collection with the short ID
// collection to the short ID the node keys the field's value under.
func (s *Store) FieldShortIDs(collection uint64) (map[uint64]string, error) {
	prefix := encodeUvarint(append([]byte(nil), fieldShortPrefix...), collection)
	prefix = append(prefix, '/')
	fields := make(map[uint64]string)
	err := s.ScanPrefix(prefix, func(pair Pair) error {
		fieldID := string(pair.Key[len(prefix):])
		short, err := strconv.ParseUint(string(pair.Value), 10, 32)
		if err != nil {
			return fmt.Errorf("field %s has short ID %q, which is not a number: %w",
				fieldID, pair.Value, err)
		}
		fields[short] = fieldID
		return nil
	})
	return fields, err
}

// Documents calls visit for every document the node holds, in DocID order,
// each once under its own DocID: an alias, a second DocID naming a document
// already named, is passed over.
func (s *Store) Documents(visit func(DocRef) error) error {
	var refs []DocRef
	err := s.ScanPrefix(docRefPrefix, func(pair Pair) error {
		docID := string(pair.Key[len(docRefPrefix):])
		rest, collection, err := decodeUvarint(pair.Value)
		if err != nil {
			return fmt.Errorf("document %s: %w", docID, err)
		}
		rest, doc, err := decodeUvarint(rest)
		if err != nil || len(rest) != 0 || collection == 0 || doc == 0 {
			return fmt.Errorf("document %s has a malformed reference", docID)
		}
		refs = append(refs, DocRef{DocID: docID, CollectionShortID: collection, DocShortID: doc})
		return nil
	})
	if err != nil {
		return err
	}
	for _, ref := range refs {
		own, err := s.get(encodeUvarint(append([]byte(nil), docShortIDPrefix...), ref.DocShortID))
		if err != nil {
			return err
		}
		if len(own) == 0 {
			// An absent reverse mapping is not an alias: a document the store
			// holds but cannot name would be lost from the backup silently.
			return fmt.Errorf(
				"document %s (short ID %d) has no entry in the store's short-ID index, "+
					"so it cannot be told from an alias: the store is damaged",
				ref.DocID, ref.DocShortID)
		}
		if string(own) != ref.DocID {
			continue
		}
		if err := visit(ref); err != nil {
			return err
		}
	}
	return nil
}

// DocumentHeads returns the heads of the document's composite history, in CID
// byte order, as Go lists a head set.
func (s *Store) DocumentHeads(doc uint64) ([]cid.Cid, error) {
	prefix := encodeUvarint(append([]byte(nil), docHeadPrefix...), doc)
	prefix = append(prefix, "/C/"...)
	return s.heads(prefix)
}

// CollectionHeads returns the heads of a branchable collection's own history,
// in CID byte order.
func (s *Store) CollectionHeads(collection uint64) ([]cid.Cid, error) {
	prefix := append([]byte(nil), collectionHeadPrefix...)
	prefix = strconv.AppendUint(prefix, collection, 10)
	prefix = append(prefix, '/')
	return s.heads(prefix)
}

func (s *Store) heads(prefix []byte) ([]cid.Cid, error) {
	var heads []cid.Cid
	err := s.ScanPrefix(prefix, func(pair Pair) error {
		head, err := cid.Decode(string(pair.Key[len(prefix):]))
		if err != nil {
			return fmt.Errorf("head key %q does not end in a CID: %w", pair.Key, err)
		}
		heads = append(heads, head)
		return nil
	})
	if err != nil {
		return nil, err
	}
	sort.Slice(heads, func(i, j int) bool {
		return bytes.Compare(heads[i].Bytes(), heads[j].Bytes()) < 0
	})
	return heads, nil
}

// dataKey is the datastore key of the document's entry of kind (`pk` or `v`).
func dataKey(collection uint64, kind string, doc uint64) []byte {
	key := encodeUvarint([]byte{DataPrefix, '/'}, collection)
	key = append(key, '/')
	key = append(key, kind...)
	key = append(key, '/')
	return encodeUvarint(key, doc)
}

// Deleted reports whether the node holds the document as deleted.
func (s *Store) Deleted(collection, doc uint64) (bool, error) {
	marker, err := s.get(dataKey(collection, "pk", doc))
	if err != nil {
		return false, err
	}
	switch {
	case len(marker) == 1 && marker[0] == deletedMarker:
		return true, nil
	case len(marker) == 1 && marker[0] == liveMarker:
		return false, nil
	default:
		return false, fmt.Errorf("document %d of collection %d has no object marker", doc, collection)
	}
}

// FieldValues returns the stored CBOR value of each field of a live document,
// by the field's short ID.
func (s *Store) FieldValues(collection, doc uint64) (map[uint64][]byte, error) {
	prefix := append(dataKey(collection, "v", doc), '/')
	values := make(map[uint64][]byte)
	err := s.ScanPrefix(prefix, func(pair Pair) error {
		suffix := string(pair.Key[len(prefix):])
		if suffix == "v" {
			// The version the document was last written at, not a field.
			return nil
		}
		field, err := strconv.ParseUint(suffix, 10, 32)
		if err != nil {
			return fmt.Errorf("document %d of collection %d holds field %q, which is not a short ID",
				doc, collection, suffix)
		}
		values[field] = pair.Value
		return nil
	})
	return values, err
}

// DocumentVersion returns the collection version the document's stored values
// are at, as Go's lens cache last wrote it, or empty when the store holds none.
func (s *Store) DocumentVersion(collection, doc uint64) (string, error) {
	value, err := s.get(append(append(dataKey(collection, "v", doc), '/'), 'v'))
	return string(value), err
}

// ReadEncryptionBlock returns the bytes of the encryption block the CID names,
// from the store Go keeps document keys in.
func (s *Store) ReadEncryptionBlock(c cid.Cid) ([]byte, error) {
	return s.readFrom(EncryptionPrefix, c)
}
