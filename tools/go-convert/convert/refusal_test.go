package convert_test

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"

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
			_, err = convert.Run(s, discard{}, convert.Options{})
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

// TestARelationSetStoreIsRefused requires a store holding a collection in a
// relation set to be refused by name, with the set and the collection, since
// the Rust backup format does not carry one yet (#4214).
func TestARelationSetStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	set := plainVersion(t, root)
	set.CollectionSet = immutable.Some(client.CollectionSetDescription{
		CollectionSetID: set.CollectionID,
		RelativeID:      0,
	})
	writeVersion(t, root, set)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{})
	if err == nil {
		t.Fatal("a store holding a collection in a relation set converted")
	}
	for _, want := range []string{"relation set", set.CollectionSet.Value().CollectionSetID, "#4214"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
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
	_, err = convert.Run(s, discard{}, convert.Options{})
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
	_, err = convert.Run(s, discard{}, convert.Options{})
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
	_, err = convert.Run(s, discard{}, convert.Options{})
	if err == nil {
		t.Fatal("a store holding a collection with automatic embeddings converted")
	}
	for _, want := range []string{"Book", "summary", "title", "embedding vectors"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("the refusal does not say %q: %v", want, err)
		}
	}
}

// TestASecondaryRelationStoreIsRefused requires a store holding a collection
// with a relation's secondary side to be refused by name: Go saves no
// definition block for that side, so a restored collection would lose the
// field and the reverse side of its relation.
func TestASecondaryRelationStoreIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "plain")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)

	author := plainVersion(t, root)
	author.Name = "Author"
	author.Fields = append(author.Fields, client.CollectionFieldDescription{
		Name:         "books",
		Kind:         &client.CollectionKind{CollectionID: author.CollectionID, Array: true},
		Typ:          client.LWW_REGISTER,
		RelationName: immutable.Some("book_author"),
		IsPrimary:    false,
	})
	writeVersion(t, root, author)

	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	_, err = convert.Run(s, discard{}, convert.Options{})
	if err == nil {
		t.Fatal("a store holding a secondary relation field converted")
	}
	for _, want := range []string{"Author", "books", "secondary relation"} {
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
		if _, err := convert.WriteFile(path, s, convert.Options{Created: fixtureCreated}); err == nil {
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
	if _, err := convert.WriteFile(outside, s, convert.Options{Created: fixtureCreated}); err != nil {
		t.Fatalf("a backup outside the source store was refused: %v", err)
	}
}

// TestARefusalWritesNoFile requires a refused conversion to leave no backup
// behind: the file it was asked for does not exist afterwards, and one that was
// already there is untouched.
func TestARefusalWritesNoFile(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the policied fixture: %v", err)
	}
	defer s.Close()

	out := filepath.Join(t.TempDir(), "backup.car")
	if _, err := convert.WriteFile(out, s, convert.Options{Created: fixtureCreated}); err == nil {
		t.Fatal("the policied store converted")
	}
	if _, err := os.Stat(out); !os.IsNotExist(err) {
		t.Fatalf("a refused conversion left a file at %s: %v", out, err)
	}

	// A file already at the path is kept, not truncated by the attempt.
	existing := filepath.Join(t.TempDir(), "kept.car")
	if err := os.WriteFile(existing, []byte("a backup from an earlier run"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := convert.WriteFile(existing, s, convert.Options{Created: fixtureCreated}); err == nil {
		t.Fatal("the policied store converted onto an existing file")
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
