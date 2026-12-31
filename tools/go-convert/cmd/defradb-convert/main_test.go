package main

import (
	"archive/tar"
	"bytes"
	"errors"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/klauspost/compress/zstd"
)

// TestAnExplicitZeroStampIsKept requires `--created 0` to stamp the backup with
// the Unix epoch rather than the current time: two conversions a moment apart
// must be the same bytes. An omitted flag still takes the time of the run, so
// the two conversions differ, which is what makes the equal pair mean the flag
// was honoured rather than that nothing was stamped at all.
func TestAnExplicitZeroStampIsKept(t *testing.T) {
	dir := filepath.Join("..", "..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	secret, err := os.ReadFile(filepath.Join(dir, "secret"))
	if err != nil {
		t.Fatalf("read the fixture's secret: %v", err)
	}
	t.Setenv("DEFRA_KEYRING_SECRET", strings.TrimSpace(string(secret)))

	stamped := func(args ...string) []byte {
		t.Helper()
		out := filepath.Join(t.TempDir(), "backup.car")
		if err := run(append([]string{root, "-o", out, "--include-keys"}, args...)); err != nil {
			t.Fatalf("convert with %v: %v", args, err)
		}
		bytes, err := os.ReadFile(out)
		if err != nil {
			t.Fatalf("read %s: %v", out, err)
		}
		return bytes
	}

	if first, second := stamped("--created", "0"), stamped("--created", "0"); !bytes.Equal(first, second) {
		t.Fatal("two conversions with --created 0 differ: the zero was replaced with the time of the run")
	}
	if bytes.Equal(stamped(), stamped("--created", "0")) {
		t.Fatal("a conversion with no --created matches one with --created 0: the zero was not kept")
	}
}

// TestTheLockFlagConvertsAStoreItWouldRefuse requires the broken fixture,
// which the CLI refuses by default, to convert with --lock-broken-access to
// the committed backup, and the CLI to print every object it locked.
func TestTheLockFlagConvertsAStoreItWouldRefuse(t *testing.T) {
	dir := filepath.Join("..", "..", "fixtures", "broken")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	secret, err := os.ReadFile(filepath.Join(dir, "secret"))
	if err != nil {
		t.Fatalf("read the fixture's secret: %v", err)
	}
	t.Setenv("DEFRA_KEYRING_SECRET", strings.TrimSpace(string(secret)))
	out := filepath.Join(t.TempDir(), "backup.car")
	args := []string{root, "-o", out, "--include-keys", "--created", "1700000000000"}

	if err := run(args); err == nil || !strings.Contains(err.Error(), "--lock-broken-access") {
		t.Fatalf("the broken fixture without --lock-broken-access: %v", err)
	}
	// An empty name is one that was given, and is no DID.
	for _, owner := range [][]string{
		{"--locked-owner", "did:key:z6MkAdministrator"},
		{"--locked-owner", ""},
		{"--locked-owner="},
	} {
		if err := run(slices.Concat(args, owner)); err == nil || !strings.Contains(err.Error(), "pass both") {
			t.Fatalf("%q without --lock-broken-access: %v", owner, err)
		}
	}
	for _, owner := range [][]string{{"--locked-owner", ""}, {"--locked-owner="}} {
		err := run(slices.Concat(args, []string{"--lock-broken-access"}, owner))
		if err == nil || !strings.Contains(err.Error(), `owner "" is not the did:key of a public key`) {
			t.Fatalf("%q with --lock-broken-access: %v", owner, err)
		}
		if _, err := os.Stat(out); !errors.Is(err, fs.ErrNotExist) {
			t.Fatalf("%q left a backup: %v", owner, err)
		}
	}
	node, err := os.ReadFile(filepath.Join(dir, "node-identity"))
	if err != nil {
		t.Fatal(err)
	}

	reader, writer, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	stdout := os.Stdout
	os.Stdout = writer
	err = run(append(args, "--lock-broken-access"))
	os.Stdout = stdout
	writer.Close()
	printed, _ := io.ReadAll(reader)
	if err != nil {
		t.Fatalf("convert with --lock-broken-access: %v", err)
	}
	written, err := os.ReadFile(out)
	if err != nil {
		t.Fatal(err)
	}
	committed, err := os.ReadFile(filepath.Join(dir, "store.car"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(written, committed) {
		t.Error("the CLI's locked backup differs from the committed one")
	}
	if !strings.Contains(string(printed), "locked 7 objects: owned by "+strings.TrimSpace(string(node))+" ") ||
		strings.Count(string(printed), "    the ") != 3 || strings.Count(string(printed), "    policy ") != 4 ||
		!strings.Contains(string(printed), "carried as the Rust node's default policy: policy ") {
		t.Errorf("the CLI printed:\n%s", printed)
	}
}

// extract unpacks the node root the fixture's archive holds, as the convert
// tests do: the CLI is given a directory, never an archive.
func extract(t *testing.T, archive string) string {
	t.Helper()
	compressed, err := os.Open(archive)
	if err != nil {
		t.Fatalf("open %s: %v", archive, err)
	}
	defer compressed.Close()
	reader, err := zstd.NewReader(compressed)
	if err != nil {
		t.Fatalf("read %s: %v", archive, err)
	}
	defer reader.Close()

	root := t.TempDir()
	entries := tar.NewReader(reader)
	for {
		header, err := entries.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatalf("read %s: %v", archive, err)
		}
		target := filepath.Join(root, filepath.Clean(header.Name))
		if target != root && !strings.HasPrefix(target, root+string(filepath.Separator)) {
			t.Fatalf("unpack %s: member %q leaves the archive's root", archive, header.Name)
		}
		if header.Typeflag == tar.TypeDir {
			if err := os.MkdirAll(target, 0o755); err != nil {
				t.Fatal(err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			t.Fatal(err)
		}
		file, err := os.OpenFile(target, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, os.FileMode(header.Mode&0o777))
		if err != nil {
			t.Fatal(err)
		}
		if _, err := io.Copy(file, entries); err != nil {
			file.Close()
			t.Fatal(err)
		}
		if err := file.Close(); err != nil {
			t.Fatal(err)
		}
	}
	return root
}
