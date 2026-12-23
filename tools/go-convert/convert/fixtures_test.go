package convert_test

import (
	"archive/tar"
	"bytes"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/ipfs/go-cid"
	"github.com/klauspost/compress/zstd"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// The fixture generator stamps every backup with this time, so a conversion of
// an archived node is the same bytes on every run and on every machine.
const fixtureCreated = 1700000000000

// TestFixturesConvertAsCommitted converts each archived Go node again and
// requires the backup committed beside it.
//
// The fixtures are real Go stores, written by a Go node at the pinned commit
// (tools/go-convert/fixtures.sh) and archived with their keys. Converting one
// again proves the committed store.car is what this converter writes for it:
// a change to the format, the record shape or the record order fails here
// before the Rust tests read it.
func TestFixturesConvertAsCommitted(t *testing.T) {
	generated := filepath.Join("..", "fixtures")
	entries, err := os.ReadDir(generated)
	if err != nil {
		t.Fatalf("read the fixtures: %v", err)
	}
	var names []string
	for _, entry := range entries {
		if entry.IsDir() {
			names = append(names, entry.Name())
		}
	}
	if len(names) == 0 {
		t.Fatal("no fixture is committed: run tools/go-convert/fixtures.sh")
	}
	for _, name := range names {
		t.Run(name, func(t *testing.T) {
			dir := filepath.Join(generated, name)
			root := extract(t, filepath.Join(dir, "node.tar.zst"))
			if secret, err := os.ReadFile(filepath.Join(dir, "secret")); err == nil {
				t.Setenv("DEFRA_KEYRING_SECRET", string(bytes.TrimSpace(secret)))
			}
			s, err := store.Open(root)
			if err != nil {
				t.Fatalf("open the archived node: %v", err)
			}
			defer s.Close()

			var out bytes.Buffer
			report, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true})
			if refusal, refused := os.ReadFile(filepath.Join(dir, "refusal.txt")); refused == nil {
				// A fixture the converter refuses: it must refuse it with the
				// same words, and write no backup.
				if err == nil {
					t.Fatalf("the converter accepted a store it must refuse: %s", string(refusal))
				}
				if !strings.Contains(err.Error(), strings.TrimSpace(string(refusal))) {
					t.Fatalf("the refusal differs from the committed one:\n got: %v\nwant: %s",
						err, strings.TrimSpace(string(refusal)))
				}
				if out.Len() != 0 {
					t.Fatalf("the refusal wrote %d bytes", out.Len())
				}
				// One with a backup beside its refusal is one its document
				// access control refuses, which converts when asked to lock.
				if _, err := os.Stat(filepath.Join(dir, "store.car")); err != nil {
					return
				}
				report, err = convert.Run(s, &out, convert.Options{
					Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
				})
			}
			if err != nil {
				t.Fatalf("convert: %v", err)
			}
			if len(report.Collections) == 0 || report.Blocks == 0 {
				t.Fatalf("the conversion wrote nothing: %+v", report)
			}

			committed, err := os.ReadFile(filepath.Join(dir, "store.car"))
			if err != nil {
				t.Fatalf("read the committed backup: %v", err)
			}
			if !bytes.Equal(out.Bytes(), committed) {
				t.Fatalf("the backup differs from the committed one: %s converted to %d bytes, "+
					"%d committed (trailer %s); regenerate with tools/go-convert/fixtures.sh",
					name, out.Len(), len(committed), report.Trailer)
			}
		})
	}
}

// extract unpacks a fixture archive into a fresh directory, returned.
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
	tarReader := tar.NewReader(reader)
	for {
		header, err := tarReader.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatalf("read %s: %v", archive, err)
		}
		target := filepath.Join(root, filepath.Clean(header.Name))
		// An archive of a node root holds nothing outside it, so a member
		// that resolves elsewhere is one this test will not write.
		if target != root && !strings.HasPrefix(target, root+string(filepath.Separator)) {
			t.Fatalf("unpack %s: member %q leaves the archive's root", archive, header.Name)
		}
		if header.Typeflag == tar.TypeDir {
			if err := os.MkdirAll(target, 0o755); err != nil {
				t.Fatalf("unpack %s: %v", target, err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			t.Fatalf("unpack %s: %v", target, err)
		}
		file, err := os.OpenFile(target, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, os.FileMode(header.Mode))
		if err != nil {
			t.Fatalf("unpack %s: %v", target, err)
		}
		if _, err := io.Copy(file, tarReader); err != nil {
			file.Close()
			t.Fatalf("unpack %s: %v", target, err)
		}
		if err := file.Close(); err != nil {
			t.Fatalf("unpack %s: %v", target, err)
		}
	}
	return root
}

