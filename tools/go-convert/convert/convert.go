// Package convert turns a stopped Go node's store into the Rust node's CAR
// backup.
package convert

import (
	"encoding/json"
	"fmt"
	"io"
	"sort"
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
}

// Report says what the conversion wrote, for the caller to print.
type Report struct {
	// Collections is each collection's name with its versions written.
	Collections []CollectionReport
	// Blocks is how many blocks were written.
	Blocks int
	// Trailer is the CID naming the backup.
	Trailer cid.Cid
}

// CollectionReport is one collection the conversion wrote.
type CollectionReport struct {
	Name     string
	Versions int
}

// Run converts the Go store opened as s, writing the archive into w.
func Run(s *store.Store, w io.Writer, options Options) (*Report, error) {
	peer, err := s.PeerID()
	if err != nil {
		return nil, fmt.Errorf("read the node's peer ID: %w", err)
	}
	archive, err := car.NewArchive(w, car.FrameTarget, car.CompressionLevel)
	if err != nil {
		return nil, err
	}
	header := car.Header{Kind: "full", Created: options.Created, Node: peer}
	if err := archive.Header(header); err != nil {
		return nil, err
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

	report := &Report{}
	written := make(map[string]bool)
	lenses, err := lensBlocks(s, collections)
	if err != nil {
		return nil, err
	}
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
			Name:     collection.active.Name,
			Versions: len(collection.versions),
		})
	}

	// The migrations come after every version record, each with the blocks it
	// runs, before the documents phase 2 writes.
	if err := writeLenses(archive, lenses, written); err != nil {
		return nil, err
	}

	// No documents yet: phase 2 carries them. The trailer is written over the
	// definitions, so the file is a valid backup of the collections alone.
	trailer, err := archive.Finish()
	if err != nil {
		return nil, err
	}
	report.Trailer = trailer
	report.Blocks = len(written)
	return report, nil
}

// collection is one collection with every version it holds.
type collection struct {
	ID     string
	name   string
	active client.CollectionVersion
	// versions is the collection's versions, oldest first.
	versions []client.CollectionVersion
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
		if policy := version.Policy.Value(); policy.ID != "" {
			// Phase 1 carries the policy reference, never its body, so a
			// restore would synthesize a default body under this ID: a
			// policy nobody chose. Refused until phase 3 carries the body.
			return nil, fmt.Errorf(
				"collection %s is under policy %s, whose body this converter does not "+
					"carry yet (issue #4198): convert a store without a policied collection",
				version.Name, policy.ID)
		}
		if set := version.CollectionSet.Value(); set.CollectionSetID != "" {
			return nil, fmt.Errorf(
				"collection %s is in the relation set %s (collection %s), which defradb.rs's "+
					"backup format does not carry yet (see issue #4214): convert a store "+
					"without one",
				version.Name, set.CollectionSetID, id)
		}
		if fields := secondaryRelationFields(version); len(fields) > 0 {
			// Go saves no definition block for a relation's secondary side: it is
			// only in the version the node holds, so a restore from the blocks
			// alone would lose that side of the relation.
			return nil, fmt.Errorf(
				"collection %s has secondary relation fields %s, which Go stores only on "+
					"the node and no definition block carries: convert a store without one",
				version.Name, strings.Join(fields, ", "))
		}
		if fields := primaryRelationFields(version); len(fields) > 0 {
			// A relation field's block carries its target collection and kind, but
			// neither the relation name nor which side is primary, so a restore
			// from blocks alone would lose them (see issue #4321).
			return nil, fmt.Errorf(
				"collection %s has primary relation fields %s, whose relation name and "+
					"primary side no definition block carries (see issue #4321): convert a "+
					"store without one",
				version.Name, strings.Join(fields, ", "))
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

// secondaryRelationFields returns the names of the version's relation fields
// Go does not save in any definition block, sorted.
func secondaryRelationFields(version client.CollectionVersion) []string {
	var fields []string
	for _, field := range version.Fields {
		if field.RelationName.HasValue() && !field.IsPrimary {
			fields = append(fields, field.Name)
		}
	}
	sort.Strings(fields)
	return fields
}

// primaryRelationFields returns the names of the version's relation fields on
// the primary side, sorted. Their blocks carry the related collection but not
// the relation name or the primary flag.
func primaryRelationFields(version client.CollectionVersion) []string {
	var fields []string
	for _, field := range version.Fields {
		if field.RelationName.HasValue() && field.IsPrimary {
			fields = append(fields, field.Name)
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
	state := car.VersionState{
		CollectionID:     collectionID,
		VersionID:        version.VersionID,
		Active:           version.IsActive,
		Indexes:          indexes,
		EncryptedIndexes: encrypted,
		Branchable:       version.IsBranchable,
	}
	if err := archive.Version(state); err != nil {
		return fmt.Errorf("collection %s at version %s: %w", version.Name, version.VersionID, err)
	}
	return nil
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
