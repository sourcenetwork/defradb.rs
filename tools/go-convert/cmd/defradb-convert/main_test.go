package main

import (
	"archive/tar"
	"bytes"
	"io"
	"os"
	"path/filepath"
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