// TestMigratedFixtureCarriesItsMigrationAndVectorIndex requires the migrated
// fixture's backup to hold both things a store's blocks alone do not carry: a
// lens record naming the versions and the wasm its modules run, and a vector
// index that names the field it searches.
func TestMigratedFixtureCarriesItsMigrationAndVectorIndex(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "migrated")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	if secret, err := os.ReadFile(filepath.Join(dir, "secret")); err == nil {
		t.Setenv("DEFRA_KEYRING_SECRET", string(bytes.TrimSpace(secret)))
	}
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the archived node: %v", err)
	}
	defer s.Close()

	var out bytes.Buffer
	if _, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err != nil {
		t.Fatalf("convert: %v", err)
	}

	var migrations, vectorFields int
	for _, record := range stateRecords(t, out.Bytes()) {
		switch {
		case record["kind"] == "lens":
			migrations++
			lenses, _ := record["lenses"].([]any)
			if len(lenses) == 0 {
				t.Fatal("the migration record names no module")
			}
			module, _ := lenses[0].(map[string]any)
			arguments, _ := module["arguments"].(map[string]any)
			if len(arguments) == 0 {
				t.Fatalf("the migration module carries no argument: %+v", module)
			}
			if _, ok := module["wasm"]; !ok {
				t.Fatalf("the migration module names no wasm block: %+v", module)
			}
		case record["kind"] == "version":
			indexes, _ := record["indexes"].([]any)
			for _, index := range indexes {
				index, _ := index.(map[string]any)
				if index["kind"] != "vector" {
					continue
				}
				fields, _ := index["fields"].([]any)
				vectorFields = len(fields)
			}
		}
	}
	if migrations != 1 {
		t.Fatalf("the backup holds %d migration records, want 1", migrations)
	}
	if vectorFields != 1 {
		t.Fatalf("the vector index names %d fields, want 1", vectorFields)
	}
}

// The DIDs of the Rust harness's client identities 1 and 2, the policied
// fixture's owner and reader (fixtures.sh).
const (
	ownerDID  = "did:key:z7r8oqurYxzMnd2LPYpCXbxyznXdEdV6tC8ckJVERnWjd9MiPLUF7G9kz8ka4NNjaW2e6eEPB3qQF3dLTk2PPpMfdFMHT"
	readerDID = "did:key:z7r8otaVCDgbS1VsaZyH4NP5sEDQ62zBFmAEsUrCqPktPQrEytwQu8ytVjAXd1LbHxi5xDXewYavXLf9K9wXSm8UR4gXd"
)

