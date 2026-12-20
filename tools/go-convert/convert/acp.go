package convert

import (
	"fmt"
	"slices"
	"sort"
	"strings"

	"github.com/sourcenetwork/acp_core/pkg/types"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// access is the document access control the backup carries: every policy the
// Go node's document ACP store holds, as the Rust node holds it, and every
// relationship on an object the backup holds, its owner included.
type access struct {
	policies      []car.PolicyState
	relationships []car.RelationshipState
}

// governed is one policy resource a collection is under.
type governed struct {
	policy   string
	resource string
}

// planAccess reads the Go node's document ACP store and translates it, before
// anything is written: a policy the Rust node cannot hold, a collection under
// a policy the store does not hold, and a relationship the Rust node has no
// form for are refused, naming them.
func planAccess(s *store.Store, collections []collection, documents []document, branches []branch) (*access, error) {
	// The collections under each policy, by name, for a refusal to name.
	users := make(map[string][]string)
	for _, collection := range collections {
		for _, under := range policiesOf(collection) {
			users[under.policy] = appendOnce(users[under.policy], collection.name)
		}
	}

	acp, err := s.OpenDocumentACP()
	if err != nil {
		return nil, err
	}
	if acp == nil {
		if len(users) == 0 {
			return &access{}, nil
		}
		return nil, fmt.Errorf("%s: the node keeps no local document ACP store "+
			"(local_document_acp) to read the policy from: convert a node that ran on local "+
			"document ACP", underPolicies(users))
	}
	defer acp.Close()

	policies, err := acp.Policies()
	if err != nil {
		return nil, err
	}
	plan := &access{}
	held := make(map[string]bool, len(policies))
	for _, policy := range policies {
		held[policy.ID] = true
		body, err := policyBody(policy.ID, policy.Definition)
		if err != nil {
			used := ""
			if names := users[policy.ID]; len(names) > 0 {
				used = fmt.Sprintf(" (the policy of collection %s)", strings.Join(names, ", "))
			}
			return nil, fmt.Errorf("policy %s%s is one the Rust node refuses: %v: "+
				"convert a store without it", policy.ID, used, err)
		}
		plan.policies = append(plan.policies, car.PolicyState{ID: policy.ID, Body: body})
	}
	missing := make(map[string][]string)
	for id, names := range users {
		if !held[id] {
			missing[id] = names
		}
	}
	if len(missing) > 0 {
		return nil, fmt.Errorf("%s: the node's document ACP store does not hold the policy, "+
			"so its rules cannot be carried", underPolicies(missing))
	}

	// The objects the backup holds under each policy resource: a document by
	// its own DocID, and a `@branchable` collection, whose creator registered
	// it, by its collection ID. A relationship on any other object is left out,
	// as the Rust exporter leaves it out.
	covered := make(map[governed]map[string]bool)
	cover := func(c *collection, object string) {
		for _, under := range policiesOf(*c) {
			if covered[under] == nil {
				covered[under] = make(map[string]bool)
			}
			covered[under][object] = true
		}
	}
	for _, doc := range documents {
		cover(doc.collection, doc.ref.DocID)
	}
	for _, branch := range branches {
		cover(branch.collection, branch.collection.ID)
	}

	for _, policy := range policies {
		if len(users[policy.ID]) == 0 {
			continue
		}
		records, err := acp.Relationships(policy.ID)
		if err != nil {
			return nil, err
		}
		for _, record := range records {
			relationship, keep, err := relationshipOf(policy.ID, record, covered)
			if err != nil {
				return nil, err
			}
			if keep {
				plan.relationships = append(plan.relationships, relationship)
			}
		}
	}
	sort.Slice(plan.relationships, func(i, j int) bool {
		a, b := plan.relationships[i], plan.relationships[j]
		return slices.Compare(
			[]string{a.Policy, a.Resource, a.Object, a.Relation, a.Subject},
			[]string{b.Policy, b.Resource, b.Object, b.Relation, b.Subject},
		) < 0
	})
	return plan, nil
}

// policiesOf is every policy resource a version of the collection is under.
func policiesOf(c collection) []governed {
	var under []governed
	for _, version := range c.versions {
		policy := version.Policy.Value()
		if policy.ID == "" {
			continue
		}
		pair := governed{policy: policy.ID, resource: policy.ResourceName}
		seen := false
		for _, held := range under {
			seen = seen || held == pair
		}
		if !seen {
			under = append(under, pair)
		}
	}
	return under
}

// relationshipOf is the record a Go relationship is written as, and whether it
// is on an object the backup holds.
func relationshipOf(
	policy string,
	record *types.RelationshipRecord,
	covered map[governed]map[string]bool,
) (car.RelationshipState, bool, error) {
	relationship := record.Relationship
	if relationship == nil || relationship.Object == nil || relationship.Subject == nil {
		return car.RelationshipState{}, false,
			fmt.Errorf("policy %s holds a relationship with no object or subject", policy)
	}
	object := relationship.Object
	if !covered[governed{policy: policy, resource: object.Resource}][object.Id] {
		return car.RelationshipState{}, false, nil
	}
	if record.Archived {
		// Go never unregisters a document; an archived registration would come
		// back live, or the document public, and the Rust node holds neither.
		return car.RelationshipState{}, false, fmt.Errorf(
			"the %s relationship on %s %s of policy %s is archived, which the Rust node has "+
				"no form for: convert a store without it",
			relationship.Relation, object.Resource, object.Id, policy)
	}
	subject, err := subjectOf(relationship.Subject)
	if err != nil {
		return car.RelationshipState{}, false, fmt.Errorf(
			"the %s relationship on %s %s of policy %s: %w",
			relationship.Relation, object.Resource, object.Id, policy, err)
	}
	return car.RelationshipState{
		Policy:   policy,
		Resource: object.Resource,
		Object:   object.Id,
		Relation: relationship.Relation,
		Subject:  subject,
	}, true, nil
}

// subjectOf is a Go relationship's subject as the record names it: an actor
// by its DID, every actor as `*`, and the actors a relation of an object names
// as `resource:object#relation` (`resource:object` for the object itself),
// the object quoted when it holds a `#`.
func subjectOf(subject *types.Subject) (string, error) {
	switch kind := subject.Subject.(type) {
	case *types.Subject_Actor:
		if !strings.HasPrefix(kind.Actor.GetId(), "did:") {
			return "", fmt.Errorf("its actor %q is not a DID, which the Rust node names "+
				"every actor by", kind.Actor.GetId())
		}
		return kind.Actor.GetId(), nil
	case *types.Subject_AllActors:
		return "*", nil
	case *types.Subject_ActorSet:
		object, err := objectSubject(kind.ActorSet.GetObject())
		if err != nil {
			return "", err
		}
		if kind.ActorSet.GetRelation() == "" || strings.Contains(kind.ActorSet.GetRelation(), "#") {
			return "", fmt.Errorf("its subject names relation %q, which the Rust node cannot name",
				kind.ActorSet.GetRelation())
		}
		return object + "#" + kind.ActorSet.GetRelation(), nil
	case *types.Subject_Object:
		return objectSubject(kind.Object)
	default:
		return "", fmt.Errorf("its subject is of a kind the Rust node has no form for: %T", kind)
	}
}

func objectSubject(object *types.Object) (string, error) {
	resource, id := object.GetResource(), object.GetId()
	if resource == "" || id == "" || strings.ContainsAny(resource, ":#\"") || strings.Contains(id, "\"") {
		return "", fmt.Errorf("its subject names object %s:%s, which the Rust node cannot name",
			resource, id)
	}
	if strings.Contains(id, "#") {
		id = `"` + id + `"`
	}
	return resource + ":" + id, nil
}

// underPolicies names each collection and the policy it is under, in policy
// order.
func underPolicies(users map[string][]string) string {
	ids := make([]string, 0, len(users))
	for id := range users {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	parts := make([]string, 0, len(ids))
	for _, id := range ids {
		parts = append(parts, fmt.Sprintf("collection %s is under policy %s",
			strings.Join(users[id], ", "), id))
	}
	return strings.Join(parts, "; ")
}

func appendOnce(names []string, name string) []string {
	for _, held := range names {
		if held == name {
			return names
		}
	}
	return append(names, name)
}
