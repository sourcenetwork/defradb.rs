package convert_test

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	badger "github.com/dgraph-io/badger/v4"
	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
	"github.com/sourcenetwork/defradb/keyring"
)

// TestChunkedFixtureReassemblesEveryBlock converts the store a
// value-size-limited node wrote and requires every block to survive, the
// chunked ones included: the converter reads each block by its CID, so a store
// that split blocks into chunk sequences must give back the same archive.
func TestChunkedFixtureReassemblesEveryBlock(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "chunked")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the archived node: %v", err)
	}
	defer s.Close()

	chunked := chunkedBlocks(t, s)
	if len(chunked) == 0 {
		t.Fatal("the chunked fixture holds no chunked block: it does not exercise reassembly")
	}

	chunkedDir := filepath.Join(t.TempDir(), "chunked")
	copyTree(t, root, chunkedDir)
	// A chunked block's chunks must be consecutive; dropping one leaves a gap,
	// which is what a store that lost a chunk holds.
	dropChunk(t, chunkedDir, chunked[0])

	damaged, err := store.Open(chunkedDir)
	if err != nil {
		t.Fatalf("open the damaged copy: %v", err)
	}
	defer damaged.Close()
	if _, err := damaged.ReadBlock(chunked[0]); err == nil {
		t.Fatalf("block %s read back whole after a chunk was dropped", chunked[0])
	} else if !strings.Contains(err.Error(), "incomplete") {
		t.Fatalf("a dropped chunk was refused unhelpfully: %v", err)
	}
}

// TestAnEncryptedStoreOlderThanTheKeyRotationConverts requires a store whose
// newest data key is older than Badger's rotation period to convert, with its
// key registry untouched.
//
// Badger rotates such a key on open and cannot write the new one read-only, so
// it calls log.Fatalf: a regression does not report this test as failed, it
// ends the whole test binary with "invalid argument".
func TestAnEncryptedStoreOlderThanTheKeyRotationConverts(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "encrypted")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	// The fixture's key ages on its own, but a regenerated fixture's is new.
	ageDataKeys(t, root, 2*badger.DefaultOptions("").EncryptionKeyRotationDuration)
	registry := filepath.Join(root, "data", badger.KeyRegistryFileName)
	aged, err := os.ReadFile(registry)
	if err != nil {
		t.Fatalf("read the key registry: %v", err)
	}

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the archived node: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	options := convert.Options{Created: fixtureCreated, IncludeKeys: true}
	if _, err := convert.Run(s, &out, options); err != nil {
		t.Fatalf("convert: %v", err)
	}

	committed, err := os.ReadFile(filepath.Join(dir, "store.car"))
	if err != nil {
		t.Fatalf("read the committed backup: %v", err)
	}
	if !bytes.Equal(out.Bytes(), committed) {
		t.Fatalf("the backup differs from the committed one: %d bytes, %d committed",
			out.Len(), len(committed))
	}
	after, err := os.ReadFile(registry)
	if err != nil {
		t.Fatalf("read the key registry: %v", err)
	}
	if !bytes.Equal(after, aged) {
		t.Fatal("the conversion changed the store's key registry")
	}
}

// TestOpenRefusals says why a store the converter cannot read is refused,
// before it writes any file.
func TestOpenRefusals(t *testing.T) {
	t.Run("a directory that is not a node root", func(t *testing.T) {
		dir := t.TempDir()
		_, err := store.Open(dir)
		if err == nil {
			t.Fatal("a directory holding no store opened")
		}
		if !strings.Contains(err.Error(), "is not a DefraDB node root") {
			t.Fatalf("unexpected refusal: %v", err)
		}
	})

	t.Run("an encrypted store without its keyring password", func(t *testing.T) {
		dir := filepath.Join("..", "fixtures", "encrypted")
		root := extract(t, filepath.Join(dir, "node.tar.zst"))
		t.Setenv("DEFRA_KEYRING_SECRET", "")

		_, err := store.Open(root)
		if err == nil {
			t.Fatal("a store encrypted at rest opened without its password")
		}
		if !strings.Contains(err.Error(), "DEFRA_KEYRING_SECRET") {
			t.Fatalf("unexpected refusal: %v", err)
		}
		if !strings.Contains(err.Error(), "encrypted at rest") {
			t.Fatalf("the refusal does not say the store is encrypted: %v", err)
		}
	})

	t.Run("a root that holds no collection", func(t *testing.T) {
		dir := filepath.Join("..", "fixtures", "plain")
		root := extract(t, filepath.Join(dir, "node.tar.zst"))
		setSecret(t, dir)
		// A node root whose systemstore holds nothing is a store no node ever
		// wrote a collection to.
		empty := filepath.Join(t.TempDir(), "empty")
		copyTree(t, root, empty)
		clearSystemstore(t, empty)

		s, err := store.Open(empty)
		if err != nil {
			t.Fatalf("open the emptied store: %v", err)
		}
		defer s.Close()
		versions, err := s.Collections()
		if err != nil {
			t.Fatalf("read the collections: %v", err)
		}
		if len(versions) != 0 {
			t.Fatalf("the emptied store still holds %d collection versions", len(versions))
		}
		_, err = convert.Run(s, &bytes.Buffer{}, convert.Options{})
		if err == nil {
			t.Fatal("a store holding no collection converted")
		}
		if !strings.Contains(err.Error(), "holds no collection") {
			t.Fatalf("unexpected refusal: %v", err)
		}
	})
}

