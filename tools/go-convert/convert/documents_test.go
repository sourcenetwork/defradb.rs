package convert_test

import (
	"bytes"
	"encoding/binary"
	"io"
	"path/filepath"
	"strings"
	"testing"

	badger "github.com/dgraph-io/badger/v4"
	"github.com/ipfs/go-cid"
	"github.com/klauspost/compress/zstd"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// openFixture unpacks the named fixture and opens its store.
func openFixture(t *testing.T, name string) (string, *store.Store) {
	t.Helper()
	dir := filepath.Join("..", "fixtures", name)
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the archived node: %v", err)
	}
	return root, s
}

// documentIDs is every DocID the store holds a document under, in order.
func documentIDs(t *testing.T, s *store.Store) []string {
	t.Helper()
	var ids []string
	if err := s.Documents(func(ref store.DocRef) error {
		ids = append(ids, ref.DocID)
		return nil
	}); err != nil {
		t.Fatalf("list the documents: %v", err)
	}
	return ids
}

// section is one section of a backup's CAR stream: its CID, when it has one,
// and its decoded value.
type section struct {
	cid   cid.Cid
	raw   []byte
	value any
}

// sections decodes every section of a backup, in file order.
func sections(t *testing.T, backup []byte) []section {
	t.Helper()
	reader, err := zstd.NewReader(bytes.NewReader(backup))
	if err != nil {
		t.Fatalf("read the backup's frames: %v", err)
	}
	defer reader.Close()
	stream, err := io.ReadAll(reader)
	if err != nil {
		t.Fatalf("decompress the backup: %v", err)
	}
	var found []section
	for at := 0; at < len(stream); {
		length, width := binary.Uvarint(stream[at:])
		if width <= 0 {
			t.Fatalf("a section at %d has no length", at)
		}
		at += width
		body := stream[at : at+int(length)]
		at += int(length)
		var named cid.Cid
		if width, c, err := cid.CidFromBytes(body); err == nil {
			named = c
			body = body[width:]
		}
		value, err := car.Decode(body)
		if err != nil {
			t.Fatalf("a section does not hold one value: %v", err)
		}
		found = append(found, section{cid: named, raw: body, value: value})
	}
	return found
}

// TestDocumentsAreWrittenInTheOrderAnImportNeeds converts the encrypted
// fixture and requires its documents in the file's order: every document the
// store holds, deleted ones included, once each, after every state record;
// each entry followed by its encryption blocks and then its other blocks, each
// after every block it links; and the branchable collection's entry after
// every document.
func TestDocumentsAreWrittenInTheOrderAnImportNeeds(t *testing.T) {
	_, s := openFixture(t, "encrypted")
	defer s.Close()
	want := documentIDs(t, s)

	var out bytes.Buffer
	if _, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err != nil {
		t.Fatalf("convert: %v", err)
	}

	seen := make(map[string]bool)
	var docs int
	var inDoc, pastKeys, sawColl, sawKey bool
	for _, section := range sections(t, out.Bytes()) {
		value, _ := section.value.(map[string]any)
		switch value["$dbk"] {
		case "state":
			if docs > 0 {
				t.Fatal("a state record follows a document")
			}
		case "doc":
			if sawColl {
				t.Fatal("a document follows a collection entry")
			}
			docs++
			inDoc, pastKeys = true, false
			heads, _ := value["heads"].([]any)
			if len(heads) == 0 {
				t.Fatal("a document entry names no head")
			}
		case "coll":
			sawColl, inDoc = true, false
		case nil:
			if section.cid.Defined() {
				links, err := car.BlockLinks(section.cid, section.raw)
				if err != nil {
					t.Fatalf("read block %s's links: %v", section.cid, err)
				}
				for _, link := range links {
					if !seen[link.KeyString()] {
						t.Fatalf("block %s comes before block %s it links", section.cid, link)
					}
				}
				seen[section.cid.KeyString()] = true
				_, isKey := value["key"]
				if isKey && len(value) == 1 {
					sawKey = true
					if !inDoc || pastKeys {
						t.Fatalf("encryption block %s is not right after its document's entry", section.cid)
					}
				} else if inDoc {
					pastKeys = true
				}
			}
		}
	}
	if docs != len(want) {
		t.Fatalf("the backup holds %d documents, the store %d", docs, len(want))
	}
	if !sawKey {
		t.Fatal("the backup holds no encryption block for the encrypted document")
	}
	if !sawColl {
		t.Fatal("the backup holds no entry for the branchable collection")
	}
}

