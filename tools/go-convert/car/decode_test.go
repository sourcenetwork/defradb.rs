package car

import (
	"math"
	"testing"
)

// TestDecodeFloats requires a block holding a float to decode, at any width
// DAG-CBOR writes one in: a node's index configuration can hold a number, and a
// block the converter walks must read rather than refuse it.
func TestDecodeFloats(t *testing.T) {
	for _, tc := range []struct {
		name  string
		bytes []byte
		want  float64
	}{
		{"a double", []byte{0xfb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0}, 1},
		{"a single", []byte{0xfa, 0x3f, 0x80, 0, 0}, 1},
		{"a half", []byte{0xf9, 0x3c, 0x00}, 1},
		{"a negative zero", []byte{0xf9, 0x80, 0x00}, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, err := Decode(tc.bytes)
			if err != nil {
				t.Fatalf("decode: %v", err)
			}
			value, ok := got.(float64)
			if !ok {
				t.Fatalf("a float decoded to %T", got)
			}
			if value != tc.want {
				t.Fatalf("decoded %v, want %v", value, tc.want)
			}
		})
	}

	t.Run("a truncated double", func(t *testing.T) {
		if _, err := Decode([]byte{0xfb, 0x3f, 0xf0}); err == nil {
			t.Fatal("a truncated float decoded")
		}
	})

	t.Run("past the end", func(t *testing.T) {
		if _, err := Decode(nil); err == nil {
			t.Fatal("an empty block decoded")
		}
	})

	t.Run("a map holding a float", func(t *testing.T) {
		// {"a": 1.5}: a map whose value is a float is what a record's
		// configuration looks like.
		bytes := []byte{0xa1, 0x61, 'a', 0xf9, 0x3e, 0x00}
		got, err := Decode(bytes)
		if err != nil {
			t.Fatalf("decode: %v", err)
		}
		held, _ := got.(map[string]any)
		if held["a"] != 1.5 {
			t.Fatalf("a map's float decoded to %v", held["a"])
		}
	})
}

// TestScanChargesFloats requires the decode budget to step over a float's
// payload: a record holding one must cost what it holds, not stop at its head
// and read the payload bytes as more items.
func TestScanChargesFloats(t *testing.T) {
	for _, tc := range []struct {
		name  string
		bytes []byte
	}{
		{"a half", []byte{0xf9, 0x3e, 0x00}},
		{"a single", []byte{0xfa, 0x3f, 0x80, 0, 0}},
		{"a double", []byte{0xfb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			charge, err := cost(tc.bytes)
			if err != nil {
				t.Fatalf("cost: %v", err)
			}
			if charge != itemBytes {
				t.Fatalf("a standalone float cost %d, want %d", charge, itemBytes)
			}
		})
	}
}

// TestHalfToFloat64 requires the half-precision widening to be IEEE 754's, not
// a shift of the bits into float64's place: the exponent biases differ.
func TestHalfToFloat64(t *testing.T) {
	for _, tc := range []struct {
		half uint16
		want float64
	}{
		{0x3c00, 1},
		{0x4000, 2},
		{0xbc00, -1},
		{0x0001, math.Ldexp(1, -24)},
		{0x7c00, math.Inf(1)},
	} {
		if got := halfToFloat64(tc.half); got != tc.want {
			t.Fatalf("halfToFloat64(%#04x) = %v, want %v", tc.half, got, tc.want)
		}
	}
	if !math.IsNaN(halfToFloat64(0x7e00)) {
		t.Fatal("a half NaN widened to a number")
	}
}
