package car

import (
	"bytes"
	"encoding/json"
	"fmt"
	"strconv"
)

// FromJSON decodes JSON into an item this package writes as DAG-CBOR.
func FromJSONBytes(raw []byte) (Value, error) {
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.UseNumber()
	var decoded any
	if err := decoder.Decode(&decoded); err != nil {
		return nil, err
	}
	return FromJSON(decoded)
}

// FromJSON converts a decoded JSON value into an item this package writes as
// DAG-CBOR, so a value the Go node stored as JSON can be carried as a record's
// opaque config.
func FromJSON(v any) (Value, error) {
	switch value := v.(type) {
	case nil:
		return Null{}, nil
	case bool:
		return Bool(value), nil
	case string:
		return Text(value), nil
	case json.Number:
		return numberItem(value)
	case float64:
		return numberItem(json.Number(formatFloat(value)))
	case []any:
		items := make(Array, 0, len(value))
		for _, item := range value {
			converted, err := FromJSON(item)
			if err != nil {
				return nil, err
			}
			items = append(items, converted)
		}
		return items, nil
	case map[string]any:
		out := make(Map, len(value))
		for key, item := range value {
			converted, err := FromJSON(item)
			if err != nil {
				return nil, err
			}
			out[key] = converted
		}
		return out, nil
	default:
		return nil, fmt.Errorf("cannot carry a %T as DAG-CBOR", v)
	}
}

// formatFloat is the shortest text that reads back as the same float, which is
// what a carried configuration must keep.
func formatFloat(f float64) string { return strconv.FormatFloat(f, 'g', -1, 64) }

// numberItem is a JSON number as a DAG-CBOR integer when it has one, else a
// float.
func numberItem(number json.Number) (Value, error) {
	if n, err := number.Int64(); err == nil {
		if n < 0 {
			return NegInt(uint64(-1 - n)), nil
		}
		return Uint(uint64(n)), nil
	}
	f, err := number.Float64()
	if err != nil {
		return nil, err
	}
	// A whole number too large for an int64 keeps its float form rather than
	// silently rounding into another integer.
	return Float(f), nil
}
