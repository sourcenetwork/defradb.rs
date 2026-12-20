package convert

import (
	"bytes"
	"strings"
	"testing"

	"github.com/fxamacker/cbor/v2"
	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
)

// TestARelationSetIsCarried requires a version in a collection set to write the
// set into its record, and a field no block carries to write its whole shape:
// a set member's ID is in no definition block, so a reader rebuilding the
// version from blocks alone would lose which member it is and every secondary
// relation.
func TestARelationSetIsCarried(t *testing.T) {
	version := client.CollectionVersion{
		CollectionID: "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m",
		VersionID:    "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m",
		Name:         "Dog",
		CollectionSet: immutable.Some(client.CollectionSetDescription{
			CollectionSetID: "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m",
			RelativeID:      2,
		}),
		Fields: []client.CollectionFieldDescription{
			{
				// A field a block carries: its shape is the block's, so the
				// record states only the relation.
				FieldID:      "bafyreiaerf26gzt7g2gkk7fivz5uz6sryera476eczpo7awqudm347p3l4",
				Name:         "owner",
				Kind:         &client.CollectionKind{CollectionID: "bafyreicdzapaezl3xg22wjg5mu3in7wooqpn52jzazrigsayuan7eqlccq"},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("dog_user"),
				IsPrimary:    true,
			},
			{
				// A relation's secondary side: no block carries it.
				Name:         "dogs",
				Kind:         &client.CollectionKind{CollectionID: "bafyreicdzapaezl3xg22wjg5mu3in7wooqpn52jzazrigsayuan7eqlccq", Array: true},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("dog_user"),
				IsPrimary:    false,
			},
			{
				// The ID field beside a single-object relation, whose field
				// block is skipped too, and whose kind is a plain document ID.
				Name:         "_ownerID",
				Kind:         client.FieldKind_DocID,
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("dog_user"),
				IsPrimary:    true,
			},
			{
				// A field in no relation: not the record's.
				FieldID: "bafyreiaezc5g33yzhyzcgbyiv476lovyztyoliotzksdfogoep5ktgpedq",
				Name:    "name",
				Kind:    client.FieldKind_NILLABLE_STRING,
				Typ:     client.LWW_REGISTER,
			},
		},
	}

	set := collectionSet(version)
	if set == nil {
		t.Fatal("a version in a set wrote none")
	}
	if set.ID != version.CollectionSet.Value().CollectionSetID || set.RelativeID != 2 {
		t.Fatalf("the set is %+v, not the version's own", set)
	}

	relations, err := relationFields(version)
	if err != nil {
		t.Fatalf("read the relation fields: %v", err)
	}
	if len(relations) != 3 {
		t.Fatalf("the record carries %d relation fields, not three: %+v", len(relations), relations)
	}
	primary, secondary, companion := relations[0], relations[1], relations[2]
	if primary.Name != "owner" || primary.Uncarried != nil {
		t.Fatalf("a field a block carries is written with a shape or a wrong name: %+v", primary)
	}
	if !primary.Primary || secondary.Primary || !companion.Primary {
		t.Fatalf("a side's primary bit is wrong: %+v", relations)
	}
	if secondary.Uncarried == nil {
		t.Fatalf("a secondary relation is written with no shape, and no block carries it: %+v", secondary)
	}
	if secondary.Uncarried.Target.Variant != carTargetCollection ||
		!secondary.Uncarried.Target.Array {
		t.Fatalf("the secondary relation's target is %+v", secondary.Uncarried.Target)
	}
	if companion.Uncarried == nil {
		t.Fatalf("a relation's ID field is written with no shape, and no block carries it: %+v", companion)
	}
	if companion.Uncarried.Target.Variant != carTargetKind ||
		companion.Uncarried.Target.Kind != uint8(client.FieldKind_DocID) {
		t.Fatalf("the ID field's target is %+v, not the document ID kind", companion.Uncarried.Target)
	}
}

// TestASelfReferenceIsCarried requires a self-reference that names no relative
// to be written as a relation to this collection itself, and one that names a
// member of its set as that member's place: a set member's relation to another
// member has no collection ID to name, so the relative ID is the only target.
func TestASelfReferenceIsCarried(t *testing.T) {
	version := client.CollectionVersion{
		Name: "Person",
		Fields: []client.CollectionFieldDescription{
			{
				Name:         "mentor",
				Kind:         &client.SelfKind{},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("mentors"),
			},
			{
				Name:         "students",
				Kind:         &client.SelfKind{RelativeID: "3", Array: true},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("mentors"),
				IsPrimary:    false,
			},
		},
	}

	relations, err := relationFields(version)
	if err != nil {
		t.Fatalf("read the relation fields: %v", err)
	}
	if len(relations) != 2 {
		t.Fatalf("the record carries %d relation fields, not two: %+v", len(relations), relations)
	}
	first := relations[0].Uncarried
	if first == nil || first.Target.Variant != carTargetThis {
		t.Fatalf("a self-reference to the collection itself is written as %+v", first)
	}
	second := relations[1].Uncarried
	if second == nil || second.Target.Variant != carTargetRelative ||
		second.Target.Relative != 3 || !second.Target.Array {
		t.Fatalf("a self-reference to a set member is written as %+v", second)
	}
}

