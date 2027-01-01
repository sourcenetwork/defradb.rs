// Package store reads a stopped Go node's Badger store: its blocks, its
// collection definitions and the key the store was written with.
package store

import (
	"bytes"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"strings"

	badger "github.com/dgraph-io/badger/v4"
	"github.com/ipfs/go-cid"
	"github.com/multiformats/go-multihash"
	"github.com/sourcenetwork/defradb/keyring"
)

// The rootstore's one-byte namespace prefixes, which Go's multistore wraps each
// logical store with.
const (
	SystemPrefix = 's'
	BlockPrefix  = 'b'
)

// The keyring entries this tool reads.
const (
	EncryptionKeyName = "encryption-key"
	PeerKeyName       = "peer-key"
)

// ErrNeedsReplay is a store Badger cannot open read-only because the node was
// not shut down cleanly.
var ErrNeedsReplay = errors.New("the Go store was not closed cleanly")

// Store is a stopped Go node's Badger store, open read-only.
type Store struct {
	db   *badger.DB
	keys keyring.Keyring
	root string
}

// Open opens the Go node whose root directory is root.
//
// The store is opened read-only, which it must be: Go's sequence reads seed a
// missing sequence with zero, so opening a copy read-write would change it. The
// at-rest encryption key comes from the node's file keyring, unlocked by
// DEFRA_KEYRING_SECRET as Go reads it.
func Open(root string) (*Store, error) {
	root, err := filepath.Abs(root)
	if err != nil {
		return nil, err
	}
	dataDir := filepath.Join(root, "data")
	if _, err := os.Stat(dataDir); err != nil {
		return nil, fmt.Errorf("%s is not a DefraDB node root: %w", root, err)
	}
	keys, err := openKeyring(root)
	if err != nil {
		return nil, err
	}

	options := badger.DefaultOptions(dataDir)
	options.ReadOnly = true
	// An encrypted store's newest data key older than this is rotated on open,
	// and a read-only open cannot write the new one: Badger ends the process.
	// This store is never written, so no age calls for a new key.
	options.EncryptionKeyRotationDuration = math.MaxInt64
	options.Logger = nil
	if keys != nil {
		key, err := keys.Get(EncryptionKeyName)
		switch {
		case err == nil:
			options.EncryptionKey = key
			// Badger refuses an encrypted store with no index cache, and reads
			// it far slower without one.
			options.IndexCacheSize = 100 << 20
		case errors.Is(err, keyring.ErrNotFound):
			// A node started without at-rest encryption holds no key.
		default:
			// A wrong keyring password fails here, opening an entry.
			return nil, fmt.Errorf(
				"read the at-rest encryption key (is DEFRA_KEYRING_SECRET the node's "+
					"keyring password?): %w", err)
		}
	}

	db, err := badger.Open(options)
	if err != nil {
		if isReplayRefusal(err) {
			return nil, fmt.Errorf(
				"%w: it was not shut down cleanly, so start it once with `defradb start` "+
					"and stop it cleanly, then convert it", ErrNeedsReplay)
		}
		return nil, fmt.Errorf("open %s read-only: %w", dataDir, err)
	}
	return &Store{db: db, keys: keys, root: root}, nil
}

func openKeyring(root string) (keyring.Keyring, error) {
	keysDir := filepath.Join(root, "keys")
	entries, err := os.ReadDir(keysDir)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	secret := []byte(os.Getenv("DEFRA_KEYRING_SECRET"))
	if len(secret) == 0 {
		for _, entry := range entries {
			if entry.Name() == EncryptionKeyName {
				return nil, fmt.Errorf(
					"the store is encrypted at rest and DEFRA_KEYRING_SECRET is not set: " +
						"set it to the node's keyring password")
			}
		}
	}
	return keyring.OpenFileKeyring(keysDir, secret)
}

// isReplayRefusal reports whether Badger refused the store because it holds a
// value log to replay, which only a read-write open may do.
func isReplayRefusal(err error) bool {
	return errors.Is(err, badger.ErrTruncateNeeded) ||
		strings.Contains(err.Error(), "Log truncate required")
}

// Root returns the node root the store was opened from.
func (s *Store) Root() string { return s.root }

// Close releases the store's lock.
func (s *Store) Close() error { return s.db.Close() }

// A Pair is one raw rootstore key and its value.
type Pair struct {
	Key   []byte
	Value []byte
}

