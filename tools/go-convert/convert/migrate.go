package convert

import (
	"fmt"

	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable/enumerable"
	"github.com/sourcenetwork/lens/host-go/engine"
	"github.com/sourcenetwork/lens/host-go/engine/module"
	"github.com/sourcenetwork/lens/host-go/runtimes/wazero"
)

// edge is one step between two adjacent versions of a collection: the lens
// that joins them, when it has one, run backwards when the step goes to the
// version the migration came from.
type edge struct {
	to       string
	block    *lensBlock
	backward bool
}

// migrator reads a document's stored values through the lens migrations
// between the version it is stored at and another, as Go's lensed fetcher
// does: forward to a newer version, backward (each module inverted, in
// reverse order) to an older one. It runs the same wasm modules Go does, on
// the wazero runtime Go ships.
type migrator struct {
	runtime  module.Runtime
	edges    map[string][]edge
	compiled map[string]module.Module
}

// newMigrator joins every version of every collection to the version it was
// migrated from, with the lens the join carries.
func newMigrator(collections []collection, lenses []lensBlock) *migrator {
	blocks := make(map[string]*lensBlock, len(lenses))
	for i := range lenses {
		blocks[lenses[i].record.Destination.String()] = &lenses[i]
	}
	m := &migrator{
		runtime:  wazero.New(),
		edges:    make(map[string][]edge),
		compiled: make(map[string]module.Module),
	}
	for _, c := range collections {
		for _, version := range c.versions {
			source := version.PreviousVersion.Value().SourceCollectionID
			if source == "" {
				continue
			}
			block := blocks[version.VersionID]
			m.edges[source] = append(m.edges[source], edge{to: version.VersionID, block: block})
			m.edges[version.VersionID] = append(m.edges[version.VersionID],
				edge{to: source, block: block, backward: true})
		}
	}
	return m
}

// path is the steps from one version to another, or false when the versions
// are not joined: a document at a version the store holds no link of is read
// as stored, as Go reads it.
func (m *migrator) path(from, to string) ([]edge, bool) {
	if from == to {
		return nil, true
	}
	type reached struct {
		prev string
		via  edge
	}
	seen := map[string]reached{from: {}}
	queue := []string{from}
	for len(queue) > 0 {
		at := queue[0]
		queue = queue[1:]
		for _, e := range m.edges[at] {
			if _, ok := seen[e.to]; ok {
				continue
			}
			seen[e.to] = reached{prev: at, via: e}
			if e.to != to {
				queue = append(queue, e.to)
				continue
			}
			var steps []edge
			for at := to; at != from; at = seen[at].prev {
				steps = append([]edge{seen[at].via}, steps...)
			}
			return steps, true
		}
	}
	return nil, false
}

// migrate returns the values of the fields of the active version the document
// holds after the migrations from its stored version, keyed by field name. A
// field the migrations leave out is nil, as Go's lensed fetcher reads it.
func (m *migrator) migrate(
	docID, from string,
	active client.CollectionVersion,
	values map[string]any,
) (map[string]any, error) {
	steps, joined := m.path(from, active.VersionID)
	if !joined {
		return values, nil
	}
	doc := make(map[string]any, len(values)+1)
	for name, value := range values {
		doc[name] = jsonValue(value)
	}
	doc["_docID"] = docID
	ran := false
	for _, step := range steps {
		if step.block == nil {
			continue
		}
		next, err := m.run(step.block, step.backward, doc)
		if err != nil {
			from, to := step.block.record.Source, step.block.record.Destination
			if step.backward {
				from, to = to, from
			}
			return nil, fmt.Errorf("migration %s -> %s: %w", from, to, err)
		}
		doc, ran = next, true
	}
	if !ran {
		return values, nil
	}
	migrated := make(map[string]any, len(active.Fields))
	for _, field := range active.Fields {
		if value, ok := doc[field.Name]; ok {
			migrated[field.Name] = integral(field.Kind, value)
		}
	}
	return migrated, nil
}

// run feeds one document through a migration's modules, in order or, going
// backwards, in reverse order with each one inverted.
func (m *migrator) run(block *lensBlock, backward bool, doc map[string]any) (map[string]any, error) {
	count := len(block.modules)
	if count == 0 {
		return doc, nil
	}
	instances := make([]module.Instance, 0, count)
	for i := 0; i < count; i++ {
		held := block.modules[i]
		if backward {
			held = block.modules[count-1-i]
		}
		compiled, err := m.module(held)
		if err != nil {
			return nil, err
		}
		var instance module.Instance
		if held.ref.Inverse != backward {
			instance, err = engine.NewInverse(compiled, held.params)
		} else {
			instance, err = engine.NewInstance(compiled, held.params)
		}
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", held.ref.Wasm, err)
		}
		instances = append(instances, instance)
	}
	pipe := engine.Append[map[string]any, map[string]any](
		enumerable.New([]map[string]any{doc}), instances...)
	yielded, err := pipe.Next()
	if err != nil {
		return nil, err
	}
	if !yielded {
		return nil, fmt.Errorf("the lens yields no document")
	}
	return pipe.Value()
}

// module compiles a lens module once.
func (m *migrator) module(held lensModule) (module.Module, error) {
	key := held.ref.Wasm.String()
	if compiled, ok := m.compiled[key]; ok {
		return compiled, nil
	}
	compiled, err := m.runtime.NewModule(held.raw)
	if err != nil {
		return nil, fmt.Errorf("module %s: %w", key, err)
	}
	m.compiled[key] = compiled
	return compiled, nil
}

// integral reads a lens's number as Go's lensed fetcher does for an integer
// field: JSON has only floats, and Go truncates them.
func integral(kind client.FieldKind, value any) any {
	switch kind {
	case client.FieldKind_INT, client.FieldKind_NILLABLE_INT:
		if number, ok := value.(float64); ok {
			return int64(number)
		}
	case client.FieldKind_INT_ARRAY, client.FieldKind_NILLABLE_INT_ARRAY:
		if items, ok := value.([]any); ok {
			out := make([]any, len(items))
			for i, item := range items {
				out[i] = item
				if number, ok := item.(float64); ok {
					out[i] = int64(number)
				}
			}
			return out
		}
	}
	return value
}
