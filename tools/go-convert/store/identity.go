package store

import (
	"bytes"
	"errors"
	"fmt"

	"github.com/sourcenetwork/defradb/crypto"
	"github.com/sourcenetwork/defradb/keyring"
)

// NodeIdentityKeyName is the keyring entry Go keeps the node's own identity
// under, and the one a Rust node started on the same keyring reads as its own.
const NodeIdentityKeyName = "node-identity-key"

// NodeIdentity returns the DID of the node's own identity, from the key its
// keyring holds, or "" when the node has no keyring or its keyring holds no
// node identity.
func (s *Store) NodeIdentity() (string, error) {
	if s.keys == nil {
		return "", nil
	}
	stored, err := s.keys.Get(NodeIdentityKeyName)
	if errors.Is(err, keyring.ErrNotFound) {
		return "", nil
	}
	if err != nil {
		// A wrong keyring password fails here, opening the entry.
		return "", fmt.Errorf(
			"read the node identity (is DEFRA_KEYRING_SECRET the node's keyring password?): %w", err)
	}
	return nodeIdentityDID(stored)
}

// nodeIdentityDID is the DID of the identity a `node-identity-key` entry
// holds: the key type, `:`, and the private key, as Go keeps it, or a bare
// secp256k1 private key, as Go wrote it before it kept the type and as
// `keyring add` still writes it. As the Rust node reads the entry, only a
// key type it names is taken as a prefix, so a bare key one of whose bytes is
// `:` stays bare; no byte of the key is ever named in an error.
func nodeIdentityDID(stored []byte) (string, error) {
	keyType, key := crypto.KeyTypeSecp256k1, stored
	if prefix, rest, typed := bytes.Cut(stored, []byte(":")); typed {
		switch named := crypto.KeyType(prefix); named {
		case crypto.KeyTypeSecp256k1, crypto.KeyTypeSecp256r1, crypto.KeyTypeEd25519:
			keyType, key = named, rest
		}
	}
	private, err := crypto.PrivateKeyFromBytes(keyType, key)
	if err != nil {
		return "", fmt.Errorf("the node identity is not a %s private key", keyType)
	}
	did, err := private.GetPublic().DID()
	if err != nil {
		return "", fmt.Errorf("the node identity has no DID: %w", err)
	}
	return did, nil
}