// Scan calls visit for every key under the single-byte prefix, in key order.
func (s *Store) Scan(prefix byte, visit func(Pair) error) error {
	return s.db.View(func(txn *badger.Txn) error {
		options := badger.DefaultIteratorOptions
		options.Prefix = []byte{prefix}
		it := txn.NewIterator(options)
		defer it.Close()
		for it.Rewind(); it.ValidForPrefix([]byte{prefix}); it.Next() {
			item := it.Item()
			key := item.KeyCopy(nil)
			value, err := item.ValueCopy(nil)
			if err != nil {
				return err
			}
			if err := visit(Pair{Key: key, Value: value}); err != nil {
				return err
			}
		}
		return nil
	})
}

// verify refuses bytes that do not hash to their CID.
func verify(c cid.Cid, raw []byte) error {
	if c.Version() != 1 || c.Type() != cid.DagCBOR {
		return fmt.Errorf("block %s is not a CIDv1 DAG-CBOR block", c)
	}
	digest, err := multihash.Sum(raw, multihash.SHA2_256, -1)
	if err != nil {
		return err
	}
	if !bytes.Equal([]byte(c.Hash()), digest) {
		return fmt.Errorf("block %s does not hash to its bytes", c)
	}
	return nil
}

// prefixEnd returns the key one past prev, the way corekv's chunk store
// advances a chunk key: increment the last byte that carries and drop the bytes
// that wrapped.
func prefixEnd(prev []byte) []byte {
	end := append([]byte(nil), prev...)
	for i := len(end) - 1; i >= 0; i-- {
		end[i]++
		if end[i] != 0 {
			return end[:i+1]
		}
	}
	return end
}

// ErrMissingBlock is a block the store does not hold.
var ErrMissingBlock = errors.New("not in the store")

// ReadBlock returns the whole bytes of the block the CID names.
//
// The lookup is a prefix scan, so it reads a block a value-size-limited store
// chunked as readily as one it stored whole.
func (s *Store) ReadBlock(c cid.Cid) ([]byte, error) {
	return s.readFrom(BlockPrefix, c)
}

// readFrom reads the block the CID names from the block store under the
// namespace byte.
func (s *Store) readFrom(namespace byte, c cid.Cid) ([]byte, error) {
	prefix := append([]byte{namespace}, c.Bytes()...)
	var chunks [][]byte
	var lastKey []byte
	err := s.ScanPrefix(prefix, func(pair Pair) error {
		key := pair.Key
		if len(key) > len(prefix) {
			if lastKey != nil && !bytes.Equal(prefixEnd(lastKey), key) {
				return fmt.Errorf("chunked block %s is incomplete: chunk %x follows a gap",
					c, key[len(prefix):])
			}
			lastKey = append([]byte(nil), key...)
		}
		chunks = append(chunks, pair.Value)
		return nil
	})
	if err != nil {
		return nil, err
	}
	if len(chunks) == 0 {
		return nil, fmt.Errorf("block %s is %w", c, ErrMissingBlock)
	}
	whole := bytes.Join(chunks, nil)
	if err := verify(c, whole); err != nil {
		return nil, fmt.Errorf("block %s is damaged: %w", c, err)
	}
	return whole, nil
}

// get returns the value of one key, or nil when the store has none.
func (s *Store) get(key []byte) ([]byte, error) {
	var value []byte
	err := s.db.View(func(txn *badger.Txn) error {
		item, err := txn.Get(key)
		if errors.Is(err, badger.ErrKeyNotFound) {
			return nil
		}
		if err != nil {
			return err
		}
		value, err = item.ValueCopy(nil)
		return err
	})
	return value, err
}

// ScanPrefix calls visit for every key that starts with prefix, in key order.
func (s *Store) ScanPrefix(prefix []byte, visit func(Pair) error) error {
	return s.db.View(func(txn *badger.Txn) error {
		options := badger.DefaultIteratorOptions
		options.Prefix = prefix
		it := txn.NewIterator(options)
		defer it.Close()
		for it.Rewind(); it.ValidForPrefix(prefix); it.Next() {
			item := it.Item()
			key := item.KeyCopy(nil)
			value, err := item.ValueCopy(nil)
			if err != nil {
				return err
			}
			if err := visit(Pair{Key: key, Value: value}); err != nil {
				return err
			}
		}
		return nil
	})
}
