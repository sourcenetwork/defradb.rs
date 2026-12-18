package store

import (
	"errors"
	"fmt"

	libp2pcrypto "github.com/libp2p/go-libp2p/core/crypto"
	"github.com/libp2p/go-libp2p/core/peer"
	"github.com/sourcenetwork/defradb/keyring"
)

// PeerID returns the libp2p peer ID the node's peer key names.
//
// Go stores the peer key as an Ed25519 private key and builds the node's host
// from it, so the peer ID is libp2p's own derivation: asking libp2p keeps the
// header's `node` the ID the Go node reported.
func (s *Store) PeerID() (string, error) {
	if s.keys == nil {
		return "", nil
	}
	key, err := s.keys.Get(PeerKeyName)
	if errors.Is(err, keyring.ErrNotFound) {
		// A node root whose keyring holds no peer key: the header carries no
		// node, and the backup is otherwise whole.
		return "", nil
	}
	if err != nil {
		// A wrong keyring password fails here, opening the entry.
		return "", fmt.Errorf(
			"read the peer key (is DEFRA_KEYRING_SECRET the node's keyring password?): %w", err)
	}
	return peerIDOf(key)
}

func peerIDOf(key []byte) (string, error) {
	private, err := libp2pcrypto.UnmarshalEd25519PrivateKey(key)
	if err != nil {
		return "", fmt.Errorf("the peer key is not an Ed25519 private key: %w", err)
	}
	id, err := peer.IDFromPrivateKey(private)
	if err != nil {
		return "", err
	}
	return id.String(), nil
}
