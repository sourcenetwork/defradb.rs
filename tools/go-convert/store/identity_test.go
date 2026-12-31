package store

import (
	"bytes"
	"encoding/hex"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// TestANodeIdentityReadsAsGoReadsIt requires a `node-identity-key` entry to
// name the same identity whether Go wrote it typed (`secp256k1:` and the key)
// or bare, as Go wrote it before it kept the type and as `keyring add` still
// writes it, and that identity to be the one the broken fixture's Go node,
// started with the bare key, reported as its own.
func TestANodeIdentityReadsAsGoReadsIt(t *testing.T) {
	// The Rust harness's node identity 9, which fixtures.sh gives the broken
	// fixture's node.
	key, err := hex.DecodeString("2222222222222222222222222222222222222222222222220000000000000009")
	if err != nil {
		t.Fatal(err)
	}
	bare, err := nodeIdentityDID(key)
	if err != nil {
		t.Fatalf("a bare key: %v", err)
	}
	typed, err := nodeIdentityDID(append([]byte("secp256k1:"), key...))
	if err != nil {
		t.Fatalf("a typed key: %v", err)
	}
	reported, err := os.ReadFile(filepath.Join("..", "fixtures", "broken", "node-identity"))
	if err != nil {
		t.Fatal(err)
	}
	if bare != typed || bare != string(bytes.TrimSpace(reported)) {
		t.Errorf("bare %s, typed %s, the Go node reported %s", bare, typed, reported)
	}
	if _, err := nodeIdentityDID(append([]byte("ed25519:"), key[:5]...)); err == nil {
		t.Error("a key too short for its type has a DID")
	}
}

// TestABareKeyHoldingAColonStaysBare requires a bare secp256k1 key one of
// whose bytes is `:` to name the identity of that whole key, as the Rust node
// reads it, not a key cut at the colon, and a key that is none to be refused
// without naming any byte of it.
func TestABareKeyHoldingAColonStaysBare(t *testing.T) {
	key, err := hex.DecodeString("1111113a11111111111111111111111111111111111111110000000000000001")
	if err != nil {
		t.Fatal(err)
	}
	bare, err := nodeIdentityDID(key)
	if err != nil {
		t.Fatalf("a bare key holding a colon: %v", err)
	}
	typed, err := nodeIdentityDID(append([]byte("secp256k1:"), key...))
	if err != nil || bare != typed {
		t.Errorf("bare %s, typed %s: %v", bare, typed, err)
	}
	short := []byte("\x01\x02secret:\x03\x04")
	_, err = nodeIdentityDID(short)
	if err == nil || strings.Contains(err.Error(), "secret") || strings.Contains(err.Error(), "\x01") {
		t.Errorf("a key that is none: %v", err)
	}
}
