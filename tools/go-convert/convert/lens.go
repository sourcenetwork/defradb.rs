package convert

import (
	"encoding/json"
	"fmt"

	"github.com/ipfs/go-cid"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// lensModule is one module a migration applies: its block, its direction and
// its arguments.
type lensModule struct {
	ref  car.LensRef
	wasm []byte
	// raw is the module's wasm, and params its arguments decoded from the JSON
	// text Go stored, for the conversion to run the module.
	raw    []byte
	params map[string]any
}

// lensBlock is one migration: the record the archive writes for it, and the
// modules it runs, each with its wasm as the archive writes it.
type lensBlock struct {
	record  car.LensState
	modules []lensModule
}

// lensBlocks returns each version's migration, collection by collection,
// oldest version first: the versions it joins and the modules it applies. A
// version whose predecessor names no transform has none.
func lensBlocks(s *store.Store, collections []collection) ([]lensBlock, error) {
	var blocks []lensBlock
	for _, collection := range collections {
		for _, version := range collection.versions {
			previous := version.PreviousVersion.Value()
			transform := previous.Transform.Value()
			if transform == "" {
				continue
			}
			config, err := cid.Parse(transform)
			if err != nil {
				return nil, fmt.Errorf("collection %s: migration %q is not a CID: %w",
					version.Name, transform, err)
			}
			source, err := cid.Parse(previous.SourceCollectionID)
			if err != nil {
				return nil, fmt.Errorf("collection %s: migration source %q is not a CID: %w",
					version.Name, previous.SourceCollectionID, err)
			}
			destination, err := cid.Parse(version.VersionID)
			if err != nil {
				return nil, fmt.Errorf("collection %s: migration destination %q is not a CID: %w",
					version.Name, version.VersionID, err)
			}
			modules, err := lensModules(s, config)
			if err != nil {
				return nil, fmt.Errorf("collection %s: migration %s: %w", version.Name, config, err)
			}
			refs := make([]car.LensRef, 0, len(modules))
			for _, module := range modules {
				refs = append(refs, module.ref)
			}
			blocks = append(blocks, lensBlock{
				record: car.LensState{
					Source:      source,
					Destination: destination,
					Lenses:      refs,
				},
				modules: modules,
			})
		}
	}
	return blocks, nil
}

// lensModules reads the modules a config block names, each with its wasm as
// one whole block: Go may cut a lens's wasm into chunks, and the Rust host
// takes a block's bytes whole.
func lensModules(s *store.Store, config cid.Cid) ([]lensModule, error) {
	value, err := decodeBlock(s, config)
	if err != nil {
		return nil, err
	}
	links, err := linkList(value, "modules")
	if err != nil {
		return nil, fmt.Errorf("config block: %w", err)
	}
	modules := make([]lensModule, 0, len(links))
	for _, link := range links {
		value, err := decodeBlock(s, link)
		if err != nil {
			return nil, err
		}
		fields, ok := value.(map[string]any)
		if !ok {
			return nil, fmt.Errorf("module %s is not a map", link)
		}
		lens, ok := fields["lens"].(cid.Cid)
		if !ok {
			return nil, fmt.Errorf("module %s names no lens block", link)
		}
		wasm, err := lensWasm(s, lens)
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", link, err)
		}
		inverse, _ := fields["inverse"].(bool)
		arguments, err := lensArguments(fields["arguments"])
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", link, err)
		}
		params, err := lensParams(fields["arguments"])
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", link, err)
		}
		block, err := car.Encode(car.Struct{}.Field("wasmBytes", car.Bytes(wasm)))
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", link, err)
		}
		wasmCID, err := car.RecordCID(block)
		if err != nil {
			return nil, fmt.Errorf("module %s: %w", link, err)
		}
		modules = append(modules, lensModule{
			ref:  car.LensRef{Wasm: wasmCID, Inverse: inverse, Arguments: arguments},
			wasm: block,
			raw:  wasm,

			params: params,
		})
	}
	return modules, nil
}