// TestANamedRelationIsRefused requires a relation whose kind is still a name to
// be refused: the store holds no collection for it, so the record could name no
// target, and the restored version would be one the node's own parser never
// wrote.
func TestANamedRelationIsRefused(t *testing.T) {
	version := client.CollectionVersion{
		Name: "Dog",
		Fields: []client.CollectionFieldDescription{{
			Name:         "owner",
			Kind:         &client.NamedKind{Name: "User"},
			Typ:          client.LWW_REGISTER,
			RelationName: immutable.Some("dog_user"),
		}},
	}

	if _, err := relationFields(version); err == nil {
		t.Fatal("a relation whose kind is a name was carried")
	} else if !strings.Contains(err.Error(), "never resolved") {
		t.Fatalf("the refusal does not say why: %v", err)
	}
}

// The record's target variant names, aliased so a test says which one it means
// without importing the car package for a string.
const (
	carTargetKind       = "kind"
	carTargetCollection = "collection"
	carTargetRelative   = "relative"
	carTargetThis       = "this"
)


// TestARelationsRecordDecodesWithTheSpecsKeys requires the record's bytes to
// name every inner key the spec and the Rust reader use: `serde`'s container
// rename does not reach inside an enum's struct variant, so a `relative_id`
// beside a `relativeId` is a file one side writes and the other refuses. Every
// variant is here, since each has keys of its own.
func TestARelationsRecordDecodesWithTheSpecsKeys(t *testing.T) {
	const collection = "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m"
	version := client.CollectionVersion{
		CollectionID: collection,
		VersionID:    "bafyreignnfga3vinwqt2awokqzfmovoggde2bug3q4xcq4ys6yxhwbzn3m",
		Name:         "Person",
		Fields: []client.CollectionFieldDescription{
			{FieldID: "1", Name: "_docID", Kind: client.FieldKind_DocID, Typ: client.LWW_REGISTER},
			{
				FieldID:      "2",
				Name:         "friend",
				Kind:         &client.SelfKind{},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("person_person"),
				IsPrimary:    true,
			},
			{
				FieldID:      "3",
				Name:         "parent",
				Kind:         &client.SelfKind{RelativeID: "1"},
				Typ:          client.LWW_REGISTER,
				RelationName: immutable.Some("person_person"),
				IsPrimary:    true,
			},
			{
				FieldID: "4",
				Name:    "owner",
				Kind:    &client.CollectionKind{CollectionID: collection, Array: true},
				Typ:     client.LWW_REGISTER,
				// A secondary side: no block carries it.
				RelationName: immutable.Some("person_person"),
			},
		},
	}
	relations, err := relationFields(version)
	if err != nil {
		t.Fatalf("read the relation fields: %v", err)
	}
	// A custom CRDT's name is written beside its code, which no Go store
	// holds: set it here so the key is exercised. `carriedByABlock` leaves
	// every unnumbered field to the record, so it is the field's whole shape.
	relations = append(relations, car.RelationField{
		Name:         "nickname",
		RelationName: "person_person",
		Uncarried: &car.UncarriedField{
			ID:         "5",
			Target:     car.Target{Variant: car.TargetKind, Kind: uint8(client.FieldKind_NILLABLE_STRING)},
			Crdt:       uint8(client.LWW_REGISTER),
			CustomCrdt: "my_crdt",
		},
	})
	record := car.VersionState{
		CollectionID: version.CollectionID,
		VersionID:    version.VersionID,
		Active:       true,
		Indexes:      nil,
		Relations:    relations,
		FieldOrder:   fieldOrder(version),
	}
	encoded, err := record.Encode()
	if err != nil {
		t.Fatalf("encode the record: %v", err)
	}
	decoded := decodeRecord(t, encoded)
	order, ok := decoded["fieldOrder"].([]any)
	if !ok || len(order) != 4 || order[0] != "_docID" || order[3] != "owner" {
		t.Fatalf("the record's field order is %v", decoded["fieldOrder"])
	}
	fields, ok := decoded["relations"].([]any)
	if !ok || len(fields) != 4 {
		t.Fatalf("the record's relations are %v", fields)
	}
	for _, want := range []struct {
		name   string
		target map[string]any
	}{
		// A self-reference that names no relative is the collection itself.
		{"friend", map[string]any{"this": map[string]any{"array": false}}},
		// One inside a set names its relative, and the key is `relativeId`.
		{"parent", map[string]any{"relative": map[string]any{"relativeId": float64(1), "array": false}}},
		// A relation to another collection names it, and array says which way.
		{"owner", map[string]any{"collection": map[string]any{
			"id":    collectionBytes(t, collection),
			"array": true,
		}}},
		// A field no block states can hold a scalar, whose variant is the code.
		{"nickname", map[string]any{"kind": float64(client.FieldKind_NILLABLE_STRING)}},
	} {
		field := findRelation(t, fields, want.name)
		uncarried := mapOf(t, field["uncarried"])
		target := mapOf(t, uncarried["target"])
		if len(target) != 1 {
			t.Fatalf("%s's target names %d variants: %v", want.name, len(target), target)
		}
		for variant, wantValue := range want.target {
			got, ok := target[variant]
			if !ok {
				t.Fatalf("%s's target variant is %v, not %s", want.name, target, variant)
			}
			if want.name == "nickname" {
				inner := mapOf(t, map[string]any{"kind": wantValue})
				if !sameValue(got, inner["kind"]) {
					t.Fatalf("%s's kind is %v, not %v", want.name, got, inner["kind"])
				}
				continue
			}
			wantInner := mapOf(t, wantValue)
			gotInner := mapOf(t, got)
			if len(gotInner) != len(wantInner) {
				t.Fatalf("%s's %s names %v, not %v", want.name, variant, gotInner, wantInner)
			}
			for key, value := range wantInner {
				// A decoder answers a number under any Go numeric type, and
				// a CID as the bytes it is written as.
				if !sameValue(gotInner[key], value) {
					t.Fatalf("%s's %s.%s is %v, not %v", want.name, variant, key, gotInner[key], value)
				}
			}
		}
		if want.name == "nickname" {
			if want := "my_crdt"; uncarried["customCrdt"] != want {
				t.Fatalf("nickname's custom CRDT is %v, not %v", uncarried["customCrdt"], want)
			}
		}
	}
}

