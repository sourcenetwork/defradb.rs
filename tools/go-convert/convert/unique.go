package convert

import (
	"fmt"
	"math"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/sourcenetwork/defradb/client"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// checkUnique refuses a store two of whose live documents hold the same value
// of a unique index their collection's active version has: the restored node
// rebuilds every index from the documents, and that one would not build. Go
// lets this happen when the index was added over documents that already
// collided: its build over them does not refuse the shared value. Every
// colliding value is named once, with its first two holders, per index and in
// DocID order.
//
// A document's values are the ones Go's store holds for it now, each read as
// the index sees it: an array is each of its elements, a JSON value each of
// its leaves with its path, and a nil, a missing field or an empty array is in
// no unique check, as on both nodes. A document stored at another version than
// the active one is read through the lens migrations between them first, as
// Go reads it, so the check sees what the restored node indexes; one a lens
// cannot migrate refuses the store.
func checkUnique(s *store.Store, collections []collection, documents []document, lenses []lensBlock) error {
	var collisions []string
	var lens *migrator
	for i := range collections {
		owner := &collections[i]
		indexes := uniqueIndexes(owner.active)
		if len(indexes) == 0 || owner.shortID == 0 {
			continue
		}
		fieldIDs, err := s.FieldShortIDs(owner.shortID)
		if err != nil {
			return err
		}
		indexed := make(map[string]bool)
		for _, index := range indexes {
			for _, field := range index.GetFields() {
				indexed[field.Name] = true
			}
		}
		byID := make(map[string]client.CollectionFieldDescription, len(owner.active.Fields))
		for _, field := range owner.active.Fields {
			if field.FieldID != "" {
				byID[field.FieldID] = field
			}
		}
		holders := make([]map[string]*holder, len(indexes))
		for i := range holders {
			holders[i] = make(map[string]*holder)
		}
		for _, doc := range documents {
			if doc.collection != owner {
				continue
			}
			deleted, err := s.Deleted(owner.shortID, doc.ref.DocShortID)
			if err != nil {
				return err
			}
			if deleted {
				continue
			}
			stored, err := s.FieldValues(owner.shortID, doc.ref.DocShortID)
			if err != nil {
				return err
			}
			version, err := s.DocumentVersion(owner.shortID, doc.ref.DocShortID)
			if err != nil {
				return err
			}
			// A document at another version holds that version's values, which
			// the restored node migrates before it indexes them.
			off := version != "" && version != owner.active.VersionID
			values := make(map[string]any, len(stored))
			for short, raw := range stored {
				fieldID, mapped := fieldIDs[short]
				if !mapped {
					return fmt.Errorf(
						"document %s of collection %s holds a value under field short ID %d, "+
							"which the store maps to no field: the store is damaged",
						doc.ref.DocID, owner.name, short)
				}
				field, held := byID[fieldID]
				if !held || (!off && !indexed[field.Name]) {
					continue
				}
				value, err := car.Decode(raw)
				if err != nil {
					return fmt.Errorf("document %s field %s does not decode: %w",
						doc.ref.DocID, field.Name, err)
				}
				values[field.Name] = value
			}
			if off {
				if lens == nil {
					lens = newMigrator(collections, lenses)
				}
				values, err = lens.migrate(doc.ref.DocID, version, owner.active, values)
				if err != nil {
					return fmt.Errorf("document %s, stored at version %s, cannot be migrated to "+
						"version %s: %w", doc.ref.DocID, version, owner.active.VersionID, err)
				}
			}
			for i, index := range indexes {
				keys, err := indexKeys(index, owner.active, values)
				if err != nil {
					return fmt.Errorf("document %s: %w", doc.ref.DocID, err)
				}
				for _, key := range keys {
					first, report := claim(holders[i], key, doc.ref.DocID)
					if report {
						collisions = append(collisions, fmt.Sprintf(
							"collection %s, unique index %s: documents %s and %s both hold %s",
							owner.name, index.Name, first, doc.ref.DocID, key))
					}
				}
			}
		}
	}
	if len(collisions) > 0 {
		return fmt.Errorf(
			"the restored node could not build a unique index, because documents share "+
				"its value (%s): make the values differ on the Go node, or drop the index, "+
				"then convert again", strings.Join(collisions, "; "))
	}
	return nil
}

// holder is the first document to hold a key of a unique index, and whether
// the key's collision has been reported.
type holder struct {
	doc      string
	reported bool
}

// claim records that docID holds key. It returns the first holder and true
// when docID is the second to hold it, and false for the first holder, a
// repeat by the same document, and every holder after the second: a value is
// named once.
func claim(held map[string]*holder, key, docID string) (string, bool) {
	first, ok := held[key]
	if !ok {
		held[key] = &holder{doc: docID}
		return "", false
	}
	if first.doc == docID || first.reported {
		return "", false
	}
	first.reported = true
	return first.doc, true
}

// uniqueIndexes is the version's unique ordered indexes.
func uniqueIndexes(version client.CollectionVersion) []client.IndexDescription {
	var unique []client.IndexDescription
	for _, index := range version.Indexes {
		if index.Kind != client.IndexKindVector && index.GetUnique() {
			unique = append(unique, index)
		}
	}
	return unique
}

// indexKeys is every key the document holds in the index: one term of each
// field, every combination of them, leaving out any that holds a nil.
func indexKeys(
	index client.IndexDescription,
	version client.CollectionVersion,
	values map[string]any,
) ([]string, error) {
	keys := []string{""}
	for position, indexed := range index.GetFields() {
		field, held := fieldNamed(version, indexed.Name)
		if !held {
			return nil, fmt.Errorf("index %s names field %s, which the version does not hold",
				index.Name, indexed.Name)
		}
		terms, err := indexTerms(field.Kind, values[indexed.Name])
		if err != nil {
			return nil, fmt.Errorf("field %s: %w", field.Name, err)
		}
		if len(terms) == 0 {
			// Every term was a nil: the document is in no unique check.
			return nil, nil
		}
		next := make([]string, 0, len(keys)*len(terms))
		for _, key := range keys {
			for _, term := range terms {
				if position > 0 {
					next = append(next, key+", "+term)
				} else {
					next = append(next, term)
				}
			}
		}
		keys = next
	}
	return keys, nil
}

// fieldNamed is the version's field of that name.
func fieldNamed(version client.CollectionVersion, name string) (client.CollectionFieldDescription, bool) {
	for _, field := range version.Fields {
		if field.Name == name {
			return field, true
		}
	}
	return client.CollectionFieldDescription{}, false
}

// indexTerms is the terms one field's stored value puts in an index, nils left
// out: the value of a scalar, each distinct element of an array, and each leaf
// of a JSON value with its path, the way the restored node's index keys them.
func indexTerms(kind client.FieldKind, value any) ([]string, error) {
	if value == nil {
		return nil, nil
	}
	if kind == client.FieldKind_NILLABLE_JSON || kind == client.FieldKind_JSON {
		return jsonTerms(value)
	}
	if arrayKind, ok := kind.(client.ScalarArrayKind); ok {
		items, ok := value.([]any)
		if !ok {
			return nil, fmt.Errorf("stored value %v is not the array its kind is", value)
		}
		seen := make(map[string]bool, len(items))
		var terms []string
		for _, item := range items {
			if item == nil {
				continue
			}
			term, err := scalarTerm(arrayKind.SubKind(), item)
			if err != nil {
				return nil, err
			}
			if !seen[term] {
				seen[term] = true
				terms = append(terms, term)
			}
		}
		sort.Strings(terms)
		return terms, nil
	}
	term, err := scalarTerm(kind, value)
	if err != nil {
		return nil, err
	}
	return []string{term}, nil
}

// scalarTerm is one scalar as the index compares it: a time by its instant, a
// 32-bit float at its own precision, and every number by its value.
func scalarTerm(kind client.FieldKind, value any) (string, error) {
	switch kind {
	case client.FieldKind_NILLABLE_DATETIME, client.FieldKind_DATETIME:
		text, ok := value.(string)
		if !ok {
			return "", fmt.Errorf("stored time %v is not text", value)
		}
		at, err := time.Parse(time.RFC3339Nano, text)
		if err != nil {
			return "", fmt.Errorf("stored time %q: %w", text, err)
		}
		return strconv.Quote(at.UTC().Format(time.RFC3339Nano)), nil
	case client.FieldKind_NILLABLE_FLOAT32, client.FieldKind_FLOAT32:
		number, err := toFloat(value)
		if err != nil {
			return "", err
		}
		return formatFloat(float64(float32(number)), 32), nil
	case client.FieldKind_NILLABLE_FLOAT64, client.FieldKind_FLOAT64:
		number, err := toFloat(value)
		if err != nil {
			return "", err
		}
		return formatFloat(number, 64), nil
	}
	switch v := value.(type) {
	case string:
		return strconv.Quote(v), nil
	case uint64:
		return strconv.FormatUint(v, 10), nil
	case int64:
		return strconv.FormatInt(v, 10), nil
	case bool:
		return strconv.FormatBool(v), nil
	case []byte:
		return fmt.Sprintf("0x%x", v), nil
	case float64:
		return formatFloat(v, 64), nil
	default:
		return fmt.Sprint(v), nil
	}
}

// toFloat reads a stored number, which CBOR may hold as an integer.
func toFloat(value any) (float64, error) {
	switch v := value.(type) {
	case float64:
		return v, nil
	case uint64:
		return float64(v), nil
	case int64:
		return float64(v), nil
	default:
		return math.NaN(), fmt.Errorf("stored number %v is not a number", value)
	}
}

// jsonTerms is each leaf of a JSON value with its path, as the restored node's
// index keys them: every scalar, null included, at the path of object
// properties leading to it, an array's position not part of the path, and
// arrays and objects inside arrays walked too. An empty array is in no unique
// check. A document holding one term twice holds it once.
func jsonTerms(value any) ([]string, error) {
	held := make(map[string]bool)
	var walk func(value any, path string) error
	walk = func(value any, path string) error {
		switch v := value.(type) {
		case map[string]any:
			for key, child := range v {
				if err := walk(child, path+"."+strconv.Quote(key)); err != nil {
					return err
				}
			}
		case []any:
			for _, child := range v {
				if err := walk(child, path+"[]"); err != nil {
					return err
				}
			}
		case nil:
			held[path+"=null"] = true
		case string:
			held[path+"="+strconv.Quote(v)] = true
		case bool:
			held[path+"="+strconv.FormatBool(v)] = true
		case float64:
			held[path+"="+formatFloat(v, 64)] = true
		default:
			return fmt.Errorf("stored JSON holds %T, which JSON has no such value of", value)
		}
		return nil
	}
	if err := walk(jsonValue(value), ""); err != nil {
		return nil, err
	}
	terms := make([]string, 0, len(held))
	for term := range held {
		terms = append(terms, term)
	}
	sort.Strings(terms)
	return terms, nil
}

// formatFloat writes a number as the index compares it, both zeros one.
func formatFloat(number float64, bits int) string {
	if number == 0 {
		number = 0
	}
	return strconv.FormatFloat(number, 'g', -1, bits)
}

// jsonValue is a decoded CBOR value as Go's JSON reads one: every number a
// float64, and byte strings, which JSON has none of, as text.
func jsonValue(value any) any {
	switch v := value.(type) {
	case map[string]any:
		out := make(map[string]any, len(v))
		for key, item := range v {
			out[key] = jsonValue(item)
		}
		return out
	case []any:
		out := make([]any, len(v))
		for i, item := range v {
			out[i] = jsonValue(item)
		}
		return out
	case uint64:
		return float64(v)
	case int64:
		return float64(v)
	case []byte:
		return string(v)
	default:
		return v
	}
}
