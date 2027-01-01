package convert_test

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/acp_core/pkg/auth"
	"github.com/sourcenetwork/acp_core/pkg/runtime"
	"github.com/sourcenetwork/acp_core/pkg/services"
	acptypes "github.com/sourcenetwork/acp_core/pkg/types"
	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// TestANeedsReplayStoreIsRefused requires a store Badger will not open
// read-only, because the node was not shut down cleanly, to be refused by
// name: the fixture is a node's store with bytes appended to its memtable log,
// which is what a kill leaves behind.
func TestANeedsReplayStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	unclean := appendAReplay(t, root)
	_, err := store.Open(unclean)
	if err == nil {
		t.Fatal("a store that needs replaying opened read-only")
	}
	if !strings.Contains(err.Error(), "not shut down cleanly") {
		t.Fatalf("a store that needs replaying was refused without saying so: %v", err)
	}
	if !strings.Contains(err.Error(), "stop it cleanly") {
		t.Fatalf("the refusal says not what to do: %v", err)
	}
}

// TestAPlaceholderStoreIsRefused requires a store holding a migration
// placeholder to be refused by name: Go mints one for a destination patched in
// before its definition, and one for a source it does not hold yet, which names
// no collection at all. Both are placeholders, and the requirement refuses
// either.
func TestAPlaceholderStoreIsRefused(t *testing.T) {
	for _, orphan := range []bool{false, true} {
		t.Run(map[bool]string{false: "a placeholder of a held collection", true: "a placeholder naming no collection"}[orphan], func(t *testing.T) {
			dir := filepath.Join("..", "fixtures", "plain")
			root := extract(t, filepath.Join(dir, "node.tar.zst"))
			setSecret(t, dir)
			writeVersion(t, root, placeholder(orphan))

			s, err := store.Open(root)
			if err != nil {
				t.Fatalf("open the fixture: %v", err)
			}
			defer s.Close()
			_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
			if err == nil {
				t.Fatal("a store holding a placeholder converted")
			}
			if !strings.Contains(err.Error(), "migration placeholder") {
				t.Fatalf("a placeholder was refused without saying so: %v", err)
			}
			if !strings.Contains(err.Error(), "at version ") {
				t.Fatalf("the refusal names no version: %v", err)
			}
		})
	}
}

// TestAPoliciedCollectionWithoutItsPolicyIsRefused requires a store whose
// policied collection's policy the node's document ACP store cannot give to be
// refused, naming the collection and the policy: a node with no document ACP
// store (one that ran on remote ACP), and one whose store does not hold the
// policy (the plain fixture's store, which holds none, in its place).
func TestAPoliciedCollectionWithoutItsPolicyIsRefused(t *testing.T) {
	plain := extract(t, filepath.Join("..", "fixtures", "plain", "node.tar.zst"))
	for name, want := range map[string]string{
		"no document ACP store":      "keeps no local document ACP store",
		"a store without the policy": "does not hold the policy",
	} {
		t.Run(name, func(t *testing.T) {
			dir := filepath.Join("..", "fixtures", "policied")
			root := extract(t, filepath.Join(dir, "node.tar.zst"))
			setSecret(t, dir)
			acpStore := filepath.Join(root, "local_document_acp")
			if err := os.RemoveAll(acpStore); err != nil {
				t.Fatal(err)
			}
			if want == "does not hold the policy" {
				if err := os.CopyFS(acpStore, os.DirFS(filepath.Join(plain, "local_document_acp"))); err != nil {
					t.Fatal(err)
				}
			}

			s, err := store.Open(root)
			if err != nil {
				t.Fatalf("open the fixture: %v", err)
			}
			defer s.Close()
			_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
			if err == nil {
				t.Fatal("a policied collection converted without its policy")
			}
			for _, named := range []string{want, "collection Article", "under policy "} {
				if !strings.Contains(err.Error(), named) {
					t.Fatalf("the refusal does not say %q: %v", named, err)
				}
			}
		})
	}
}

// TestAnACPStoreWithoutItsLockIsRefused requires a document ACP store with no
// LOCK file to be refused, saying what to do, and left without one: LevelDB
// writes a LOCK file to open a store, even read-only.
func TestAnACPStoreWithoutItsLockIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	lock := filepath.Join(root, "local_document_acp", "acp-core.db", "LOCK")
	if err := os.Remove(lock); err != nil {
		t.Fatal(err)
	}

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil || !strings.Contains(err.Error(), "no LOCK file") ||
		!strings.Contains(err.Error(), "start and stop the Go node") {
		t.Fatalf("a document ACP store without its LOCK file: %v", err)
	}
	if _, err := os.Stat(lock); !os.IsNotExist(err) {
		t.Fatalf("the refusal wrote a LOCK file into the store: %v", err)
	}
}

