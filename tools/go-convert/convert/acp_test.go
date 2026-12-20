package convert

import (
	"strings"
	"testing"

	"github.com/sourcenetwork/acp_core/pkg/types"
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

// TestASubjectIsNamedAsTheRustNodeReadsIt requires each kind of Go subject to
// be written as the Rust node's import parses a relationship's subject: an
// actor by its DID, every actor as `*`, an object's relation as
// `resource:object#relation`, and an object as `resource:object`, quoted when
// its ID holds a `#`.
func TestASubjectIsNamedAsTheRustNodeReadsIt(t *testing.T) {
	object := &types.Object{Resource: "group", Id: "g1"}
	for _, tc := range []struct {
		subject *types.Subject
		want    string
	}{
		{actorSubject(did), did},
		{&types.Subject{Subject: &types.Subject_AllActors{AllActors: &types.AllActors{}}}, "*"},
		{&types.Subject{Subject: &types.Subject_ActorSet{ActorSet: &types.ActorSet{
			Object: object, Relation: "member"}}}, "group:g1#member"},
		{&types.Subject{Subject: &types.Subject_Object{Object: object}}, "group:g1"},
		{&types.Subject{Subject: &types.Subject_Object{Object: &types.Object{
			Resource: "group", Id: "a#b"}}}, `group:"a#b"`},
	} {
		got, err := subjectOf(tc.subject)
		if err != nil {
			t.Errorf("%s: %v", tc.want, err)
			continue
		}
		if got != tc.want {
			t.Errorf("got %s, want %s", got, tc.want)
		}
	}
	for _, subject := range []*types.Subject{
		actorSubject("not-a-did"),
		{Subject: &types.Subject_Object{Object: &types.Object{Resource: "group", Id: `a"b`}}},
		{Subject: &types.Subject_Object{Object: &types.Object{Resource: "a:b", Id: "c"}}},
	} {
		if got, err := subjectOf(subject); err == nil {
			t.Errorf("%v named as %s", subject, got)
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
	held := relationshipRecord("bae-held", actorSubject(did), false)
	relationship, keep, err := relationshipOf("p", held, covered)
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
		if _, keep, err := relationshipOf("p", record, covered); keep || err != nil {
			t.Errorf("an object the backup does not hold: keep %v, %v", keep, err)
		}
	}
	if _, keep, err := relationshipOf("other", held, covered); keep || err != nil {
		t.Errorf("another policy's object: keep %v, %v", keep, err)
	}
	archived := relationshipRecord("bae-held", actorSubject(did), true)
	if _, _, err := relationshipOf("p", archived, covered); err == nil ||
		!strings.Contains(err.Error(), "bae-held") || !strings.Contains(err.Error(), "archived") {
		t.Errorf("an archived relationship on a held document: %v", err)
	}
}