// collectionBytes is the bytes a CID is written as, which is how a decoder
// answers it.
func collectionBytes(t *testing.T, text string) []byte {
	t.Helper()
	parsed, err := cid.Decode(text)
	if err != nil {
		t.Fatalf("%s is not a CID: %v", text, err)
	}
	return parsed.Bytes()
}

// sameValue compares two decoded values, taking any Go numeric type for another
// and a CID for the bytes it is written as.
func sameValue(got, want any) bool {
	if wantBytes, ok := want.([]byte); ok {
		gotBytes, ok := got.([]byte)
		return ok && bytes.Equal(gotBytes, wantBytes)
	}
	if number, ok := want.(float64); ok {
		switch other := got.(type) {
		case float64:
			return other == number
		case int64:
			return float64(other) == number
		case uint64:
			return float64(other) == number
		default:
			return false
		}
	}
	return got == want
}

// findRelation is the relation named `name` in a decoded record.
func findRelation(t *testing.T, fields []any, name string) map[string]any {
	t.Helper()
	for _, candidate := range fields {
		field := mapOf(t, candidate)
		if field["name"] == name {
			return field
		}
	}
	t.Fatalf("%s is in no relation: %v", name, fields)
	return nil
}

// decodeRecord reads a record's bytes with `cbor.DecOptions` that keep every
// map's keys text, so the record's inner keys can be named.
func decodeRecord(t *testing.T, encoded []byte) map[string]any {
	t.Helper()
	mode, err := cbor.DecOptions{}.DecMode()
	if err != nil {
		t.Fatalf("read the decoder: %v", err)
	}
	var decoded map[string]any
	if err := mode.Unmarshal(encoded, &decoded); err != nil {
		t.Fatalf("decode the record: %v", err)
	}
	return decoded
}

// mapOf is one of a decoded record's maps.
func mapOf(t *testing.T, value any) map[string]any {
	t.Helper()
	switch value := value.(type) {
	case map[string]any:
		return value
	case map[any]any:
		out := make(map[string]any, len(value))
		for key, item := range value {
			out[key.(string)] = item
		}
		return out
	default:
		t.Fatalf("a record's map is %T: %v", value, value)
		return nil
	}
}

// TestAPrimaryArrayRelationIsUncarried requires a primary relation side that
// holds an array to write its whole shape: Go's field block omits whether a
// relation side holds many, so treating the parity field's array as carried by
// its block would lose the array flag on restore.
func TestAPrimaryArrayRelationIsUncarried(t *testing.T) {
	version := client.CollectionVersion{
		Name: "Dog",
		Fields: []client.CollectionFieldDescription{{
			FieldID:      "bafyreiaerf26gzt7g2gkk7fivz5uz6sryera476eczpo7awqudm347p3l4",
			Name:         "owners",
			Kind:         &client.CollectionKind{CollectionID: "bafyreicdzapaezl3xg22wjg5mu3in7wooqpn52jzazrigsayuan7eqlccq", Array: true},
			Typ:          client.LWW_REGISTER,
			RelationName: immutable.Some("owners"),
			IsPrimary:    true,
		}},
	}
	relations, err := relationFields(version)
	if err != nil {
		t.Fatalf("read the relation fields: %v", err)
	}
	if len(relations) != 1 {
		t.Fatalf("the record carries %d relation fields, not one: %+v", len(relations), relations)
	}
	if relations[0].Uncarried == nil {
		t.Fatalf("a primary array relation was treated as carried by its block: %+v", relations[0])
	}
	if relations[0].Uncarried.Target.Variant != carTargetCollection || !relations[0].Uncarried.Target.Array {
		t.Fatalf("the primary array relation's target is %+v", relations[0].Uncarried.Target)
	}
}
