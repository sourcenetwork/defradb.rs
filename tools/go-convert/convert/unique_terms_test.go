package convert

import (
	"math"
	"testing"

	"github.com/sourcenetwork/defradb/client"
)

// shareTerm says whether two stored values hold a term in common, which is
// when the restored node's unique index would refuse the second.
func shareTerm(t *testing.T, kind client.FieldKind, a, b any) bool {
	t.Helper()
	first, err := indexTerms(kind, a)
	if err != nil {
		t.Fatalf("terms of %v: %v", a, err)
	}
	second, err := indexTerms(kind, b)
	if err != nil {
		t.Fatalf("terms of %v: %v", b, err)
	}
	held := make(map[string]bool, len(first))
	for _, term := range first {
		held[term] = true
	}
	for _, term := range second {
		if held[term] {
			return true
		}
	}
	return false
}

// TestJSONTermsCollideAsTheRestoredIndexKeysThem pins the JSON cases where the
// restored node's unique index and a naive leaf walk disagree: an array
// element's position is not part of its key, arrays and objects inside arrays
// are keyed too, a JSON null is a value, an empty array is in no unique check,
// and a property named with a dot is not a nested one.
func TestJSONTermsCollideAsTheRestoredIndexKeysThem(t *testing.T) {
	kind := client.FieldKind_NILLABLE_JSON
	for _, c := range []struct {
		name    string
		a, b    any
		collide bool
	}{
		{"an element at another position", map[string]any{"tags": []any{"x", "y"}},
			map[string]any{"tags": []any{"z", "x"}}, true},
		{"an object inside an array", map[string]any{"items": []any{map[string]any{"k": uint64(1)}}},
			map[string]any{"items": []any{map[string]any{"k": uint64(1)}}}, true},
		{"a null leaf", map[string]any{"a": nil}, map[string]any{"a": nil}, true},
		{"an empty array", map[string]any{"a": []any{}}, map[string]any{"a": []any{}}, false},
		{"a dotted property", map[string]any{"a.b": uint64(1)},
			map[string]any{"a": map[string]any{"b": uint64(1)}}, false},
		{"an array and a property", map[string]any{"a": []any{uint64(1)}},
			map[string]any{"a": uint64(1)}, false},
	} {
		if got := shareTerm(t, kind, c.a, c.b); got != c.collide {
			t.Errorf("%s: collide = %v, want %v", c.name, got, c.collide)
		}
	}
}

// TestBothZerosAreOneTerm keys -0 and +0 as one value, as the index does.
func TestBothZerosAreOneTerm(t *testing.T) {
	negative := math.Copysign(0, -1)
	for _, kind := range []client.FieldKind{client.FieldKind_NILLABLE_FLOAT64, client.FieldKind_NILLABLE_FLOAT32} {
		if !shareTerm(t, kind, negative, float64(0)) {
			t.Errorf("kind %v: -0 and +0 are different terms", kind)
		}
	}
}
