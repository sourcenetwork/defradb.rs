package convert

import (
	"maps"
	"strings"
	"testing"

	"github.com/sourcenetwork/acp_core/pkg/types"
	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

const did = "did:key:z7r8otaVCDgbS1VsaZyH4NP5sEDQ62zBFmAEsUrCqPktPQrEytwQu8ytVjAXd1LbHxi5xDXewYavXLf9K9wXSm8UR4gXd"

func relationshipRecord(object string, subject *types.Subject, archived bool) *types.RelationshipRecord {
	return &types.RelationshipRecord{
		Relationship: &types.Relationship{
			Object:   &types.Object{Resource: "article", Id: object},
			Relation: "reader",
			Subject:  subject,
		},
		Archived: archived,
	}
}

func actorSubject(id string) *types.Subject {
	return &types.Subject{Subject: &types.Subject_Actor{Actor: &types.Actor{Id: id}}}
}

func objectSubjectOf(resource, id string) *types.Subject {
	return &types.Subject{Subject: &types.Subject_Object{Object: &types.Object{Resource: resource, Id: id}}}
}

func actorSetSubject(resource, id, relation string) *types.Subject {
	return &types.Subject{Subject: &types.Subject_ActorSet{ActorSet: &types.ActorSet{
		Object: &types.Object{Resource: resource, Id: id}, Relation: relation}}}
}

func allActors() *types.Subject {
	return &types.Subject{Subject: &types.Subject_AllActors{AllActors: &types.AllActors{}}}
}

func translated(t *testing.T, id, definition string) rustPolicy {
	t.Helper()
	policy, err := translatePolicy(id, definition)
	if err != nil {
		t.Fatalf("translate policy %s: %v", id, err)
	}
	return policy
}

// TestASubjectIsNamedAsTheRustNodeReadsIt requires each kind of Go subject to
// be written as the Rust node's import parses a relationship's subject: an
// actor by its DID, every actor as `*`, an object's relation as
// `resource:object#relation`, and an object as `resource:object`, quoted when
// its ID holds a `#`. A subject the Rust node would read as something else, or
// not at all, is refused: an actor whose DID it does not accept, and an object
// of a resource named `did`, which it reads as an actor.
func TestASubjectIsNamedAsTheRustNodeReadsIt(t *testing.T) {
	provider := "did:opk:" + strings.Repeat("0123456789abcdef", 4)
	for _, tc := range []struct {
		subject *types.Subject
		want    string
	}{
		{actorSubject(did), did},
		{actorSubject(provider), provider},
		{allActors(), "*"},
		{actorSetSubject("group", "g1", "member"), "group:g1#member"},
		{objectSubjectOf("group", "g1"), "group:g1"},
		{objectSubjectOf("group", "a#b"), `group:"a#b"`},
	} {
		got, err := subjectOf(tc.subject)
		if err != nil {
			t.Errorf("%s: %v", tc.want, err)
			continue
		}
		if got.text != tc.want {
			t.Errorf("got %s, want %s", got.text, tc.want)
		}
	}
	for _, subject := range []*types.Subject{
		actorSubject("not-a-did"),
		actorSubject("did:web:example.com"),
		actorSubject("did:opk:" + strings.Repeat("0123456789ABCDEF", 4)),
		actorSubject("did:opk:abc"),
		objectSubjectOf("group", `a"b`),
		objectSubjectOf("a:b", "c"),
		objectSubjectOf("did", "key"),
		actorSetSubject("did", "key", "member"),
	} {
		if got, err := subjectOf(subject); err == nil {
			t.Errorf("%v named as %s", subject, got.text)
		}
	}
}

// TestOnlyARelationshipOnAHeldObjectIsCarried requires a relationship to be
// carried only when its object is one the backup holds under that policy
// resource, as the Rust exporter carries them, and an archived one on a held
// object to be refused by name rather than carried live or dropped.
func TestOnlyARelationshipOnAHeldObjectIsCarried(t *testing.T) {
	covered := map[governed]map[string]bool{
		{policy: "p", resource: "article"}: {"bae-held": true},
	}
	policy := translated(t, "p", fixturePolicy)
	held := relationshipRecord("bae-held", actorSubject(did), false)
	relationship, keep, err := relationshipOf(policy, held, covered)
	if err != nil || !keep {
		t.Fatalf("a held document's relationship: keep %v, %v", keep, err)
	}
	if relationship.Policy != "p" || relationship.Resource != "article" ||
		relationship.Object != "bae-held" || relationship.Relation != "reader" || relationship.Subject != did {
		t.Errorf("relationship %+v", relationship)
	}
	for _, record := range []*types.RelationshipRecord{
		relationshipRecord("bae-other", actorSubject(did), false),
		relationshipRecord("bae-other", actorSubject(did), true),
	} {
		if _, keep, err := relationshipOf(policy, record, covered); keep || err != nil {
			t.Errorf("an object the backup does not hold: keep %v, %v", keep, err)
		}
	}
	if _, keep, err := relationshipOf(translated(t, "other", fixturePolicy), held, covered); keep || err != nil {
		t.Errorf("another policy's object: keep %v, %v", keep, err)
	}
	archived := relationshipRecord("bae-held", actorSubject(did), true)
	if _, _, err := relationshipOf(policy, archived, covered); err == nil ||
		!strings.Contains(err.Error(), "bae-held") || !strings.Contains(err.Error(), "archived") {
		t.Errorf("an archived relationship on a held document: %v", err)
	}
}

// TestARelationshipThePolicyRefusesIsNotCarried requires a relationship the
// Rust node's import refuses against its policy to be refused before anything
// is written, naming it, rather than failing the restore after the documents
// are in: a relation the resource does not have, a subject naming a resource
// or relation the policy does not have, and a subject the relation's types do
// not admit. Each subject the types admit is carried.
func TestARelationshipThePolicyRefusesIsNotCarried(t *testing.T) {
	policy := translated(t, "q", `name: q
resources:
- name: article
  relations:
  - name: editor
    types: [actor:individual]
  - name: member
    types: [group->member]
  - name: reader
    types: [actor]
  - name: linked
  - name: viewer
    types: [actor, group->member]
  - name: parent
    types: [group]
- name: group
  relations:
  - name: member
    types: [actor]`)
	covered := map[governed]map[string]bool{{policy: "q", resource: "article"}: {"bae-held": true}}
	record := func(relation string, subject *types.Subject) *types.RelationshipRecord {
		held := relationshipRecord("bae-held", subject, false)
		held.Relationship.Relation = relation
		return held
	}
	for name, tc := range map[string]struct {
		record *types.RelationshipRecord
		admit  bool
	}{
		"an actor reader":                      {record("reader", actorSubject(did)), true},
		"every actor as reader":                {record("reader", allActors()), true},
		"an actor object as reader":            {record("reader", objectSubjectOf("actor", did)), true},
		"an individual editor":                 {record("editor", actorSubject(did)), true},
		"a group's members":                    {record("member", actorSetSubject("group", "g1", "member")), true},
		"anything on an unrestricted relation": {record("linked", objectSubjectOf("group", "g1")), true},
		"an actor viewer":                      {record("viewer", actorSubject(did)), true},
		"a group's members as viewer":          {record("viewer", actorSetSubject("group", "g1", "member")), true},
		"a group as parent":                    {record("parent", objectSubjectOf("group", "g1")), true},
		"a relation the resource lacks":        {record("nobody", actorSubject(did)), false},
		"every actor as an individual":         {record("editor", allActors()), false},
		"a group's members as reader":          {record("reader", actorSetSubject("group", "g1", "member")), false},
		"another relation of the group":        {record("member", actorSetSubject("group", "g1", "owner")), false},
		"a resource the policy lacks":          {record("linked", objectSubjectOf("team", "t1")), false},
		"a relation the policy lacks":          {record("linked", actorSetSubject("group", "g1", "nobody")), false},
		"an actor object that is no DID":       {record("linked", objectSubjectOf("actor", "nobody")), false},
		"a group as viewer":                    {record("viewer", objectSubjectOf("group", "g1")), false},
		"a group's members as parent":          {record("parent", actorSetSubject("group", "g1", "member")), false},
	} {
		_, keep, err := relationshipOf(policy, tc.record, covered)
		switch {
		case tc.admit && (err != nil || !keep):
			t.Errorf("%s: keep %v, %v", name, keep, err)
		case !tc.admit && err == nil:
			t.Errorf("%s: carried", name)
		case !tc.admit && !strings.Contains(err.Error(), "bae-held"):
			t.Errorf("%s: the refusal does not name the object: %v", name, err)
		}
	}
}

// TestRelationshipsAreCoveredUnderTheActivePolicyOnly requires the objects a
// relationship is carried on to be counted under each collection's active
// version's policy, as the Rust exporter counts them: a document of a
// collection whose older version named another policy is covered under the
// active one alone, a `@branchable` collection by its collection ID, and a
// collection whose active version has no policy covers nothing.
func TestRelationshipsAreCoveredUnderTheActivePolicyOnly(t *testing.T) {
	under := func(id string) immutable.Option[client.PolicyDescription] {
		if id == "" {
			return immutable.None[client.PolicyDescription]()
		}
		return immutable.Some(client.PolicyDescription{ID: id, ResourceName: "article"})
	}
	moved := collection{
		ID:       "bafy-moved",
		active:   client.CollectionVersion{Policy: under("new")},
		versions: []client.CollectionVersion{{Policy: under("old")}, {Policy: under("new")}},
	}
	dropped := collection{
		ID:       "bafy-dropped",
		versions: []client.CollectionVersion{{Policy: under("old")}, {}},
	}
	covered := coveredObjects(
		[]document{
			{ref: store.DocRef{DocID: "bae-moved"}, collection: &moved},
			{ref: store.DocRef{DocID: "bae-dropped"}, collection: &dropped},
		},
		[]branch{{collection: &moved}, {collection: &dropped}},
	)
	want := map[governed]map[string]bool{
		{policy: "new", resource: "article"}: {"bae-moved": true, "bafy-moved": true},
	}
	if !maps.EqualFunc(covered, want, maps.Equal) {
		t.Fatalf("covered %v, want %v", covered, want)
	}
}