// TestAPolicyTheRustNodeRefusesIsRefusedFromTheStore requires a policy the Go
// node accepted and the Rust node would refuse to be refused, before anything
// is written, naming it and why, though no collection is under it: Go reads a
// null description as none, the Rust node refuses it.
func TestAPolicyTheRustNodeRefusesIsRefusedFromTheStore(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	manager, err := runtime.NewRuntimeManager(runtime.WithPersistentKV(filepath.Join(root, "local_document_acp")))
	if err != nil {
		t.Fatal(err)
	}
	principal, err := acptypes.NewDIDPrincipal(ownerDID)
	if err != nil {
		t.Fatal(err)
	}
	created, err := services.NewACPEngine(manager).CreatePolicy(
		auth.InjectPrincipal(context.Background(), principal),
		&acptypes.CreatePolicyRequest{
			Policy:      "name: unused\ndescription: null\nresources:\n- name: note\n",
			MarshalType: acptypes.PolicyMarshalingType_YAML,
		})
	if err != nil {
		t.Fatalf("the Go node's ACP refused the policy: %v", err)
	}
	if err := manager.Terminate(); err != nil {
		t.Fatal(err)
	}

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	_, err = convert.Run(s, &out, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a policy the Rust node refuses converted")
	}
	want := "policy " + created.Record.Policy.Id + " is one the Rust node refuses: "
	if !strings.Contains(err.Error(), want) || !strings.Contains(err.Error(), "policy.description: invalid type") {
		t.Fatalf("the refusal does not say %q and why: %v", want, err)
	}
	if out.Len() != 0 {
		t.Fatalf("the refusal wrote %d bytes", out.Len())
	}
}

// TestARelationSetConverts requires a store holding a collection in a relation
// set to convert (#4214): the set and every relation field are carried in the
// version's record, which convert/relations_test.go checks field by field.
func TestARelationSetConverts(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	version := plainVersion(t, root)
	version.CollectionSet = immutable.Some(client.CollectionSetDescription{
		CollectionSetID: version.CollectionID,
		RelativeID:      1,
	})
	writeVersion(t, root, version)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	report, err := convert.Run(s, &out, convert.Options{IncludeKeys: true})
	if err != nil {
		t.Fatalf("a store holding a relation set was refused: %v", err)
	}
	if report.Blocks == 0 || out.Len() == 0 {
		t.Fatalf("the conversion wrote nothing: %+v", report)
	}
	// The record must carry the set: dropping it converts the store and leaves
	// the restored node's collection with no place in its set, so the version
	// it serves describes a collection set the source's does not (#4214).
	var state map[string]any
	for _, record := range stateRecords(t, out.Bytes()) {
		if record["$dbk"] != "state" || record["kind"] == nil {
			continue
		}
		if _, ok := record["collectionSet"]; ok {
			state = record
			break
		}
	}
	if state == nil {
		t.Fatalf("no record carries a collection set: %v", stateRecords(t, out.Bytes()))
	}
	set, ok := state["collectionSet"].(map[string]any)
	if !ok {
		t.Fatalf("the record carries no collection set: %v", state)
	}
	// The set's ID is written as the CID's bytes, as every CID in the format is.
	id, ok := set["id"].([]byte)
	if !ok || len(id) == 0 {
		t.Fatalf("the record's collection set names no set: %v", set)
	}
	if relative, ok := set["relativeId"].(uint64); !ok || relative != 1 {
		t.Fatalf("the record's collection set is %v, not this version at relative 1", set)
	}
	want, err := cid.Decode(version.CollectionID)
	if err != nil {
		t.Fatalf("%s is not a CID: %v", version.CollectionID, err)
	}
	if !bytes.Equal(id, want.Bytes()) {
		t.Fatalf("the record's collection set is %v, not %s", id, version.CollectionID)
	}
}

