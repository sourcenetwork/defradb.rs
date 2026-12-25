// Package convert turns a stopped Go node's store into the Rust node's CAR
// backup.
package convert

import (
	"encoding/json"
	"fmt"
	"io"
	"sort"
	"strconv"
	"strings"

	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// Options fixes what the conversion writes besides the store's own state.
type Options struct {
	// Created is the Unix millisecond the backup is stamped with.
	Created uint64
	// IncludeKeys allows the encrypted documents' keys into the file, which
	// holds them in plaintext. Without it a store holding one is refused.
	IncludeKeys bool
	// LockBrokenAccess carries the documents a document access-control rule
	// the Rust node cannot carry is on locked, rather than refusing the
	// store: registered to LockedOwner, or the node's own identity, with no
	// other relationship.
	LockBrokenAccess bool
	// LockedOwner is the DID a locking conversion registers each locked
	// object to, in place of the node's own identity from its keyring.
	LockedOwner string
}

// Report says what the conversion wrote, for the caller to print.
type Report struct {
	// Collections is each collection's name with its versions and documents
	// written.
	Collections []CollectionReport
	// Blocks is how many blocks were written.
	Blocks int
	// Trailer is the CID naming the backup.
	Trailer cid.Cid
	// Locked is every object carried locked, by collection.
	Locked []LockedObject
	// LockedOwner is the identity every locked object is registered to.
	LockedOwner string
	// Dropped is each rule the Rust node cannot carry that is on no object
	// the backup holds and names no policy a collection is under (a refused
	// policy no collection is under), which a locking conversion leaves out.
	Dropped []string
	// StandIns is each policy rule the Rust node cannot carry that a
	// collection is under, whose policy a locking conversion carries as the
	// Rust node's default policy for the collection's resource.
	StandIns []string
}

// CollectionReport is one collection the conversion wrote.
type CollectionReport struct {
	Name      string
	Versions  int
	Documents int
}

// Run converts the Go store opened as s, writing the archive into w.
func Run(s *store.Store, w io.Writer, options Options) (*Report, error) {
	if options.LockBrokenAccess && options.LockedOwner != "" {
		if err := checkLockedOwner(options.LockedOwner); err != nil {
			return nil, err
		}
	}
	peer, err := s.PeerID()
	if err != nil {
		return nil, fmt.Errorf("read the node's peer ID: %w", err)
	}
	versions, err := s.Collections()
	if err != nil {
		return nil, err
	}
	collections, err := groupVersions(versions)
	if err != nil {
		return nil, err
	}
	// After grouping, not before: versions a store holds may all be ones this
	// converter leaves out (a placeholder's, one naming no collection), and a
	// store with nothing to carry must not convert to an empty backup.
	if len(collections) == 0 {
		return nil, fmt.Errorf("the store holds no collection: is it a DefraDB node's data directory?")
	}
	// Every refusal a document can bring comes before the file's first byte:
	// a history that is not whole, a missing or unallowed key, documents the
	// restored node could not build a unique index over, and document access
	// control the Rust node cannot hold.
	documents, branches, err := planDocuments(s, collections, options.IncludeKeys)
	if err != nil {
		return nil, err
	}
	// Read before the file's first byte, and before the unique check, which
	// runs the migrations a document stored at an older version reads through.
	lenses, err := lensBlocks(s, collections)
	if err != nil {
		return nil, err
	}
	if err := checkUnique(s, collections, documents, lenses); err != nil {
		return nil, err
	}
	access, err := planAccess(s, collections, documents, branches, options.LockBrokenAccess, options.LockedOwner)
	if err != nil {
		return nil, err
	}

	archive, err := car.NewArchive(w, car.FrameTarget, car.CompressionLevel)
	if err != nil {
		return nil, err
	}
	header := car.Header{Kind: "full", Created: options.Created, Node: peer}
	if err := archive.Header(header); err != nil {
		return nil, err
	}

	report := &Report{}
	written := make(map[string]bool)
	for _, collection := range collections {
		// The definitions come first, oldest version first, each after the
		// blocks it links.
		for _, version := range collection.versions {
			if err := writeDefinition(archive, s, version.VersionID, written); err != nil {
				return nil, err
			}
		}
		for _, version := range collection.versions {
			if err := writeVersionState(archive, collection.ID, version); err != nil {
				return nil, err
			}
		}
		report.Collections = append(report.Collections, CollectionReport{
			Name:      collection.active.Name,
			Versions:  len(collection.versions),
			Documents: documentsOf(documents, collection.ID),
		})
	}

	// The policies come after every version record and before the migrations,
	// as the Rust exporter writes them: an import stores them before it names
	// a version's policy.
	for _, policy := range access.policies {
		if err := archive.Policy(policy); err != nil {
			return nil, fmt.Errorf("policy %s: %w", policy.ID, err)
		}
	}
	// The migrations come after every version record, each with the blocks it
	// runs, before the documents.
	if err := writeLenses(archive, lenses, written); err != nil {
		return nil, err
	}
	if err := writeDocuments(archive, s, documents, branches, written); err != nil {
		return nil, err
	}
	// The relationships come last, after every object they are on.
	for _, relationship := range access.relationships {
		if err := archive.Relationship(relationship); err != nil {
			return nil, err
		}
	}

	trailer, err := archive.Finish()
	if err != nil {
		return nil, err
	}
	report.Trailer = trailer
	report.Locked = access.locked
	report.LockedOwner = access.owner
	report.Dropped = access.dropped
	report.StandIns = access.standIns
	report.Blocks = len(written)
	return report, nil
}

// documentsOf counts the documents of the collection whose ID is id.
func documentsOf(documents []document, id string) int {
	count := 0
	for _, doc := range documents {
		if doc.collection.ID == id {
			count++
		}
	}
	return count
}

// collection is one collection with every version it holds.
type collection struct {
	ID     string
	name   string
	active client.CollectionVersion
	// versions is the collection's versions, oldest first.
	versions []client.CollectionVersion
	// shortID is the short ID the Go node keys its documents under, or 0
	// when it holds none.
	shortID uint64
}

// groupVersions collects the versions by collection, oldest first, following
// each version's previous version.
func groupVersions(versions []client.CollectionVersion) ([]collection, error) {
	byID := make(map[string][]client.CollectionVersion)
	for _, version := range versions {
		if version.IsPlaceholder {
			// A migration's placeholder names a version Go minted but holds
			// no definition block of: there is nothing to carry. Go writes one
			// for a destination patched in before its definition and one for a
			// source it does not hold yet, which names no collection at all,
			// and the requirement refuses "a migration placeholder" without
			// carving out the orphan form.
			return nil, fmt.Errorf(
				"%s at version %s is a migration placeholder, which this converter "+
					"does not carry: finish or clear the migration on the Go node first",
				placeNamed(version), version.VersionID)
		}
		id := version.CollectionID
		if id == "" || id == client.OrphanCollectionID {
			// A version that names no collection and is no placeholder: there
			// is no collection for it to be a version of.
			continue
		}
		if _, err := cid.Parse(id); err != nil {
			return nil, fmt.Errorf("collection %s has a collection ID that is not a CID: %w",
				version.Name, err)
		}
		if _, err := cid.Parse(version.VersionID); err != nil {
			return nil, fmt.Errorf("collection %s has a version ID that is not a CID: %w",
				version.Name, err)
		}
		if version.IsEmbeddedOnly {
			// A GraphQL interface collection is embedded-only: it is not
			// directly queryable and others embed it. No definition block carries
			// that bit, so a restore would serve it as a queryable collection.
			return nil, fmt.Errorf(
				"collection %s is embedded-only (a GraphQL interface), whose embedded-only "+
					"bit this converter does not carry: convert a store without one", version.Name)
		}
		if version.Query.HasValue() && version.IsMaterialized {
			// A materialized view caches its rows; the import sets every view
			// non-materialized, since the definition block a view is does not
			// carry the bit, so a restored one would answer from its source and
			// show a source write without a refresh.
			return nil, fmt.Errorf(
				"collection %s is a materialized view, whose materialization this "+
					"converter does not carry: convert a store without one", version.Name)
		}
		if query := version.Query.Value(); query.Transform.HasValue() {
			// A view whose query carries a lens transform is registered on the
			// Rust node only from a lens record, which the converter writes for
			// a version migration, not for a view's query: the restored view
			// would answer every query with "transform not found".
			return nil, fmt.Errorf(
				"collection %s is a view whose query has a lens transform, which this "+
					"converter does not carry: convert a store without one", version.Name)
		}
		if len(version.VectorEmbeddings) > 0 {
			// The embedding configuration is not in Go's definition block and
			// the backup format has no record for it, so a restored collection
			// would generate no vector from the configured text.
			return nil, fmt.Errorf(
				"collection %s generates embedding vectors automatically for fields %s, "+
					"whose configuration this converter does not carry: convert a store "+
					"without one", version.Name, strings.Join(embeddingFields(version), ", "))
		}
		if fields := fieldsWithDefaults(version); len(fields) > 0 {
			// Go stores field defaults only in the collection version, not in a
			// field's definition block, so a restore from blocks alone would lose
			// them and create omitting the field would store no default.
			return nil, fmt.Errorf(
				"collection %s has field defaults on fields %s, which Go stores only in "+
					"the collection version and no definition block carries: convert a "+
					"store without one", version.Name, strings.Join(fields, ", "))
		}
		if fields := fieldsWithSize(version); len(fields) > 0 {
			// Like a default, a field's size constraint is only in the collection
			// version, so a restore from blocks alone would not enforce it.
			return nil, fmt.Errorf(
				"collection %s has size constraints on fields %s, which Go stores only "+
					"in the collection version and no definition block carries: convert a "+
					"store without one", version.Name, strings.Join(fields, ", "))
		}
		byID[id] = append(byID[id], version)
	}
	ids := make([]string, 0, len(byID))
	for id := range byID {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	collections := make([]collection, 0, len(ids))
	for _, id := range ids {
		versions := byID[id]
		ordered, err := oldestFirst(versions)
		if err != nil {
			return nil, err
		}
		active := ordered[len(ordered)-1]
		for _, version := range ordered {
			if version.IsActive {
				active = version
			}
		}
		collections = append(collections, collection{
			ID:       id,
			name:     active.Name,
			active:   active,
			versions: ordered,
		})
	}
	sort.Slice(collections, func(i, j int) bool { return collections[i].name < collections[j].name })
	return collections, nil
}

// oldestFirst orders a collection's versions with each one after the version it
// migrates from, as the Rust exporter does: a version's depth is one past its
// predecessor's, a version whose predecessor this store does not hold is at
// depth zero, and versions at the same depth come in version-ID order.
//
// The depth walk is what makes a fork (two versions patched from one) an order
// rather than an error: Go's `PatchCollection` can migrate an inactive version,
// so a collection's versions are a tree, and only a version that is its own
// ancestor is refused.
func oldestFirst(versions []client.CollectionVersion) ([]client.CollectionVersion, error) {
	at := make(map[string]int, len(versions))
	for position := range versions {
		at[versions[position].VersionID] = position
	}
	depth := make([]int, len(versions))
	known := make([]bool, len(versions))
	for start := range versions {
		chain := make([]int, 0, len(versions))
		onChain := make(map[int]bool, len(versions))
		position := start
		base := 0
		for {
			if known[position] {
				base = depth[position] + 1
				break
			}
			if onChain[position] {
				return nil, fmt.Errorf(
					"collection %s has a cycle in its versions: %s migrates from itself",
					versions[position].Name, versions[position].VersionID)
			}
			onChain[position] = true
			chain = append(chain, position)
			previous := versions[position].PreviousVersion.Value()
			if previous.SourceCollectionID == "" {
				break
			}
			parent, held := at[previous.SourceCollectionID]
			if !held {
				// A version whose predecessor this store does not hold: the
				// chain is as complete as the store is, and the missing
				// version cannot be invented.
				break
			}
			position = parent
		}
		for position := len(chain) - 1; position >= 0; position-- {
			depth[chain[position]] = base
			known[chain[position]] = true
			base++
		}
	}
	order := make([]int, len(versions))
	for position := range order {
		order[position] = position
	}
	sort.Slice(order, func(a, b int) bool {
		left, right := order[a], order[b]
		if depth[left] != depth[right] {
			return depth[left] < depth[right]
		}
		return versions[left].VersionID < versions[right].VersionID
	})
	ordered := make([]client.CollectionVersion, len(versions))
	for position, index := range order {
		ordered[position] = versions[index]
	}
	return ordered, nil
}

// embeddingFields returns the fields a version's automatic embedding
// configurations name, sorted and without repeats.
func embeddingFields(version client.CollectionVersion) []string {
	seen := make(map[string]bool)
	var fields []string
	for _, embedding := range version.VectorEmbeddings {
		for _, name := range append([]string{embedding.FieldName}, embedding.Fields...) {
			if name == "" || seen[name] {
				continue
			}
			seen[name] = true
			fields = append(fields, name)
		}
	}
	sort.Strings(fields)
	return fields
}

// fieldsWithDefaults returns the names of the version's fields that have a
// default value, sorted.
func fieldsWithDefaults(version client.CollectionVersion) []string {
	var fields []string
	for _, field := range version.Fields {
		if field.DefaultValue != nil {
			fields = append(fields, field.Name)
		}
	}
	sort.Strings(fields)
	return fields
}

// fieldsWithSize returns the names of the version's fields with a size
// constraint, sorted.
func fieldsWithSize(version client.CollectionVersion) []string {
	var fields []string
	for _, field := range version.Fields {
		if field.Size != 0 {
			fields = append(fields, field.Name)
		}
	}
	sort.Strings(fields)
	return fields
}

// placeNamed names a version for a refusal: its collection's name, or the fact
// that it names no collection.
func placeNamed(version client.CollectionVersion) string {
	if version.Name == "" {
		return "the version that names no collection"
	}
	return "collection " + version.Name
}

// writeDefinition writes the definition block of the version, and every block
// it links, each after the blocks it links.
func writeDefinition(archive *car.Archive, s *store.Store, versionID string, written map[string]bool) error {
	c, err := cid.Parse(versionID)
	if err != nil {
		return fmt.Errorf("version ID %q: %w", versionID, err)
	}
	if written[c.String()] {
		return nil
	}
	order, err := linksFirst(s, []cid.Cid{c}, written)
	if err != nil {
		return err
	}
	for _, block := range order {
		bytes, err := s.ReadBlock(block)
		if err != nil {
			return err
		}
		if err := archive.Block(block, bytes); err != nil {
			return err
		}
	}
	return nil
}

// linksFirst returns the blocks roots reach that written does not hold, each
// after every block it links, and adds every one it returns to written.
func linksFirst(s *store.Store, roots []cid.Cid, written map[string]bool) ([]cid.Cid, error) {
	var order []cid.Cid
	type frame struct {
		cid   cid.Cid
		links []cid.Cid
		next  int
	}
	open := make(map[string]bool)
	var stack []*frame
	for _, root := range roots {
		if written[root.String()] || open[root.String()] {
			continue
		}
		links, err := blockLinks(s, root)
		if err != nil {
			return nil, err
		}
		open[root.String()] = true
		stack = append(stack, &frame{cid: root, links: links})
		for len(stack) > 0 {
			top := stack[len(stack)-1]
			if top.next < len(top.links) {
				link := top.links[top.next]
				top.next++
				if written[link.String()] || open[link.String()] {
					continue
				}
				links, err := blockLinks(s, link)
				if err != nil {
					return nil, err
				}
				open[link.String()] = true
				stack = append(stack, &frame{cid: link, links: links})
				continue
			}
			stack = stack[:len(stack)-1]
			delete(open, top.cid.String())
			// Marked written as it pops, so a block a later path reaches
			// again is not descended into or written twice.
			if !written[top.cid.String()] {
				written[top.cid.String()] = true
				order = append(order, top.cid)
			}
		}
	}
	return order, nil
}

// blockLinks returns the CIDs the block names.
func blockLinks(s *store.Store, c cid.Cid) ([]cid.Cid, error) {
	bytes, err := s.ReadBlock(c)
	if err != nil {
		return nil, err
	}
	return car.BlockLinks(c, bytes)
}

// writeVersionState writes one collection version's state record.
func writeVersionState(archive *car.Archive, collectionID string, version client.CollectionVersion) error {
	indexes, err := indexDefs(version)
	if err != nil {
		return err
	}
	encrypted := make([]string, 0, len(version.EncryptedIndexes))
	for _, index := range version.EncryptedIndexes {
		encrypted = append(encrypted, index.FieldName)
	}
	relations, err := relationFields(version)
	if err != nil {
		return err
	}
	state := car.VersionState{
		CollectionID:     collectionID,
		VersionID:        version.VersionID,
		Active:           version.IsActive,
		Indexes:          indexes,
		EncryptedIndexes: encrypted,
		Branchable:       version.IsBranchable,
		CollectionSet:    collectionSet(version),
		Relations:        relations,
	}
	// The order is written with the relations, and only then: a collection
	// with no relation needs none.
	if len(relations) > 0 {
		state.FieldOrder = fieldOrder(version)
	}
	// The policy the version is under, whose body and relationships the
	// backup carries too (`planAccess`).
	if policy := version.Policy.Value(); policy.ID != "" {
		state.Policy = &car.PolicyRef{ID: policy.ID, Resource: policy.ResourceName}
	}
	if err := archive.Version(state); err != nil {
		return fmt.Errorf("collection %s at version %s: %w", version.Name, version.VersionID, err)
	}
	return nil
}

// fieldOrder is the order the version keeps its fields in, as its definition
// states it: a patch appends the fields it adds, so neither the blocks nor the
// names say where a field belongs.
func fieldOrder(version client.CollectionVersion) []string {
	order := make([]string, 0, len(version.Fields))
	for _, field := range version.Fields {
		order = append(order, field.Name)
	}
	return order
}

// collectionSet is the version's place in a collection set, when it is in one:
// a set member's ID is in no definition block, so the record is where a reader
// learns which member a version is.
func collectionSet(version client.CollectionVersion) *car.CollectionSetRef {
	set := version.CollectionSet.Value()
	if set.CollectionSetID == "" {
		return nil
	}
	return &car.CollectionSetRef{ID: set.CollectionSetID, RelativeID: set.RelativeID}
}

// relationFields is the version's relation fields, both sides of each relation,
// with the shape of every field no definition block carries.
//
// A relation's secondary side and the ID field beside a single-object relation
// are local-only: Go writes no field block for them (its `Delta` skips a field
// with a relation name that is not primary, and the ID field beside such a
// relation has an empty `FieldID`), so a reader rebuilding the version from
// blocks alone has neither. Their whole shape goes in the record, as it does in
// the Rust exporter's.
func relationFields(version client.CollectionVersion) ([]car.RelationField, error) {
	relations := make([]car.RelationField, 0, len(version.Fields))
	for _, field := range version.Fields {
		relationName := field.RelationName.Value()
		if relationName == "" {
			// A field in no relation: its definition block states it.
			continue
		}
		relation := car.RelationField{
			Name:         field.Name,
			RelationName: relationName,
			Primary:      field.IsPrimary,
		}
		if !carriedByABlock(field) {
			// No block carries it, so the record carries its shape.
			target, err := fieldTarget(version, field)
			if err != nil {
				return nil, err
			}
			relation.Uncarried = &car.UncarriedField{
				ID:     field.FieldID,
				Target: target,
				Crdt:   uint8(field.Typ),
				// Go's custom CRDTs are not carried: its `CType` has no custom
				// code, so a field's CRDT is always one of the native six.
			}
		}
		relations = append(relations, relation)
	}
	return relations, nil
}

// carriedByABlock is whether a definition block states the field's kind and
// CRDT.
//
// A relation's secondary side holds no value, so no block states it; a
// self-reference that names no relative is this collection's own ID, and
// `Delta` leaves it out of the blocks too. A block also omits whether a
// relation side holds an array: a primary array relation would otherwise come
// back with its array flag false. A patch writes a block for the
// self-reference, holding no kind at all, never for the first. So a field a
// block states is one whose FieldID is that block's CID: an empty ID is a field
// nothing numbered, and a numeric one is a field a patch numbered without a
// block to go with it. The Rust exporter decides the same way.
func carriedByABlock(field client.CollectionFieldDescription) bool {
	if _, err := cid.Parse(field.FieldID); err != nil {
		return false
	}
	if field.RelationName.HasValue() && !field.IsPrimary {
		return false
	}
	if kind, ok := field.Kind.(*client.SelfKind); ok && kind.RelativeID == "" {
		return false
	}
	if field.Kind != nil && field.Kind.IsObject() && field.Kind.IsArray() {
		return false
	}
	return true
}

// fieldTarget is what a field no definition block carries holds, as the record
// states it.
func fieldTarget(
	version client.CollectionVersion,
	field client.CollectionFieldDescription,
) (car.Target, error) {
	switch kind := field.Kind.(type) {
	case client.ScalarKind:
		return car.Target{Variant: car.TargetKind, Kind: uint8(kind)}, nil
	case client.ScalarArrayKind:
		return car.Target{Variant: car.TargetKind, Kind: uint8(kind)}, nil
	case *client.CollectionKind:
		return car.Target{
			Variant:    car.TargetCollection,
			Collection: kind.CollectionID,
			Array:      kind.Array,
		}, nil
	case *client.SelfKind:
		if kind.RelativeID == "" {
			// A relation to this collection itself.
			return car.Target{Variant: car.TargetThis, Array: kind.Array}, nil
		}
		relative, err := strconv.Atoi(kind.RelativeID)
		if err != nil {
			return car.Target{}, fmt.Errorf(
				"collection %s field %s names relative %q in its set, which is not a number",
				version.Name, field.Name, kind.RelativeID)
		}
		return car.Target{Variant: car.TargetRelative, Relative: relative, Array: kind.Array}, nil
	case *client.NamedKind:
		return car.Target{}, fmt.Errorf(
			"collection %s field %s relates to %q, which is a name and no collection: "+
				"the stored version was never resolved",
			version.Name, field.Name, kind.Name)
	default:
		return car.Target{}, fmt.Errorf(
			"collection %s field %s is a relation with no target to carry: %T",
			version.Name, field.Name, field.Kind)
	}
}

// indexDefs maps the Go node's index descriptions onto the record's shape: the
// kind's whole configuration, never the node's local index ID.
func indexDefs(version client.CollectionVersion) ([]car.IndexDef, error) {
	defs := make([]car.IndexDef, 0, len(version.Indexes))
	for _, index := range version.Indexes {
		fields := make([]car.IndexField, 0, len(index.Fields))
		for _, field := range index.Fields {
			fields = append(fields, car.IndexField{Name: field.Name, Descending: field.Descending})
		}
		def, err := indexDef(index, fields)
		if err != nil {
			return nil, fmt.Errorf("collection %s: %w", version.Name, err)
		}
		defs = append(defs, def)
	}
	return defs, nil
}

// indexDef maps one index description onto the record's shape.
func indexDef(index client.IndexDescription, fields []car.IndexField) (car.IndexDef, error) {
	kind := index.Kind
	if kind == client.IndexKindVector {
		config, err := kindConfig(index)
		if err != nil {
			return car.IndexDef{}, fmt.Errorf("index %s: %w", index.Name, err)
		}
		// A vector index names the fields the vector lives in: the Rust
		// importer refuses an index with no field, and the names are the
		// ones Go's own GetFields answers.
		fields := make([]car.IndexField, 0, len(index.Fields))
		for _, field := range index.GetFields() {
			fields = append(fields, car.IndexField{Name: field.Name})
		}
		return car.IndexDef{
			Name:   index.Name,
			Unique: false,
			Fields: fields,
			Kind:   "vector",
			Config: config,
		}, nil
	}
	// An ordered index's config is its uniqueness, and nothing else.
	unique := index.GetUnique()
	config, err := car.FromJSON(map[string]any{"Unique": unique})
	if err != nil {
		return car.IndexDef{}, err
	}
	return car.IndexDef{
		Name:   index.Name,
		Unique: unique,
		Fields: fields,
		Kind:   "ordered",
		Config: config,
	}, nil
}

// kindConfig is the kind's configuration as the record carries it: the Go
// description's JSON, read back into DAG-CBOR.
func kindConfig(index client.IndexDescription) (car.Value, error) {
	bytes, err := json.Marshal(index.KindDescription)
	if err != nil {
		return nil, err
	}
	return car.FromJSONBytes(bytes)
}