// lensWasm returns the wasm bytes of the lens block the CID names, joining
// the chunks of one Go cut up.
func lensWasm(s *store.Store, c cid.Cid) ([]byte, error) {
	value, err := decodeBlock(s, c)
	if err != nil {
		return nil, err
	}
	fields, ok := value.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("lens block %s is not a map", c)
	}
	if wasm, ok := fields["wasmBytes"].([]byte); ok {
		return wasm, nil
	}
	chunks, ok := fields["chunks"].([]any)
	if !ok {
		return nil, fmt.Errorf("lens block %s holds neither wasm bytes nor chunks", c)
	}
	var joined []byte
	for _, chunk := range chunks {
		link, ok := chunk.(cid.Cid)
		if !ok {
			return nil, fmt.Errorf("lens block %s holds a chunk that is not a link", c)
		}
		value, err := decodeBlock(s, link)
		if err != nil {
			return nil, err
		}
		fields, ok := value.(map[string]any)
		if !ok {
			return nil, fmt.Errorf("lens chunk %s is not a map", link)
		}
		bytes, ok := fields["wasmBytes"].([]byte)
		if !ok {
			return nil, fmt.Errorf("lens chunk %s holds no wasm bytes", link)
		}
		joined = append(joined, bytes...)
	}
	return joined, nil
}

// lensArguments reads a module's arguments: each value is the JSON text Go
// stored, which the Rust host decodes before handing it to the module.
func lensArguments(value any) (map[string]car.Value, error) {
	if value == nil {
		return nil, nil
	}
	items, ok := value.([]any)
	if !ok {
		return nil, fmt.Errorf("arguments are not a list")
	}
	if len(items) == 0 {
		return nil, nil
	}
	arguments := make(map[string]car.Value, len(items))
	for _, item := range items {
		pair, ok := item.(map[string]any)
		if !ok {
			return nil, fmt.Errorf("an argument is not a pair")
		}
		key, ok := pair["key"].(string)
		if !ok {
			return nil, fmt.Errorf("an argument has no key")
		}
		encoded, ok := pair["value"].(string)
		if !ok {
			return nil, fmt.Errorf("argument %q is not text", key)
		}
		arguments[key] = car.Text(encoded)
	}
	return arguments, nil
}

// lensParams decodes a module's arguments, each the JSON text Go stored, into
// the values the module's `set_param` takes.
func lensParams(value any) (map[string]any, error) {
	items, _ := value.([]any)
	if len(items) == 0 {
		return nil, nil
	}
	params := make(map[string]any, len(items))
	for _, item := range items {
		pair, _ := item.(map[string]any)
		key, _ := pair["key"].(string)
		encoded, _ := pair["value"].(string)
		var decoded any
		if err := json.Unmarshal([]byte(encoded), &decoded); err != nil {
			return nil, fmt.Errorf("argument %q is not JSON: %w", key, err)
		}
		params[key] = decoded
	}
	return params, nil
}

// decodeBlock returns the DAG-CBOR value of the block the CID names.
func decodeBlock(s *store.Store, c cid.Cid) (any, error) {
	bytes, err := s.ReadBlock(c)
	if err != nil {
		return nil, err
	}
	value, err := car.Decode(bytes)
	if err != nil {
		return nil, fmt.Errorf("block %s does not decode: %w", c, err)
	}
	return value, nil
}

// linkList returns the links a value holds under key.
func linkList(value any, key string) ([]cid.Cid, error) {
	fields, ok := value.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("the value is not a map")
	}
	items, ok := fields[key].([]any)
	if !ok {
		return nil, fmt.Errorf("%q is not a list", key)
	}
	links := make([]cid.Cid, 0, len(items))
	for _, item := range items {
		link, ok := item.(cid.Cid)
		if !ok {
			return nil, fmt.Errorf("%q holds a value that is not a link", key)
		}
		links = append(links, link)
	}
	return links, nil
}

// writeLenses writes each migration's record, then the wasm blocks it runs,
// each block once.
func writeLenses(archive *car.Archive, blocks []lensBlock, written map[string]bool) error {
	for _, block := range blocks {
		if err := archive.Lens(block.record); err != nil {
			return fmt.Errorf("migration %s -> %s: %w",
				block.record.Source, block.record.Destination, err)
		}
	}
	for _, block := range blocks {
		for _, module := range block.modules {
			if written[module.ref.Wasm.String()] {
				continue
			}
			if err := archive.Block(module.ref.Wasm, module.wasm); err != nil {
				return err
			}
			written[module.ref.Wasm.String()] = true
		}
	}
	return nil
}