// setSecret points DEFRA_KEYRING_SECRET at the fixture's own password.
func setSecret(t *testing.T, dir string) {
	t.Helper()
	secret, err := os.ReadFile(filepath.Join(dir, "secret"))
	if err != nil {
		t.Fatalf("read the fixture's secret: %v", err)
	}
	t.Setenv("DEFRA_KEYRING_SECRET", string(bytes.TrimSpace(secret)))
}

// ageDataKeys rewrites the key registry of the node root so that every data
// key was created age ago.
func ageDataKeys(t *testing.T, root string, age time.Duration) {
	t.Helper()
	keys, err := keyring.OpenFileKeyring(filepath.Join(root, "keys"),
		[]byte(os.Getenv("DEFRA_KEYRING_SECRET")))
	if err != nil {
		t.Fatalf("open the keyring: %v", err)
	}
	key, err := keys.Get(store.EncryptionKeyName)
	if err != nil {
		t.Fatalf("read the at-rest key: %v", err)
	}
	options := badger.KeyRegistryOptions{
		Dir:           filepath.Join(root, "data"),
		ReadOnly:      true,
		EncryptionKey: key,
	}
	registry, err := badger.OpenKeyRegistry(options)
	if err != nil {
		t.Fatalf("open the key registry: %v", err)
	}
	created := time.Now().Add(-age).Unix()
	// Data key IDs count up from 1 (0 stands for plain text), and DataKey's one
	// error is an ID the registry does not hold.
	id := uint64(1)
	for ; ; id++ {
		dataKey, err := registry.DataKey(id)
		if err != nil {
			break
		}
		dataKey.CreatedAt = created
	}
	if id == 1 {
		t.Fatal("the store holds no data key to age")
	}
	if err := badger.WriteKeyRegistry(registry, options); err != nil {
		t.Fatalf("write the key registry: %v", err)
	}
}

// chunkedBlocks returns the CIDs of the fixture's blocks the store split into
// several chunks, by how many keys each holds.
func chunkedBlocks(t *testing.T, s *store.Store) []cid.Cid {
	t.Helper()
	chunks := map[string]int{}
	var order []cid.Cid
	err := s.Scan('b', func(pair store.Pair) error {
		key := pair.Key[1:]
		_, c, err := cid.CidFromBytes(key)
		if err != nil {
			return err
		}
		id := c.String()
		if _, seen := chunks[id]; !seen {
			order = append(order, c)
		}
		chunks[id]++
		return nil
	})
	if err != nil {
		t.Fatalf("scan the blockstore: %v", err)
	}
	var split []cid.Cid
	for _, c := range order {
		if chunks[c.String()] > 1 {
			split = append(split, c)
		}
	}
	return split
}

// openWritable opens the fixture's store the way a node does, so a test can
// take a chunk away from it.
func openWritable(t *testing.T, root string) *badger.DB {
	t.Helper()
	options := badger.DefaultOptions(filepath.Join(root, "data"))
	options.Logger = nil
	keys, err := keyring.OpenFileKeyring(filepath.Join(root, "keys"),
		[]byte(os.Getenv("DEFRA_KEYRING_SECRET")))
	if err != nil {
		t.Fatalf("open the keyring: %v", err)
	}
	if key, err := keys.Get("encryption-key"); err == nil {
		options.EncryptionKey = key
		options.IndexCacheSize = 100 << 20
	} else if !errors.Is(err, keyring.ErrNotFound) {
		t.Fatalf("read the at-rest key: %v", err)
	}
	db, err := badger.Open(options)
	if err != nil {
		t.Fatalf("open the store read-write: %v", err)
	}
	return db
}