// TestAMaterializedViewStoreIsRefused requires a store holding a materialized
// view to be refused by name: Go caches its rows, and neither the definition
// block nor the backup format carries that bit, so the import would restore a
// live view whose source writes show without a refresh.
func TestAMaterializedViewStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	view := plainVersion(t, root)
	view.Name = "BookCache"
	view.Query = immutable.Some(client.QuerySource{})
	view.IsMaterialized = true
	writeVersion(t, root, view)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding a materialized view converted")
	}
	for _, want := range []string{"BookCache", "materialized view"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestAViewTransformStoreIsRefused requires a store holding a view whose query
// carries a lens transform to be refused by name: the Rust node registers a view
// transform only from a lens record, which the converter writes for a version
// migration and not for a view's query, so the restored view would answer every
// query with "transform not found".
func TestAViewTransformStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	view := plainVersion(t, root)
	view.Name = "BookView"
	// A plain `@view` is not materialized; only `@materialized` sets the bit,
	// and that one is refused on its own.
	view.IsMaterialized = false
	view.Query = immutable.Some(client.QuerySource{
		Transform: immutable.Some("bafyreif7ewznf4jtlugl3tsjan7aiykzkkoctnypror5mpajwx54jpcp3a"),
	})
	writeVersion(t, root, view)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding a view with a lens transform converted")
	}
	for _, want := range []string{"BookView", "lens transform"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestAnAutoEmbeddingStoreIsRefused requires a store holding a collection that
// generates embedding vectors to be refused by name: Go keeps that
// configuration out of the definition block and the backup format has no record
// for it, so the restored collection would generate no vector.
func TestAnAutoEmbeddingStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	embedding := plainVersion(t, root)
	embedding.Name = "Book"
	embedding.VectorEmbeddings = []client.VectorEmbeddingDescription{{
		FieldName: "summary",
		Fields:    []string{"title"},
	}}
	writeVersion(t, root, embedding)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding a collection with automatic embeddings converted")
	}
	for _, want := range []string{"Book", "summary", "title", "embedding vectors"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestAnEmbeddedOnlyStoreIsRefused requires a store holding a GraphQL interface
// collection to be refused by name: Go marks it embedded-only, and no
// definition block carries that bit, so a restore would serve it as a directly
// queryable collection.
func TestAnEmbeddedOnlyStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	node := plainVersion(t, root)
	node.Name = "Node"
	node.IsEmbeddedOnly = true
	writeVersion(t, root, node)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding an embedded-only collection converted")
	}
	for _, want := range []string{"Node", "embedded-only", "GraphQL interface"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestADefaultValueStoreIsRefused requires a store holding a collection with a
// field default to be refused by name: Go stores defaults only in the
// collection version, not in a field's definition block, so a restore from
// the blocks alone would lose the default.
func TestADefaultValueStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	secret := plainVersion(t, root)
	for i := range secret.Fields {
		if secret.Fields[i].Name == "value" {
			secret.Fields[i].DefaultValue = "fallback"
		}
	}
	writeVersion(t, root, secret)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding a field default converted")
	}
	for _, want := range []string{"Secret", "value", "field defaults"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestASizeConstraintStoreIsRefused requires a store holding a collection with
// an array size constraint to be refused by name: like a default, Go stores it
// only in the collection version, not in a field's definition block.
func TestASizeConstraintStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "migrated")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	var embedding client.CollectionVersion
	for _, version := range versionsOf(t, root) {
		if version.Name == "Embedding" {
			embedding = version
			break
		}
	}
	if embedding.Name == "" {
		t.Fatal("the fixture holds no Embedding collection")
	}
	found := false
	for i := range embedding.Fields {
		if embedding.Fields[i].Name == "vec" {
			embedding.Fields[i].Size = 3
			found = true
		}
	}
	if !found {
		t.Fatal("the Embedding collection has no vec field")
	}
	writeVersion(t, root, embedding)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{IncludeKeys: true})
	if err == nil {
		t.Fatal("a store holding an array size constraint converted")
	}
	for _, want := range []string{"Embedding", "vec", "size constraints"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestWriteFileRefusesAPathInsideTheStore requires a backup destination inside
// the source node's root, directly or through a symlinked directory, to be
// refused before anything is written: an archive renamed over a store file
// such as Badger's MANIFEST would change the read-only source store.
func TestWriteFileRefusesAPathInsideTheStore(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()

	dataDir := filepath.Join(root, "data")
	manifest := filepath.Join(dataDir, "MANIFEST")
	before, err := os.ReadFile(manifest)
	if err != nil {
		t.Fatalf("read the fixture's manifest: %v", err)
	}

	refused := func(path string) {
		t.Helper()
		if _, err := convert.WriteFile(path, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err == nil {
			t.Fatalf("a backup inside the source store was written to %s", path)
		} else if !strings.Contains(err.Error(), "inside the source store") {
			t.Fatalf("the refusal for %s does not say why: %v", path, err)
		}
	}

	refused(manifest)
	after, err := os.ReadFile(manifest)
	if err != nil {
		t.Fatalf("read the manifest after the refusal: %v", err)
	}
	if !bytes.Equal(before, after) {
		t.Fatal("a refused write changed the store's manifest")
	}

	link := filepath.Join(t.TempDir(), "store-data-link")
	if err := os.Symlink(dataDir, link); err != nil {
		t.Fatalf("link to the store data directory: %v", err)
	}
	viaLink := filepath.Join(link, "backup.car")
	refused(viaLink)
	if _, err := os.Stat(filepath.Join(dataDir, "backup.car")); !os.IsNotExist(err) {
		t.Fatalf("a failed write through a symlink left a file in the store: %v", err)
	}

	outside := filepath.Join(t.TempDir(), "backup.car")
	if _, err := convert.WriteFile(outside, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err != nil {
		t.Fatalf("a backup outside the source store was refused: %v", err)
	}
}

// TestWriteFileRefusesASourceDirectorySynlinkedOutsideTheStore requires the
// resolved source data, keys and document ACP directories to be protected when
// they are symlinks to directories outside the node root, and ordinary
// destinations beside them to keep working.
func TestWriteFileRefusesASourceDirectorySynlinkedOutsideTheStore(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	base := t.TempDir()
	for _, name := range []string{"data", "keys", "local_document_acp"} {
		if err := os.Rename(filepath.Join(root, name), filepath.Join(base, name)); err != nil {
			t.Fatalf("move the %s directory outside the root: %v", name, err)
		}
		if err := os.Symlink(filepath.Join(base, name), filepath.Join(root, name)); err != nil {
			t.Fatalf("symlink the %s directory: %v", name, err)
		}
	}

	held := make(map[string][]byte)
	for _, path := range []string{
		filepath.Join(base, "data", "MANIFEST"),
		filepath.Join(base, "keys", "peer-key"),
		filepath.Join(base, "local_document_acp", "acp-core.db", "CURRENT"),
	} {
		before, err := os.ReadFile(path)
		if err != nil {
			t.Fatalf("read %s: %v", path, err)
		}
		held[path] = before
	}

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()

	for path, before := range held {
		if _, err := convert.WriteFile(path, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err == nil {
			t.Fatalf("a backup inside the symlinked source directory was written to %s", path)
		} else if !strings.Contains(err.Error(), "inside the source store") {
			t.Fatalf("the refusal for %s does not say why: %v", path, err)
		}
		after, err := os.ReadFile(path)
		if err != nil {
			t.Fatalf("read %s after the refusal: %v", path, err)
		}
		if !bytes.Equal(before, after) {
			t.Fatalf("a refused write changed %s", path)
		}
	}

	outside := filepath.Join(base, "backup.car")
	if _, err := convert.WriteFile(outside, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err != nil {
		t.Fatalf("a backup beside the symlinked source directories was refused: %v", err)
	}
}

// TestARefusalWritesNoFile requires a refused conversion to leave no backup
// behind: the file it was asked for does not exist afterwards, and one that was
// already there is untouched.
func TestARefusalWritesNoFile(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "unique")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the unique fixture: %v", err)
	}
	defer s.Close()

	out := filepath.Join(t.TempDir(), "backup.car")
	if _, err := convert.WriteFile(out, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err == nil {
		t.Fatal("the unique fixture's store converted")
	}
	if _, err := os.Stat(out); !os.IsNotExist(err) {
		t.Fatalf("a refused conversion left a file at %s: %v", out, err)
	}

	// A file already at the path is kept, not truncated by the attempt.
	existing := filepath.Join(t.TempDir(), "kept.car")
	if err := os.WriteFile(existing, []byte("a backup from an earlier run"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := convert.WriteFile(existing, s, convert.Options{Created: fixtureCreated, IncludeKeys: true}); err == nil {
		t.Fatal("the unique fixture's store converted onto an existing file")
	}
	kept, err := os.ReadFile(existing)
	if err != nil {
		t.Fatalf("read the existing file after a refused conversion: %v", err)
	}
	if string(kept) != "a backup from an earlier run" {
		t.Fatalf("a refused conversion changed the existing file to %q", kept)
	}
	// Nothing else was left beside it either.
	entries, err := os.ReadDir(filepath.Dir(existing))
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 1 {
		names := make([]string, len(entries))
		for position, entry := range entries {
			names[position] = entry.Name()
		}
		t.Fatalf("a refused conversion left files beside the target: %v", names)
	}
}

// discard is an io.Writer that keeps nothing: a refusal writes no bytes worth
// checking, only the error.
type discard struct{}

func (discard) Write(bytes []byte) (int, error) { return len(bytes), nil }

// placeholder is a migration placeholder, either a destination that names a
// collection or a source that names none.
func placeholder(orphan bool) client.CollectionVersion {
	held := client.CollectionVersion{
		Name:          "Book",
		VersionID:     "bafyreif7ewznf4jtlugl3tsjan7aiykzkkoctnypror5mpajwx54jpcp3a",
		CollectionID:  "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m",
		IsPlaceholder: true,
	}
	if orphan {
		held.CollectionID = client.OrphanCollectionID
		held.Name = ""
	}
	return held
}
