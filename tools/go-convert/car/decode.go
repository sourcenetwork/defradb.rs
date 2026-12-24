package car

import (
	"encoding/binary"
	"fmt"
	"math"
	"sort"

	"github.com/ipfs/go-cid"
)

// Decode returns the DAG-CBOR value of the bytes: maps as map[string]any, lists
// as []any, strings as string, byte strings as []byte, integers as uint64 or
// int64, links as cid.Cid, and null, booleans as themselves.
func Decode(bytes []byte) (any, error) {
	v, end, err := decodeAt(bytes, 0)
	if err != nil {
		return nil, err
	}
	if end != len(bytes) {
		return nil, fmt.Errorf("%d trailing bytes", len(bytes)-end)
	}
	return v, nil
}

// decodeFloat reads the float whose head is at at, as a float64 whatever width
// the item was written in.
func decodeFloat(bytes []byte, at int) (any, int, error) {
	width := floatWidth(bytes[at] & 0x1f)
	head := at + 1
	if width == 0 {
		return nil, 0, fmt.Errorf("unsupported simple value at %d", at)
	}
	if head+width > len(bytes) {
		return nil, 0, fmt.Errorf("truncated float at %d", at)
	}
	raw := bytes[head : head+width]
	var value float64
	switch width {
	case 2:
		value = halfToFloat64(binary.BigEndian.Uint16(raw))
	case 4:
		value = float64(math.Float32frombits(binary.BigEndian.Uint32(raw)))
	case 8:
		value = math.Float64frombits(binary.BigEndian.Uint64(raw))
	}
	return value, head + width, nil
}

// floatWidth is the payload of a float head, or 0 for an info value that is not
// one.
func floatWidth(info byte) int {
	switch info {
	case 25:
		return 2
	case 26:
		return 4
	case 27:
		return 8
	default:
		return 0
	}
}

// halfToFloat64 widens an IEEE 754 binary16 value, whose exponent bias and
// mantissa width differ from float64's, so it cannot be shifted into place.
func halfToFloat64(half uint16) float64 {
	sign := 1.0
	if half&0x8000 != 0 {
		sign = -1
	}
	exponent := int(half>>10) & 0x1f
	mantissa := float64(half & 0x03ff)
	switch exponent {
	case 0:
		return sign * math.Ldexp(mantissa, -24)
	case 0x1f:
		if mantissa == 0 {
			return math.Inf(int(sign))
		}
		return math.NaN()
	default:
		return sign * math.Ldexp(1+mantissa/1024, exponent-15)
	}
}

func decodeAt(bytes []byte, at int) (any, int, error) {
	if at < 0 || at >= len(bytes) {
		return nil, 0, fmt.Errorf("truncated value at %d", at)
	}
	first := bytes[at]
	major := first >> 5
	info := first & 0x1f
	if major == 7 && floatWidth(info) != 0 {
		// A float's payload would read as a huge integer in the width loop
		// below, so it is taken here, where its head is one byte.
		return decodeFloat(bytes, at)
	}
	var n uint64
	head := at + 1
	switch {
	case info < 24:
		n = uint64(info)
	case info <= 27:
		width := 1 << (info - 24)
		if head+width > len(bytes) {
			return nil, 0, fmt.Errorf("truncated head")
		}
		for i := range width {
			n = n<<8 | uint64(bytes[head+i])
		}
		head += width
	default:
		return nil, 0, fmt.Errorf("indefinite length or reserved value at %d", at)
	}
	switch major {
	case 0:
		return n, head, nil
	case 1:
		if n > math.MaxInt64 {
			return nil, 0, fmt.Errorf("negative integer at %d is past the int64 range", at)
		}
		return -1 - int64(n), head, nil
	case 2:
		if n > uint64(len(bytes)-head) {
			return nil, 0, fmt.Errorf("truncated byte string")
		}
		return bytes[head : head+int(n)], head + int(n), nil
	case 3:
		if n > uint64(len(bytes)-head) {
			return nil, 0, fmt.Errorf("truncated text")
		}
		if !validUTF8(bytes[head : head+int(n)]) {
			return nil, 0, fmt.Errorf("text is not UTF-8")
		}
		return string(bytes[head : head+int(n)]), head + int(n), nil
	case 4:
		items := make([]any, 0, min(n, 1024))
		for range n {
			item, next, err := decodeAt(bytes, head)
			if err != nil {
				return nil, 0, err
			}
			items = append(items, item)
			head = next
		}
		return items, head, nil
	case 5:
		entries := make(map[string]any, min(n, 1024))
		for range n {
			key, next, err := decodeAt(bytes, head)
			if err != nil {
				return nil, 0, err
			}
			name, ok := key.(string)
			if !ok {
				return nil, 0, fmt.Errorf("map key at %d is not text", head)
			}
			value, next, err := decodeAt(bytes, next)
			if err != nil {
				return nil, 0, err
			}
			entries[name] = value
			head = next
		}
		return entries, head, nil
	case 6:
		if n != linkTag {
			// Another tag wraps one item; the item is what the caller reads.
			value, next, err := decodeAt(bytes, head)
			return value, next, err
		}
		value, next, err := decodeAt(bytes, head)
		if err != nil {
			return nil, 0, err
		}
		raw, ok := value.([]byte)
		if !ok || len(raw) < 2 || raw[0] != 0 {
			return nil, 0, fmt.Errorf("link at %d is not a 0x00-prefixed CID", at)
		}
		link, err := cid.Cast(raw[1:])
		if err != nil {
			return nil, 0, fmt.Errorf("link at %d: %w", at, err)
		}
		return link, next, nil
	case 7:
		switch n {
		case 20:
			return false, head, nil
		case 21:
			return true, head, nil
		case 22:
			return nil, head, nil
		default:
			return nil, 0, fmt.Errorf("unsupported simple value %d at %d", n, at)
		}
	default:
		return nil, 0, fmt.Errorf("unsupported major type %d at %d", major, at)
	}
}

// Links returns every CID the value holds, in document order, without
// descending into the items a link itself holds.
func Links(v any) []cid.Cid {
	var links []cid.Cid
	var walk func(any)
	walk = func(v any) {
		switch value := v.(type) {
		case cid.Cid:
			links = append(links, value)
		case []any:
			for _, item := range value {
				walk(item)
			}
		case map[string]any:
			// Go randomizes map iteration, so the keys are sorted: the same
			// block must name its links in the same order every run, or the
			// archive's block order, and its bytes, change run to run.
			keys := make([]string, 0, len(value))
			for key := range value {
				keys = append(keys, key)
			}
			sort.Strings(keys)
			for _, key := range keys {
				walk(value[key])
			}
		}
	}
	walk(v)
	return links
}

// BlockLinks returns every CID the block's bytes name.
func BlockLinks(c cid.Cid, bytes []byte) ([]cid.Cid, error) {
	v, err := Decode(bytes)
	if err != nil {
		return nil, fmt.Errorf("block %s does not decode: %w", c, err)
	}
	return Links(v), nil
}
