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
// colliding pair is named, one per index and value, in DocID order.
//
// A document's values are the ones Go's store holds for it now, each read as
// the index sees it: an array is each of its elements, a JSON value each of
// its leaves with its path, and a nil, a missing field or an empty array is in
// no unique check, as on both nodes.
func checkUnique(s *store.Store, collections []collection, documents []document) error {
	var collisions []string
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
		fields := make(map[string]client.CollectionFieldDescription, len(owner.active.Fields))
		for _, field := range owner.active.Fields {
			if field.FieldID != "" {
				fields[field.FieldID] = field
			}
		}
		holders := make([]map[string]string, len(indexes))
		for i := range holders {
			holders[i] = make(map[string]string)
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
			values := make(map[string]any, len(stored))
			for short, raw := range stored {
				field, held := fields[fieldIDs[short]]
				if !held {
					continue
				}
				value, err := car.Decode(raw)
				if err != nil {
					return fmt.Errorf("document %s field %s does not decode: %w",
						doc.ref.DocID, field.Name, err)
				}
				values[field.Name] = value
			}
			for i, index := range indexes {
				keys, err := indexKeys(index, owner.active, values)
				if err != nil {
					return fmt.Errorf("document %s: %w", doc.ref.DocID, err)
				}
				for _, key := range keys {
					holder, held := holders[i][key]
					if !held {
						holders[i][key] = doc.ref.DocID
						continue
					}
					if holder == doc.ref.DocID {
						continue
					}
					collisions = append(collisions, fmt.Sprintf(
						"collection %s, unique index %s: documents %s and %s both hold %s",
						owner.name, index.Name, holder, doc.ref.DocID, key))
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
// of a JSON value with its path, the way Go's index generators read them.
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
		return strconv.FormatFloat(float64(float32(number)), 'g', -1, 32), nil
	case client.FieldKind_NILLABLE_FLOAT64, client.FieldKind_FLOAT64:
		number, err := toFloat(value)
		if err != nil {
			return "", err
		}
		return strconv.FormatFloat(number, 'g', -1, 64), nil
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
		return strconv.FormatFloat(v, 'g', -1, 64), nil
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

// jsonTerms is each leaf of a JSON value with its path, as Go's JSON index
// generator visits them: leaves only, array positions in the path, and an
// array's elements without recursing into nested arrays. A null leaf is in no
// unique check, and neither is an empty array.
func jsonTerms(value any) ([]string, error) {
	json, err := client.NewJSON(jsonValue(value))
	if err != nil {
		return nil, err
	}
	var terms []string
	err = client.TraverseJSON(json, func(leaf client.JSON) error {
		if leaf.IsNull() {
			return nil
		}
		if items, ok := leaf.Array(); ok && len(items) == 0 {
			return nil
		}
		text, err := leaf.MarshalJSON()
		if err != nil {
			return err
		}
		terms = append(terms, leaf.GetPath().String()+"="+string(text))
		return nil
	},
		client.TraverseJSONOnlyLeaves(),
		client.TraverseJSONWithArrayIndexInPath(),
		client.TraverseJSONVisitArrayElements(false),
	)
	if err != nil {
		return nil, err
	}
	return terms, nil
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
