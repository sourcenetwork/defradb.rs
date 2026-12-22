package convert_test

import (
	"bytes"
	"sort"
	"strings"
	"testing"

	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// migratedNotes is the migrated fixture opened for a test that gives its
// documents a unique index and a lens of its own.
type migratedNotes struct {
	root string
	// older and newer are the Note versions, and ids its documents in DocID
	// order.
	older, newer client.CollectionVersion
	ids          []string
	// wasm is the lens module the fixture's migration runs.
	wasm []byte
	// versionKeys are the documents' version keys, and bodyKeys the values Go
	// cached of the field the migration fills in.
	versionKeys, bodyKeys [][]byte
}

func openMigratedNotes(t *testing.T) migratedNotes {
	t.Helper()
	root, s := openFixture(t, "migrated")
	defer s.Close()
	notes := migratedNotes{root: root, ids: documentIDs(t, s)}
	versions, err := s.Collections()
	if err != nil {
		t.Fatalf("read the collections: %v", err)
	}
	for _, version := range versions {
		switch {
		case version.Name != "Note":
		case version.IsActive:
			notes.newer = version
		default:
			notes.older = version
		}
	}
	var bodyID string
	for _, field := range notes.newer.Fields {
		if field.Name == "body" {
			bodyID = field.FieldID
		}
	}
	var bodySuffix []byte
	if err := s.ScanPrefix([]byte("s/field/shortID/"), func(pair store.Pair) error {
		if strings.HasSuffix(string(pair.Key), "/"+bodyID) {
			bodySuffix = append([]byte("/"), pair.Value...)
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the field short IDs: %v", err)
	}
	if err := s.Scan(store.DataPrefix, func(pair store.Pair) error {
		switch {
		case bytes.HasSuffix(pair.Key, []byte("/v")):
			notes.versionKeys = append(notes.versionKeys, append([]byte(nil), pair.Key...))
		case bodySuffix != nil && bytes.HasSuffix(pair.Key, bodySuffix):
			notes.bodyKeys = append(notes.bodyKeys, append([]byte(nil), pair.Key...))
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the documents: %v", err)
	}
	if err := s.Scan(store.BlockPrefix, func(pair store.Pair) error {
		if len(pair.Value) > 100000 {
			value, err := car.Decode(pair.Value)
			if err != nil {
				return err
			}
			fields, _ := value.(map[string]any)
			notes.wasm, _ = fields["wasmBytes"].([]byte)
		}
		return nil
	}); err != nil {
		t.Fatalf("scan the blocks: %v", err)
	}
	if len(notes.ids) != 2 || len(notes.versionKeys) != 2 || len(notes.bodyKeys) == 0 ||
		len(notes.wasm) == 0 || notes.older.VersionID == "" || notes.newer.VersionID == "" {
		t.Fatalf("the migrated fixture is not what the test reads: %d documents, %d version keys, "+
			"%d body values, %d wasm bytes", len(notes.ids), len(notes.versionKeys),
			len(notes.bodyKeys), len(notes.wasm))
	}
	return notes
}

// uniqueOn is a unique ordered index over one field.
func uniqueOn(name, field string) client.IndexDescription {
	fields := []client.IndexedFieldDescription{{Name: field}}
	return client.IndexDescription{
		Name:            name,
		Fields:          fields,
		Unique:          true,
		KindDescription: &client.OrderedIndexDescription{Unique: true, Fields: fields},
	}
}

// writeBlock stores a block under its CID, as a node's block store holds one.
func writeBlock(t *testing.T, root string, value car.Value) cid.Cid {
	t.Helper()
	encoded, err := car.Encode(value)
	if err != nil {
		t.Fatalf("encode a block: %v", err)
	}
	c, err := car.RecordCID(encoded)
	if err != nil {
		t.Fatalf("name a block: %v", err)
	}
	setKey(t, root, append([]byte{store.BlockPrefix}, c.Bytes()...), encoded)
	return c
}

// forgeLens writes a migration of one module into the store the way Go does:
// the wasm's block, the module's, and the config naming it. It returns the
// config's CID, which a version names as its transform. Each argument value is
// the JSON text Go stores.
func forgeLens(t *testing.T, root string, wasm []byte, inverse bool, arguments map[string]string) cid.Cid {
	t.Helper()
	keys := make([]string, 0, len(arguments))
	for key := range arguments {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	pairs := make(car.Array, 0, len(keys))
	for _, key := range keys {
		pairs = append(pairs, car.Struct{}.
			Field("key", car.Text(key)).Field("value", car.Text(arguments[key])))
	}
	lens := writeBlock(t, root, car.Struct{}.Field("wasmBytes", car.Bytes(wasm)))
	module := writeBlock(t, root, car.Struct{}.
		Field("arguments", pairs).
		Field("inverse", car.Bool(inverse)).
		Field("lens", car.Link(lens)))
	return writeBlock(t, root, car.Struct{}.Field("modules", car.Array{car.Link(module)}))
}

// migratesTo makes the version's migration from `from` the lens of the config.
func migratesTo(version client.CollectionVersion, from string, config cid.Cid) client.CollectionVersion {
	version.PreviousVersion = immutable.Some(client.CollectionSource{
		SourceCollectionID: from,
		Transform:          immutable.Some(config.String()),
	})
	return version
}

// TestALensMigratesBeforeTheUniqueCheck gives the migrated fixture's active
// version a unique index on the field its lens fills in, and puts both
// documents back at the version before the lens: the restored node migrates
// both into the same value, so the conversion must refuse them, as a query
// through the lens would show them.
func TestALensMigratesBeforeTheUniqueCheck(t *testing.T) {
	notes := openMigratedNotes(t)
	active := notes.newer
	active.Indexes = append(active.Indexes, uniqueOn("note_body", "body"))
	writeVersion(t, notes.root, active)

	// At the active version the documents hold "migrated" and null: no collision.
	opened, err := store.Open(notes.root)
	if err != nil {
		t.Fatalf("reopen the store: %v", err)
	}
	if _, err := convert.Run(opened, &bytes.Buffer{}, convert.Options{Created: fixtureCreated}); err != nil {
		t.Fatalf("documents at the active version collided: %v", err)
	}
	opened.Close()

	// Back at the source version, with the migrated value Go cached dropped:
	// the lens gives both documents the same body.
	for _, key := range notes.bodyKeys {
		deleteKey(t, notes.root, key)
	}
	for _, key := range notes.versionKeys {
		setKey(t, notes.root, key, []byte(notes.older.VersionID))
	}
	refuses(t, notes.root,
		"collection Note, unique index note_body: documents "+notes.ids[0]+" and "+notes.ids[1]+
			" both hold \"migrated\"")
}

// TestALensThatCannotRunRefusesTheStore gives the documents, stored at the
// source version, a migration whose module is no wasm: the unique check cannot
// read their values at the active version, and passing them over would leave
// the restored node's index to refuse what the conversion let through. The
// refusal names the document and both versions.
func TestALensThatCannotRunRefusesTheStore(t *testing.T) {
	notes := openMigratedNotes(t)
	config := forgeLens(t, notes.root, []byte("not wasm"), false,
		map[string]string{"dst": `"body"`, "value": `"migrated"`})
	active := migratesTo(notes.newer, notes.older.VersionID, config)
	active.Indexes = append(active.Indexes, uniqueOn("note_body", "body"))
	writeVersion(t, notes.root, active)
	for _, key := range notes.versionKeys {
		setKey(t, notes.root, key, []byte(notes.older.VersionID))
	}
	refuses(t, notes.root,
		"document "+notes.ids[0]+", stored at version "+notes.older.VersionID+
			", cannot be migrated to version "+notes.newer.VersionID,
		"migration "+notes.older.VersionID+" -> "+notes.newer.VersionID)
}

// TestABackwardMigrationRunsTheLensInverted makes the older version the active
// one, with the documents stored at the newer: they are read back through the
// migration, whose module runs inverted, so a module the migration declares
// inverse runs its transform. Run forwards instead it would remove the field
// and no two documents would collide.
func TestABackwardMigrationRunsTheLensInverted(t *testing.T) {
	notes := openMigratedNotes(t)
	config := forgeLens(t, notes.root, notes.wasm, true,
		map[string]string{"dst": `"title"`, "value": `"same"`})
	newer := migratesTo(notes.newer, notes.older.VersionID, config)
	newer.IsActive = false
	older := notes.older
	older.IsActive = true
	older.Indexes = append(older.Indexes, uniqueOn("note_title", "title"))
	writeVersion(t, notes.root, newer)
	writeVersion(t, notes.root, older)
	// The documents are stored at the newer version already (Go's cache of the
	// migration of both); their titles, "Before" and "After", differ.
	refuses(t, notes.root,
		"collection Note, unique index note_title: documents "+notes.ids[0]+" and "+notes.ids[1]+
			" both hold \"same\"")
}

// TestABackwardMigrationFailureNamesTheWayItWent is the same store with a
// module that is no wasm: the error names the migration as it was walked,
// from the newer version to the older, not from the version it is stored on.
func TestABackwardMigrationFailureNamesTheWayItWent(t *testing.T) {
	notes := openMigratedNotes(t)
	config := forgeLens(t, notes.root, []byte("not wasm"), true,
		map[string]string{"dst": `"title"`, "value": `"same"`})
	newer := migratesTo(notes.newer, notes.older.VersionID, config)
	newer.IsActive = false
	older := notes.older
	older.IsActive = true
	older.Indexes = append(older.Indexes, uniqueOn("note_title", "title"))
	writeVersion(t, notes.root, newer)
	writeVersion(t, notes.root, older)
	refuses(t, notes.root,
		"stored at version "+notes.newer.VersionID+", cannot be migrated to version "+notes.older.VersionID,
		"migration "+notes.newer.VersionID+" -> "+notes.older.VersionID)
}
