package convert_test

import (
	"bytes"
	"strings"
	"testing"

	badger "github.com/dgraph-io/badger/v4"
	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// setKey writes one key of the store at root.
func setKey(t *testing.T, root string, key, value []byte) {
	t.Helper()
	db := openWritable(t, root)
	defer db.Close()
	if err := db.Update(func(txn *badger.Txn) error { return txn.Set(key, value) }); err != nil {
		t.Fatalf("write key %q: %v", key, err)
	}
}

// refuses converts the store at root and requires a refusal naming every part
// of want, with nothing written.
func refuses(t *testing.T, root string, want ...string) {
	t.Helper()
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	_, err = convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	if err == nil {
		t.Fatalf("the conversion accepted a store it should refuse (wanted %q)", want)
	}
	for _, part := range want {
		if !strings.Contains(err.Error(), part) {
			t.Fatalf("the refusal does not say %q:\n%v", part, err)
		}
	}
	if out.Len() != 0 {
		t.Fatalf("the refused conversion wrote %d bytes", out.Len())
	}
}

// TestADocumentWithNoShortIDMappingIsRefused takes a document's reverse
// short-ID mapping out of the store: the document cannot be told from an alias
// of another, and the conversion must refuse it, not drop it from the backup.
func TestADocumentWithNoShortIDMappingIsRefused(t *testing.T) {
	root, s := openFixture(t, "plain")
	ids := documentIDs(t, s)
	var key []byte
	if err := s.ScanPrefix([]byte("s/d/s/"), func(pair store.Pair) error {
		if string(pair.Value) == ids[0] {
			key = append([]byte(nil), pair.Key...)
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the short-ID index: %v", err)
	}
	s.Close()
	if key == nil {
		t.Fatalf("the store holds no reverse mapping for %s", ids[0])
	}
	deleteKey(t, root, key)
	refuses(t, root, ids[0], "short-ID index")
}

// TestAnIndexedValueWithNoFieldShortIDIsRefused takes the field short ID of a
// unique index's field out of the store: the value the documents hold under it
// could not be read as the index holds it, so a collision could pass unseen.
func TestAnIndexedValueWithNoFieldShortIDIsRefused(t *testing.T) {
	root, s := openFixture(t, "unique")
	versions, err := s.Collections()
	if err != nil {
		t.Fatalf("read the collections: %v", err)
	}
	var fieldID string
	for _, version := range versions {
		for _, field := range version.Fields {
			if version.IsActive && version.Name == "Dup" && field.Name == "code" {
				fieldID = field.FieldID
			}
		}
	}
	var key []byte
	if err := s.ScanPrefix([]byte("s/field/shortID/"), func(pair store.Pair) error {
		if strings.HasSuffix(string(pair.Key), "/"+fieldID) {
			key = append([]byte(nil), pair.Key...)
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the field short IDs: %v", err)
	}
	s.Close()
	if fieldID == "" || key == nil {
		t.Fatalf("the unique fixture has no short ID for the code field (%q)", fieldID)
	}
	deleteKey(t, root, key)
	refuses(t, root, "maps to no field", "damaged")
}

// TestAMissingHistoryBlockIsNotReportedAsAMissingKey takes every encryption
// block out of the store and, from a document whose walk meets one, a history
// block the walk meets after it: the history that is not whole is what the
// conversion reports, not the key the walk happened to meet first.
func TestAMissingHistoryBlockIsNotReportedAsAMissingKey(t *testing.T) {
	root, s := openFixture(t, "encrypted")
	var keys [][]byte
	if err := s.Scan(store.EncryptionPrefix, func(pair store.Pair) error {
		keys = append(keys, append([]byte(nil), pair.Key...))
		return nil
	}); err != nil {
		t.Fatalf("scan the encryption store: %v", err)
	}
	var later []byte
	var docID string
	if err := s.Documents(func(ref store.DocRef) error {
		heads, err := s.DocumentHeads(ref.DocShortID)
		if err != nil || later != nil {
			return err
		}
		// The blocks the walk visits, in the order it visits them.
		var order []cid.Cid
		seen := make(map[string]bool)
		var visit func(c cid.Cid)
		visit = func(c cid.Cid) {
			if seen[c.String()] {
				return
			}
			seen[c.String()] = true
			order = append(order, c)
			raw, err := s.ReadBlock(c)
			if err != nil {
				return
			}
			links, err := car.BlockLinks(c, raw)
			if err != nil {
				t.Fatalf("read the links of %s: %v", c, err)
			}
			for _, link := range links {
				visit(link)
			}
		}
		for _, head := range heads {
			visit(head)
		}
		afterKey := false
		for _, c := range order {
			if _, err := s.ReadEncryptionBlock(c); err == nil {
				afterKey = true
				continue
			}
			if afterKey {
				later, docID = append([]byte{store.BlockPrefix}, c.Bytes()...), ref.DocID
			}
		}
		return nil
	}); err != nil {
		t.Fatalf("read the documents: %v", err)
	}
	s.Close()
	if len(keys) == 0 || later == nil {
		t.Fatalf("no document of the encrypted fixture walks a history block after a key (%d keys)", len(keys))
	}
	for _, key := range keys {
		deleteKey(t, root, key)
	}
	deleteKey(t, root, later)
	refuses(t, root, "cannot convert documents whose history is not whole: ", docID)
}

// TestALensMigratesBeforeTheUniqueCheck gives the migrated fixture's
// active version a unique index on the field its lens fills in, and puts both
// documents back at the version before the lens: the restored node migrates
// both into the same value, so the conversion must refuse them, as the lens
// would have shown a query.
func TestALensMigratesBeforeTheUniqueCheck(t *testing.T) {
	root, s := openFixture(t, "migrated")
	versions, err := s.Collections()
	if err != nil {
		t.Fatalf("read the collections: %v", err)
	}
	var active, source client.CollectionVersion
	for _, version := range versions {
		if version.Name != "Note" {
			continue
		}
		if version.IsActive {
			active = version
		} else {
			source = version
		}
	}
	ids := documentIDs(t, s)
	var versionKeys, bodyKeys [][]byte
	if err := s.Scan(store.DataPrefix, func(pair store.Pair) error {
		switch {
		case bytes.HasSuffix(pair.Key, []byte("/v")):
			versionKeys = append(versionKeys, append([]byte(nil), pair.Key...))
		case bytes.HasSuffix(pair.Key, []byte("/3")):
			bodyKeys = append(bodyKeys, append([]byte(nil), pair.Key...))
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the documents: %v", err)
	}
	s.Close()
	if len(ids) != 2 || len(versionKeys) != 2 {
		t.Fatalf("the migrated fixture holds %d documents and %d version keys", len(ids), len(versionKeys))
	}
	index := client.IndexDescription{
		Name:   "note_body",
		Fields: []client.IndexedFieldDescription{{Name: "body"}},
		Unique: true,
		KindDescription: &client.OrderedIndexDescription{
			Unique: true,
			Fields: []client.IndexedFieldDescription{{Name: "body"}},
		},
	}
	active.Indexes = append(active.Indexes, index)
	writeVersion(t, root, active)

	// At the active version the documents hold "migrated" and null: no collision.
	var out bytes.Buffer
	opened, err := store.Open(root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	if _, err := convert.Run(opened, &out, convert.Options{Created: fixtureCreated}); err != nil {
		t.Fatalf("documents at the active version collided: %v", err)
	}
	opened.Close()

	// Back at the source version, with the migrated value Go cached dropped:
	// the lens gives both documents the same body.
	for _, key := range bodyKeys {
		deleteKey(t, root, key)
	}
	for _, key := range versionKeys {
		setKey(t, root, key, []byte(source.VersionID))
	}
	refuses(t, root,
		"collection Note, unique index note_body: documents "+ids[0]+" and "+ids[1]+
			" both hold \"migrated\"")
}

// TestACorruptLensBlockWritesNothing damages the wasm block a migration
// carries and requires the refusal to come before the file's first byte.
func TestACorruptLensBlockWritesNothing(t *testing.T) {
	root, s := openFixture(t, "migrated")
	var wasm []byte
	if err := s.Scan(store.BlockPrefix, func(pair store.Pair) error {
		if len(pair.Value) > 100000 {
			wasm = append([]byte(nil), pair.Key...)
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the blocks: %v", err)
	}
	s.Close()
	if wasm == nil {
		t.Fatal("the migrated fixture holds no wasm block")
	}
	deleteKey(t, root, wasm)
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	defer s.Close()
	var out untouched
	if _, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated}); err == nil {
		t.Fatal("the conversion accepted a migration whose wasm is gone")
	}
	if out.writes != 0 {
		t.Fatalf("the refused conversion called Write %d times", out.writes)
	}
}

// untouched counts the writes a conversion makes to it.
type untouched struct{ writes int }

func (u *untouched) Write(p []byte) (int, error) {
	u.writes++
	return len(p), nil
}
