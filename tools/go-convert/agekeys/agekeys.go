// Package agekeys sets the age of a stopped Go node's data keys, so a test can
// convert a store older than Badger's key rotation period. It writes the store,
// which the converter never does, so only tests use it and no release holds it.
package agekeys

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	badger "github.com/dgraph-io/badger/v4"
	"github.com/dgraph-io/badger/v4/pb"
	"github.com/sourcenetwork/defradb/keyring"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// Age rewrites the key registry of the encrypted-at-rest node rooted at root so
// that every data key was created age ago, and requires the registry on disk to
// say so. It answers how old they are by the time the registry on disk holds, for
// the caller to hold against what it needs.
// The keyring is unlocked with DEFRA_KEYRING_SECRET, as the node reads it.
func Age(root string, age time.Duration) (time.Duration, error) {
	keys, err := keyring.OpenFileKeyring(filepath.Join(root, "keys"),
		[]byte(os.Getenv("DEFRA_KEYRING_SECRET")))
	if err != nil {
		return 0, fmt.Errorf("open the keyring: %w", err)
	}
	key, err := keys.Get(store.EncryptionKeyName)
	if err != nil {
		return 0, fmt.Errorf("read the at-rest key: %w", err)
	}
	options := badger.KeyRegistryOptions{
		Dir:           filepath.Join(root, "data"),
		ReadOnly:      true,
		EncryptionKey: key,
	}
	registry, dataKeys, err := readDataKeys(options)
	if err != nil {
		return 0, err
	}
	if len(dataKeys) == 0 {
		return 0, errors.New("the store holds no data key to age")
	}
	created := time.Now().Add(-age).Unix()
	for _, dataKey := range dataKeys {
		dataKey.CreatedAt = created
	}
	if err := badger.WriteKeyRegistry(registry, options); err != nil {
		return 0, fmt.Errorf("write the key registry: %w", err)
	}
	// A store that kept its own ages would let a test of an old key pass on a
	// new one, so read them back from disk.
	_, written, err := readDataKeys(options)
	if err != nil {
		return 0, err
	}
	if len(written) != len(dataKeys) {
		return 0, fmt.Errorf("the key registry holds %d data keys after ageing %d",
			len(written), len(dataKeys))
	}
	for _, dataKey := range written {
		if dataKey.CreatedAt != created {
			return 0, fmt.Errorf("data key %d was created at %d after ageing it to %d",
				dataKey.KeyId, dataKey.CreatedAt, created)
		}
	}
	return time.Since(time.Unix(written[0].CreatedAt, 0)), nil
}

// readDataKeys reads the key registry from disk, with every data key it holds.
func readDataKeys(options badger.KeyRegistryOptions) (*badger.KeyRegistry, []*pb.DataKey, error) {
	registry, err := badger.OpenKeyRegistry(options)
	if err != nil {
		return nil, nil, fmt.Errorf("open the key registry: %w", err)
	}
	var dataKeys []*pb.DataKey
	// Data key IDs count up from 1 (0 stands for plain text), and DataKey's one
	// error is an ID the registry does not hold.
	for id := uint64(1); ; id++ {
		dataKey, err := registry.DataKey(id)
		if err != nil {
			return registry, dataKeys, nil
		}
		dataKeys = append(dataKeys, dataKey)
	}
}