// dropChunk deletes the middle chunk of the block c.
func dropChunk(t *testing.T, root string, c cid.Cid) {
	t.Helper()
	db := openWritable(t, root)
	defer db.Close()
	prefix := append([]byte{'b'}, c.Bytes()...)
	var keys [][]byte
	if err := db.View(func(txn *badger.Txn) error {
		options := badger.DefaultIteratorOptions
		options.Prefix = prefix
		it := txn.NewIterator(options)
		defer it.Close()
		for it.Rewind(); it.ValidForPrefix(prefix); it.Next() {
			keys = append(keys, it.Item().KeyCopy(nil))
		}
		return nil
	}); err != nil {
		t.Fatalf("list the block's chunks: %v", err)
	}
	if len(keys) < 3 {
		t.Fatalf("block %s has %d chunks, too few to drop a middle one", c, len(keys))
	}
	middle := keys[len(keys)/2]
	if err := db.Update(func(txn *badger.Txn) error {
		return txn.Delete(middle)
	}); err != nil {
		t.Fatalf("drop chunk %x: %v", middle, err)
	}
}

// clearSystemstore removes every systemstore key from the store at root.
func clearSystemstore(t *testing.T, root string) {
	t.Helper()
	db := openWritable(t, root)
	defer db.Close()
	var keys [][]byte
	if err := db.View(func(txn *badger.Txn) error {
		options := badger.DefaultIteratorOptions
		options.Prefix = []byte{'s'}
		it := txn.NewIterator(options)
		defer it.Close()
		for it.Rewind(); it.ValidForPrefix([]byte{'s'}); it.Next() {
			keys = append(keys, it.Item().KeyCopy(nil))
		}
		return nil
	}); err != nil {
		t.Fatalf("list the systemstore: %v", err)
	}
	if len(keys) == 0 {
		t.Fatal("the fixture's systemstore is already empty")
	}
	if err := db.Update(func(txn *badger.Txn) error {
		for _, key := range keys {
			if err := txn.Delete(key); err != nil {
				return err
			}
		}
		return nil
	}); err != nil {
		t.Fatalf("empty the systemstore: %v", err)
	}
}

// copyTree copies the directory at src to dst, which must not exist.
func copyTree(t *testing.T, src, dst string) {
	t.Helper()
	err := filepath.Walk(src, func(path string, info os.FileInfo, err error) error {
		if err != nil {
			return err
		}
		relative, err := filepath.Rel(src, path)
		if err != nil {
			return err
		}
		target := filepath.Join(dst, relative)
		if info.IsDir() {
			return os.MkdirAll(target, 0o755)
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return errors.New("a fixture holds no symlink")
		}
		bytes, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		return os.WriteFile(target, bytes, info.Mode().Perm())
	})
	if err != nil {
		t.Fatalf("copy %s to %s: %v", src, dst, err)
	}
}

// TestPeerIDIsOmittedWithoutAPeerKey requires a node root whose keyring holds
// no peer key to convert with no `node` in its header, and a keyring it cannot
// open to be an error rather than a silent omission: the backup would otherwise
// claim a node that is not the one it came from.
func TestPeerIDIsOmittedWithoutAPeerKey(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	// A keyring that cannot be opened must not read as a node with no
	// identity: the backup would carry no node and claim a store it cannot
	// vouch for. The plain store opens without its keyring, so this reaches
	// the peer-key read and answers with the password to check.
	t.Setenv("DEFRA_KEYRING_SECRET", "not the node's password")
	if wrong, err := store.Open(root); err != nil {
		t.Fatalf("open the fixture under a wrong password: %v", err)
	} else {
		defer wrong.Close()
		if _, err := wrong.PeerID(); err == nil {
			t.Fatal("a wrong keyring password read as a node with no peer ID")
		} else if !strings.Contains(err.Error(), "DEFRA_KEYRING_SECRET") {
			t.Fatalf("a wrong password was refused without saying so: %v", err)
		}
	}

	// The plain fixture's keyring holds a peer key, so the header names its
	// node: that is the case the omitted one must differ from.
	setSecret(t, dir)
	if s, err := store.Open(root); err != nil {
		t.Fatalf("open the fixture: %v", err)
	} else {
		defer s.Close()
		if id, err := s.PeerID(); err != nil || id == "" {
			t.Fatalf("a node with a peer key answered %q, %v", id, err)
		}
	}

	// A keyring holding no peer key is a node root this tool can still carry
	// collections from: the header names no node, and nothing else changes.
	// The peer key is the only entry removed, so the keyring opens and the
	// missing entry is the one the fallback is for.
	keyless := filepath.Join(t.TempDir(), "peer-key-less")
	copyTree(t, root, keyless)
	if err := os.Remove(filepath.Join(keyless, "keys", "peer-key")); err != nil {
		t.Fatalf("remove the peer key: %v", err)
	}
	clean, err := store.Open(keyless)
	if err != nil {
		t.Fatalf("open the fixture with no peer key: %v", err)
	}
	defer clean.Close()
	if id, err := clean.PeerID(); err != nil || id != "" {
		t.Fatalf("a node with no peer key answered %q, %v", id, err)
	}
}