// TestPoliciedFixtureCarriesItsPolicyAndRelationships requires the policied
// fixture's backup to carry what its Go node kept in its document ACP store:
// the policy, after every version record and before the documents, each
// policied collection's version naming it and its resource, and after
// everything else one relationship per grant, sorted: the owner of each
// document its owner added, the owner of the `@branchable` collection by its
// collection ID, the reader's grant and the grant to every actor, and none for
// the document added with no identity. The document ACP store it reads is left
// as it was, byte for byte.
func TestPoliciedFixtureCarriesItsPolicyAndRelationships(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	if secret, err := os.ReadFile(filepath.Join(dir, "secret")); err == nil {
		t.Setenv("DEFRA_KEYRING_SECRET", string(bytes.TrimSpace(secret)))
	}
	acpStore := filepath.Join(root, "local_document_acp")
	before := files(t, acpStore)
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the archived node: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	if _, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err != nil {
		t.Fatalf("convert: %v", err)
	}
	if after := files(t, acpStore); !maps.Equal(before, after) {
		t.Fatal("the conversion changed the document ACP store it read")
	}

	records := stateRecords(t, out.Bytes())
	var kinds []string
	for _, record := range records {
		kind, _ := record["kind"].(string)
		kinds = append(kinds, kind)
	}
	// The order: every version, then the policy, then everything but a
	// relationship, then the relationships.
	rank := func(kind string) int {
		switch kind {
		case "version":
			return 0
		case "policy":
			return 1
		case "relationship":
			return 3
		default:
			return 2
		}
	}
	if !slices.IsSortedFunc(kinds, func(a, b string) int { return rank(a) - rank(b) }) {
		t.Fatalf("the records are out of order: %v", kinds)
	}

	var policyID string
	var policies []map[string]any
	var objects, grants []string
	for _, record := range records {
		switch record["kind"] {
		case "version":
			if policy, ok := record["policy"].(map[string]any); ok {
				if (policyID != "" && policy["id"] != policyID) || policy["resource"] != "article" {
					t.Fatalf("version records name policies wrongly: %+v", record)
				}
				policyID, _ = policy["id"].(string)
			}
		case "policy":
			policies = append(policies, record)
		case "relationship":
			objects = append(objects, fmt.Sprintf("%s %s %s %s %s", record["policy"],
				record["resource"], record["object"], record["relation"], record["subject"]))
			object, _ := record["object"].(string)
			if !strings.HasPrefix(object, "bae-") {
				object = "collection " + object
			} else {
				object = "document"
			}
			grants = append(grants, fmt.Sprintf("%s %s %s %s %s",
				record["policy"], record["resource"], object, record["relation"], record["subject"]))
		}
	}
	if policyID == "" {
		t.Fatal("no version record names the policy")
	}
	if len(policies) != 1 || policies[0]["id"] != policyID {
		t.Fatalf("the backup holds policies %+v, want the one %s", policies, policyID)
	}
	var body struct {
		Name      string `json:"name"`
		Resources []struct {
			Name string `json:"name"`
		} `json:"resources"`
	}
	if err := json.Unmarshal([]byte(policies[0]["body"].(string)), &body); err != nil ||
		body.Name != "test" || len(body.Resources) != 1 || body.Resources[0].Name != "article" {
		t.Fatalf("the policy body is not the fixture's policy (%v): %s", err, policies[0]["body"])
	}
	if !slices.IsSorted(objects) {
		t.Fatalf("the relationships are not sorted: %q", objects)
	}
	// The Journal collection's ID, as the Go node reported it.
	reported, err := os.ReadFile(filepath.Join(dir, "expected.json"))
	if err != nil {
		t.Fatal(err)
	}
	var collections []struct{ Name, CollectionID string }
	if err := json.Unmarshal(reported, &collections); err != nil {
		t.Fatal(err)
	}
	journal := slices.IndexFunc(collections, func(c struct{ Name, CollectionID string }) bool {
		return c.Name == "Journal"
	})
	if journal < 0 || collections[journal].CollectionID == "" {
		t.Fatal("the fixture reports no Journal collection ID")
	}
	want := []string{
		policyID + " article document owner " + ownerDID,
		policyID + " article document owner " + ownerDID,
		policyID + " article document owner " + ownerDID,
		policyID + " article document owner " + ownerDID,
		policyID + " article collection " + collections[journal].CollectionID + " owner " + ownerDID,
		policyID + " article document reader " + readerDID,
		policyID + " article document reader *",
	}
	slices.Sort(want)
	slices.Sort(grants)
	if !slices.Equal(grants, want) {
		t.Fatalf("relationships\n got %q\nwant %q", grants, want)
	}
}

// files returns every file under dir, by its path, with its bytes.
func files(t *testing.T, dir string) map[string]string {
	t.Helper()
	held := make(map[string]string)
	err := filepath.WalkDir(dir, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		content, err := os.ReadFile(path)
		held[path] = string(content)
		return err
	})
	if err != nil {
		t.Fatalf("read %s: %v", dir, err)
	}
	if len(held) == 0 {
		t.Fatalf("%s holds no file", dir)
	}
	return held
}

// stateRecords returns the state records of a backup's bytes: each section in
// file order that decodes to a record tagged `state`.
func stateRecords(t *testing.T, backup []byte) []map[string]any {
	t.Helper()
	reader, err := zstd.NewReader(bytes.NewReader(backup))
	if err != nil {
		t.Fatalf("read the backup's frames: %v", err)
	}
	defer reader.Close()
	stream, err := io.ReadAll(reader)
	if err != nil {
		t.Fatalf("decompress the backup: %v", err)
	}
	var records []map[string]any
	for at := 0; at < len(stream); {
		length, width := binary.Uvarint(stream[at:])
		if width <= 0 {
			t.Fatalf("a section at %d has no length", at)
		}
		at += width
		section := stream[at : at+int(length)]
		at += int(length)
		// A block's section is its CID and then its bytes; a record's is the
		// record alone.
		if width, _, err := cid.CidFromBytes(section); err == nil {
			section = section[width:]
		}
		value, err := car.Decode(section)
		if err != nil {
			t.Fatalf("a section does not hold one value: %v", err)
		}
		record, ok := value.(map[string]any)
		if !ok || record["$dbk"] != "state" {
			continue
		}
		records = append(records, record)
	}
	return records
}