// TestEncryptionKeysNeedIncludeKeys refuses to write an encrypted document's
// key into the file unless the caller allows it, and writes nothing.
func TestEncryptionKeysNeedIncludeKeys(t *testing.T) {
	_, s := openFixture(t, "encrypted")
	defer s.Close()
	var out bytes.Buffer
	_, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated})
	if err == nil || !strings.Contains(err.Error(),
		"the backup would hold plaintext encryption keys: convert with --include-keys to allow it") {
		t.Fatalf("the conversion did not refuse the plaintext keys: %v", err)
	}
	if out.Len() != 0 {
		t.Fatalf("the refused conversion wrote %d bytes", out.Len())
	}
}

// TestAUniqueCollisionIsRefused refuses the unique fixture, whose three
// documents share the value of a unique index, naming the first two once and
// writing nothing: a third holder of the value is no second clause.
func TestAUniqueCollisionIsRefused(t *testing.T) {
	_, s := openFixture(t, "unique")
	defer s.Close()
	ids := documentIDs(t, s)
	if len(ids) != 3 {
		t.Fatalf("the unique fixture holds %d documents, want 3", len(ids))
	}
	var out bytes.Buffer
	_, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	if err == nil {
		t.Fatal("the conversion accepted documents its restore could not index")
	}
	want := "collection Dup, unique index dup_code: documents " + ids[0] + " and " + ids[1] +
		" both hold \"X\""
	if !strings.Contains(err.Error(), want) {
		t.Fatalf("the refusal does not name the collision:\n got: %v\nwant: %s", err, want)
	}
	if clauses := strings.Count(err.Error(), "both hold"); clauses != 1 {
		t.Fatalf("the refusal has %d clauses for one shared value, want 1: %v", clauses, err)
	}
	if strings.Contains(err.Error(), ids[2]) {
		t.Fatalf("the refusal names the third holder, whose pair with the first is no new value: %v", err)
	}
	if out.Len() != 0 {
		t.Fatalf("the refused conversion wrote %d bytes", out.Len())
	}
}

// TestAHistoryNotWholeIsRefused takes a document's head block out of the store
// and requires the conversion to refuse, naming the document, rather than
// write a document an import could not restore.
func TestAHistoryNotWholeIsRefused(t *testing.T) {
	root, s := openFixture(t, "plain")
	var target store.DocRef
	if err := s.Documents(func(ref store.DocRef) error {
		if target.DocID == "" {
			target = ref
		}
		return nil
	}); err != nil {
		t.Fatalf("list the documents: %v", err)
	}
	heads, err := s.DocumentHeads(target.DocShortID)
	if err != nil || len(heads) == 0 {
		t.Fatalf("read document %s's heads: %v", target.DocID, err)
	}
	s.Close()
	deleteKey(t, root, append([]byte{store.BlockPrefix}, heads[0].Bytes()...))

	s, err = store.Open(root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, io.Discard, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	want := "cannot convert documents whose history is not whole: " + target.DocID
	if err == nil || !strings.Contains(err.Error(), want) {
		t.Fatalf("the conversion did not refuse the broken history:\n got: %v\nwant: %s", err, want)
	}
}

// TestAMissingEncryptionKeyIsRefused takes the encryption block out of the
// store and requires the conversion to refuse the document it belongs to.
func TestAMissingEncryptionKeyIsRefused(t *testing.T) {
	root, s := openFixture(t, "encrypted")
	var keys [][]byte
	if err := s.Scan(store.EncryptionPrefix, func(pair store.Pair) error {
		keys = append(keys, pair.Key)
		return nil
	}); err != nil {
		t.Fatalf("scan the encryption store: %v", err)
	}
	s.Close()
	if len(keys) == 0 {
		t.Fatal("the encrypted fixture holds no encryption block")
	}
	for _, key := range keys {
		deleteKey(t, root, key)
	}

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, io.Discard, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	if err == nil || !strings.Contains(err.Error(),
		"cannot convert documents whose encryption keys are missing: bae-") {
		t.Fatalf("the conversion did not refuse the missing key: %v", err)
	}
}

// deleteKey removes one key from the store at root.
func deleteKey(t *testing.T, root string, key []byte) {
	t.Helper()
	db := openWritable(t, root)
	defer db.Close()
	if err := db.Update(func(txn *badger.Txn) error { return txn.Delete(key) }); err != nil {
		t.Fatalf("delete key %x: %v", key, err)
	}
}
