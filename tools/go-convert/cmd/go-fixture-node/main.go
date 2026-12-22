// Command go-fixture-node runs a Go DefraDB node whose block store chunks
// values, which the Go CLI cannot set: `defradb start` always writes each block
// whole, and a chunked block store is what a value-size-limited node writes.
//
// It exists so a converter fixture can hold a real Go store whose blocks are
// chunk sequences, filled through the node's own HTTP API exactly as any other
// fixture is. It sets up its keyring the way `defradb start` does, so the store
// is encrypted at rest with the same key layout. The node listens on --address
// and stops cleanly on SIGINT or SIGTERM.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	acpIdentity "github.com/sourcenetwork/defradb/acp/identity"
	"github.com/sourcenetwork/defradb/client/options"
	"github.com/sourcenetwork/defradb/crypto"
	"github.com/sourcenetwork/defradb/keyring"
	"github.com/sourcenetwork/defradb/node"
)

// The keyring entries `defradb start` creates, under the same names.
const (
	peerKeyName                 = "peer-key"
	encryptionKeyName           = "encryption-key"
	searchableEncryptionKeyName = "searchable-encryption-key"
	nodeIdentityKeyName         = "node-identity-key"
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
}

func run() error {
	root := flag.String("rootdir", "", "the node's root directory")
	address := flag.String("address", "127.0.0.1:19181", "the HTTP API's address")
	p2pAddress := flag.String("p2paddr", "/ip4/127.0.0.1/tcp/19171", "the P2P listen address")
	chunkSize := flag.Int("chunk-size", 64, "the block store's chunk size in bytes")
	flag.Parse()
	if *root == "" {
		return errors.New("pass --rootdir")
	}

	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGINT, syscall.SIGTERM)
	defer signal.Stop(stop)

	keys, err := openKeyring(*root)
	if err != nil {
		return err
	}
	peerKey, err := peerKeyOf(keys)
	if err != nil {
		return err
	}
	encryptionKey, err := aesKeyOf(keys, encryptionKeyName)
	if err != nil {
		return err
	}
	seKey, err := aesKeyOf(keys, searchableEncryptionKeyName)
	if err != nil {
		return err
	}
	identity, err := identityOf(keys)
	if err != nil {
		return err
	}

	opts := options.Node().SetEnableDevelopment(true)
	// The CLI resolves `datastore.path` against the root directory, and puts
	// both ACP stores at the root; this mirrors that layout.
	opts.Store().
		SetType(options.NodeBadgerStore).
		SetPath(filepath.Join(*root, "data")).
		SetBadgerEncryptionKey(encryptionKey)
	opts.DocumentACP().SetType(options.NodeLocalDocumentACPType).
		SetPath(*root)
	opts.NodeACP().SetPath(*root)
	opts.DB().
		SetChunkSize(*chunkSize).
		SetSearchableEncryptionKey(seKey).
		SetNodeIdentity(identity).
		SetEnableSigning(true)
	opts.P2P().SetListenAddresses(*p2pAddress).SetPrivateKey(peerKey)
	opts.HTTP().SetAddress(*address)

	n, err := node.New(context.Background(), opts)
	if err != nil {
		return err
	}
	if err := n.Start(context.Background()); err != nil {
		return err
	}
	fmt.Printf("listening on %s with a %d byte chunk size\n", *address, *chunkSize)

	<-stop
	closeCtx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	return n.Close(closeCtx)
}

// openKeyring opens the node's file keyring the way `defradb start` does: the
// password comes from DEFRA_KEYRING_SECRET.
func openKeyring(root string) (keyring.Keyring, error) {
	path := filepath.Join(root, "keys")
	if err := os.MkdirAll(path, 0o755); err != nil {
		return nil, err
	}
	secret := []byte(os.Getenv("DEFRA_KEYRING_SECRET"))
	if len(secret) == 0 {
		return nil, errors.New("DEFRA_KEYRING_SECRET is not set")
	}
	return keyring.OpenFileKeyring(path, secret)
}

// peerKeyOf returns the node's Ed25519 peer key, making one when the keyring
// holds none.
func peerKeyOf(keys keyring.Keyring) ([]byte, error) {
	key, err := keys.Get(peerKeyName)
	if err == nil {
		return key, nil
	}
	if !errors.Is(err, keyring.ErrNotFound) {
		return nil, err
	}
	key, err = crypto.GenerateEd25519()
	if err != nil {
		return nil, err
	}
	return key, keys.Set(peerKeyName, key)
}

// aesKeyOf returns a 32-byte key from the keyring, making one when it holds
// none.
func aesKeyOf(keys keyring.Keyring, name string) ([]byte, error) {
	key, err := keys.Get(name)
	if err == nil {
		return key, nil
	}
	if !errors.Is(err, keyring.ErrNotFound) {
		return nil, err
	}
	key, err = crypto.GenerateAES256()
	if err != nil {
		return nil, err
	}
	return key, keys.Set(name, key)
}

// identityOf returns the node's identity, making one when the keyring holds
// none, in the keyring's own `<type>:<raw key>` form.
func identityOf(keys keyring.Keyring) (acpIdentity.FullIdentity, error) {
	stored, err := keys.Get(nodeIdentityKeyName)
	if err == nil {
		parts := strings.SplitN(string(stored), ":", 2)
		if len(parts) != 2 {
			return nil, fmt.Errorf("the node identity is not <type>:<key>: %q", stored)
		}
		private, err := crypto.PrivateKeyFromBytes(crypto.KeyType(parts[0]), []byte(parts[1]))
		if err != nil {
			return nil, err
		}
		return acpIdentity.FromPrivateKey(private)
	}
	if !errors.Is(err, keyring.ErrNotFound) {
		return nil, err
	}
	identity, err := acpIdentity.Generate(crypto.KeyTypeSecp256k1)
	if err != nil {
		return nil, err
	}
	stored = append([]byte(crypto.KeyTypeSecp256k1+":"), identity.PrivateKey().Raw()...)
	return identity, keys.Set(nodeIdentityKeyName, stored)
}