func TestWrongPasswordIsRefusedPlainly(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "encrypted")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	t.Setenv("DEFRA_KEYRING_SECRET", "not the node's password")

	_, err := store.Open(root)
	if err == nil {
		t.Fatal("a store encrypted at rest opened under the wrong password")
	}
	if !strings.Contains(err.Error(), "is DEFRA_KEYRING_SECRET the node's keyring password?") {
		t.Fatalf("a wrong password was refused without saying so: %v", err)
	}
}

// appendAReplay returns a copy of the node root at root whose memtable log has
// bytes past its last entry, which is what a node killed before flushing its
// writes leaves: Badger will not open it read-only, because the log needs
// replaying.
//
// A cleanly closed node has no memtable log at all (closing flushes it), so the
// log is made the way a running node holds one: written to, and copied out
// while the store is still open.
func appendAReplay(t *testing.T, root string) string {
	t.Helper()
	unclean := filepath.Join(t.TempDir(), "unclean")
	copyTree(t, root, unclean)

	db := openWritable(t, unclean)
	if err := db.Update(func(txn *badger.Txn) error {
		return txn.Set([]byte("zz-replay-probe"), []byte("v"))
	}); err != nil {
		db.Close()
		t.Fatalf("write to the store: %v", err)
	}
	// Copied while open: closing the store flushes the log away.
	live := filepath.Join(t.TempDir(), "live")
	copyTree(t, filepath.Join(unclean, "data"), filepath.Join(live, "data"))
	copyTree(t, filepath.Join(unclean, "keys"), filepath.Join(live, "keys"))
	db.Close()

	data := filepath.Join(live, "data")
	entries, err := os.ReadDir(data)
	if err != nil {
		t.Fatalf("read %s: %v", data, err)
	}
	var log string
	for _, entry := range entries {
		if filepath.Ext(entry.Name()) == ".mem" {
			log = filepath.Join(data, entry.Name())
		}
	}
	if log == "" {
		t.Fatalf("%s holds no memtable log: a copy taken while the store was open holds one", data)
	}
	file, err := os.OpenFile(log, os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatalf("open %s: %v", log, err)
	}
	// Zero bytes past the last entry: the replay stops at the last whole entry
	// and finds the log longer than it read.
	if _, err := file.Write(make([]byte, 4096)); err != nil {
		file.Close()
		t.Fatalf("append to %s: %v", log, err)
	}
	if err := file.Close(); err != nil {
		t.Fatalf("close %s: %v", log, err)
	}
	return live
}

// plainVersion returns a version of the plain fixture's collection, from its
// store, for a test to change and write back under the same key.
func plainVersion(t *testing.T, root string) client.CollectionVersion {
	t.Helper()
	held := versionsOf(t, root)
	if len(held) == 0 {
		t.Fatal("the fixture holds no version")
	}
	return held[0]
}

// versionsOf reads a node root's collection versions as its store holds them.
func versionsOf(t *testing.T, root string) []client.CollectionVersion {
	t.Helper()
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open %s: %v", root, err)
	}
	defer s.Close()
	versions, err := s.Collections()
	if err != nil {
		t.Fatalf("read %s's collections: %v", root, err)
	}
	return versions
}

// writeVersion stores a collection version under the key a node would write it
// under, replacing the one there, so a test can give a store a version it wrote
// no fixture for.
func writeVersion(t *testing.T, root string, version client.CollectionVersion) {
	t.Helper()
	encoded, err := json.Marshal(version)
	if err != nil {
		t.Fatalf("encode the version: %v", err)
	}
	db := openWritable(t, root)
	defer db.Close()
	key := append([]byte{'s'}, "/collection/id/"+version.VersionID...)
	if err := db.Update(func(txn *badger.Txn) error { return txn.Set(key, encoded) }); err != nil {
		t.Fatalf("write the version: %v", err)
	}
}
