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
	"github.com/sourcenetwork/defradb/keyring"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// Age rewrites the key registry of the encrypted-at-rest node rooted at root so
// that every data key was created age ago. The keyring is unlocked with
// DEFRA_KEYRING_SECRET, as the node reads it.
func Age(root string, age time.Duration) error {
	keys, err := keyring.OpenFileKeyring(filepath.Join(root, "keys"),
		[]byte(os.Getenv("DEFRA_KEYRING_SECRET")))
	if err != nil {
		return fmt.Errorf("open the keyring: %w", err)
	}
	key, err := keys.Get(store.EncryptionKeyName)
	if err != nil {
		return fmt.Errorf("read the at-rest key: %w", err)
	}
	options := badger.KeyRegistryOptions{
		Dir:           filepath.Join(root, "data"),
		ReadOnly:      true,
		EncryptionKey: key,
	}
	registry, err := badger.OpenKeyRegistry(options)
	if err != nil {
		return fmt.Errorf("open the key registry: %w", err)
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
		return errors.New("the store holds no data key to age")
	}
	if err := badger.WriteKeyRegistry(registry, options); err != nil {
		return fmt.Errorf("write the key registry: %w", err)
	}
	return nil
}
