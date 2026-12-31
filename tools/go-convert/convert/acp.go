package convert

import (
	"errors"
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
// relationship on an object the backup holds, its owner included. A
// conversion asked to lock also carries a stand-in for each policy it could
// not carry and every object a broken rule is on locked (`lock.go`).
type access struct {
	policies      []car.PolicyState
	relationships []car.RelationshipState
	locked        []LockedObject
	// dropped is each broken rule that is on no object the backup holds and
	// names no policy a collection is under, which a locking conversion leaves
	// out; standIns is each broken policy a collection is under, which it
	// carries as the Rust node's default policy.
	dropped  []string
	standIns []string
	// owner is the identity every locked object is registered to.
	owner string
}

// governed is one policy resource a collection is under.
type governed struct {
	policy   string
	resource string
}

// heldObject is one object the backup holds under its collection's active
// policy resource: a document by its DocID, or a `@branchable` collection's
// own history by the collection's ID.
type heldObject struct {
	under        governed
	id           string
	collection   string
	isCollection bool
}

// planAccess reads the Go node's document ACP store and translates it, before
// anything is written. A policy the Rust node cannot hold, a collection under
// a policy the store does not hold, and a relationship the Rust node has no
// form for are each a broken rule: every one is collected first, then the
// store is refused naming them all, or, when lock is set, each object a
// broken rule is on is carried locked, owned by owner, or by the node's own
// identity when owner is empty.
func planAccess(
	s *store.Store,
	collections []collection,
	documents []document,
	branches []branch,
	lock bool,
	owner string,
) (*access, error) {
	// The collections under each policy, by name, for a refusal to name, and
	// the resources they name, for a stand-in to declare.
	users := make(map[string][]string)
	resources := make(map[string][]string)
	for _, collection := range collections {
		for _, under := range policiesOf(collection) {
			users[under.policy] = appendOnce(users[under.policy], collection.name)
			resources[under.policy] = appendOnce(resources[under.policy], under.resource)
		}
	}
	held := heldObjects(documents, branches)

	acp, err := s.OpenDocumentACP()
	if err != nil {
		return nil, err
	}
	var policies []store.PolicyRecord
	if acp != nil {
		defer acp.Close()
		if policies, err = acp.Policies(); err != nil {
			return nil, err
		}
	}

	plan := &access{}
	var broken []brokenRule
	built := make(map[string]rustPolicy, len(policies))
	for _, policy := range policies {
		translated, err := translatePolicy(policy.ID, policy.Definition)
		var body string
		if err == nil {
			body, err = translated.body()
		}
		if err != nil {
			used := ""
			if names := users[policy.ID]; len(names) > 0 {
				used = fmt.Sprintf(" (the policy of collection %s)", strings.Join(names, ", "))
			}
			broken = append(broken, brokenRule{
				rule:    fmt.Sprintf("policy %s%s is one the Rust node refuses: %v", policy.ID, used, err),
				policy:  policy.ID,
				standIn: len(users[policy.ID]) > 0,
				objects: objectsUnder(held, policy.ID),
			})
			continue
		}
		built[policy.ID] = translated
		plan.policies = append(plan.policies, car.PolicyState{ID: policy.ID, Body: body})
	}
	ids := make([]string, 0, len(users))
	for id := range users {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	for _, id := range ids {
		if _, carried := built[id]; carried || slices.ContainsFunc(policies, func(p store.PolicyRecord) bool {
			return p.ID == id
		}) {
			continue
		}
		reason := "the node's document ACP store does not hold the policy, so its rules cannot be carried"
		if acp == nil {
			reason = "the node keeps no local document ACP store (local_document_acp) to read the " +
				"policy from, as a node that ran on remote document ACP"
		}
		broken = append(broken, brokenRule{
			rule: fmt.Sprintf("collection %s is under policy %s: %s",
				strings.Join(users[id], ", "), id, reason),
			policy:  id,
			standIn: true,
			objects: objectsUnder(held, id),
		})
	}

	covered := coveredObjects(documents, branches)
	byID := make(map[governed]map[string]heldObject)
	for _, object := range held {
		if byID[object.under] == nil {
			byID[object.under] = make(map[string]heldObject)
		}
		byID[object.under][object.id] = object
	}
	var kept []keptRelationship
	for _, policy := range policies {
		// A refused policy's relationships are checked too, by what needs no
		// policy, so the refusal names each broken one now rather than once the
		// policy is fixed; none is carried, as every object under it is locked.
		if len(users[policy.ID]) == 0 {
			continue
		}
		var translated *rustPolicy
		if carried, ok := built[policy.ID]; ok {
			translated = &carried
		}
		records, err := acp.Relationships(policy.ID)
		if err != nil {
			return nil, err
		}
		for _, record := range records {
			relationship, keep, err := relationshipOf(policy.ID, translated, record, covered)
			var refused *refusedRelationship
			switch {
			case errors.As(err, &refused):
				broken = append(broken, brokenRule{
					rule:    refused.Error(),
					objects: []heldObject{byID[refused.under][refused.object]},
				})
			case err != nil:
				return nil, err
			case keep:
				kept = append(kept, keptRelationship{state: relationship, names: namedObject(policy.ID, record)})
			}
		}
	}

	dependents := lockDependents(broken, kept, byID)
	if len(broken) > 0 && !lock {
		return nil, refusal(broken, dependents)
	}
	broken = append(broken, dependents...)
	locked, err := plan.lock(broken, resources)
	if err != nil {
		return nil, err
	}
	for _, relationship := range kept {
		state := relationship.state
		if !locked[governed{policy: state.Policy, resource: state.Resource}][state.Object] {
			plan.relationships = append(plan.relationships, state)
		}
	}
	if len(plan.locked) > 0 {
		if plan.owner, err = lockedOwner(s, owner); err != nil {
			return nil, err
		}
	}
	for _, object := range plan.locked {
		plan.relationships = append(plan.relationships, car.RelationshipState{
			Policy:   object.Policy,
			Resource: object.Resource,
			Object:   object.Object,
			Relation: "owner",
			Subject:  plan.owner,
		})
	}
	sort.Slice(plan.policies, func(i, j int) bool { return plan.policies[i].ID < plan.policies[j].ID })
	sort.Slice(plan.relationships, func(i, j int) bool {
		a, b := plan.relationships[i], plan.relationships[j]
		return slices.Compare(
			[]string{a.Policy, a.Resource, a.Object, a.Relation, a.Subject},
			[]string{b.Policy, b.Resource, b.Object, b.Relation, b.Subject},
		) < 0
	})
	return plan, nil
}

// heldObjects is every object the backup holds under a policy: each document
// by its own DocID, and each `@branchable` collection, whose creator
// registered it, by its collection ID, each under its collection's active
// version's policy.
func heldObjects(documents []document, branches []branch) []heldObject {
	var held []heldObject
	hold := func(c *collection, object string, isCollection bool) {
		policy := c.active.Policy.Value()
		if policy.ID == "" {
			return
		}
		held = append(held, heldObject{
			under:        governed{policy: policy.ID, resource: policy.ResourceName},
			id:           object,
			collection:   c.name,
			isCollection: isCollection,
		})
	}
	for _, doc := range documents {
		hold(doc.collection, doc.ref.DocID, false)
	}
	for _, branch := range branches {
		hold(branch.collection, branch.collection.ID, true)
	}
	return held
}

// objectsUnder is every held object under the policy.
func objectsUnder(held []heldObject, policy string) []heldObject {
	var under []heldObject
	for _, object := range held {
		if object.under.policy == policy {
			under = append(under, object)
		}
	}
	return under
}

// coveredObjects is the objects the backup holds under each policy resource
// (heldObjects). A relationship on any other object, or under a policy only
// an older version names, is left out, as the Rust exporter leaves it out.
func coveredObjects(documents []document, branches []branch) map[governed]map[string]bool {
	covered := make(map[governed]map[string]bool)
	for _, object := range heldObjects(documents, branches) {
		if covered[object.under] == nil {
			covered[object.under] = make(map[string]bool)
		}
		covered[object.under][object.id] = true
	}
	return covered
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

// refusedRelationship is a relationship on a held object that the Rust node
// has no form for, or that its import would refuse: a broken rule on that
// object.
type refusedRelationship struct {
	under   governed
	object  string
	message string
}

func (r *refusedRelationship) Error() string { return r.message }

// relationshipOf is the record a Go relationship of policy id is written as,
// and whether it is carried: it is on an object the backup holds, and its
// policy, which is nil for one the conversion cannot carry, is carried. A
// relationship on a held object that is archived, or that the Rust node's
// import would refuse (against its policy, when there is one to check it
// against), is a *refusedRelationship naming its relation, object, policy and
// subject.
func relationshipOf(
	id string,
	policy *rustPolicy,
	record *types.RelationshipRecord,
	covered map[governed]map[string]bool,
) (car.RelationshipState, bool, error) {
	relationship := record.Relationship
	if relationship == nil || relationship.Object == nil || relationship.Subject == nil {
		return car.RelationshipState{}, false,
			fmt.Errorf("policy %s holds a relationship with no object or subject", id)
	}
	object := relationship.Object
	under := governed{policy: id, resource: object.Resource}
	if !covered[under][object.Id] {
		return car.RelationshipState{}, false, nil
	}
	named := fmt.Sprintf("the %s relationship on %s %s of policy %s, to %s,",
		relationship.Relation, object.Resource, object.Id, id, goSubject(relationship.Subject))
	if record.Archived {
		// Go never unregisters a document; an archived registration would come
		// back live, or the document public, and the Rust node holds neither.
		return car.RelationshipState{}, false, &refusedRelationship{
			under: under, object: object.Id,
			message: named + " is archived, which the Rust node has no form for",
		}
	}
	subject, err := subjectOf(relationship.Subject)
	if err == nil && policy != nil {
		err = policy.checkRelationship(object.Resource, object.Id, relationship.Relation, subject)
	}
	if err != nil {
		return car.RelationshipState{}, false, &refusedRelationship{
			under: under, object: object.Id,
			message: fmt.Sprintf("%s is one the Rust node refuses: %v", named, err),
		}
	}
	if policy == nil {
		return car.RelationshipState{}, false, nil
	}
	return car.RelationshipState{
		Policy:   id,
		Resource: object.Resource,
		Object:   object.Id,
		Relation: relationship.Relation,
		Subject:  subject.text,
	}, true, nil
}

// goSubject names a Go relationship's subject as the Go node gave it, for a
// refusal: an actor by its ID, every actor as `*`, and an object or the
// actors a relation of it names as `resource:object` or
// `resource:object#relation`.
func goSubject(goSubject *types.Subject) string {
	switch kind := goSubject.Subject.(type) {
	case *types.Subject_Actor:
		return kind.Actor.GetId()
	case *types.Subject_AllActors:
		return "*"
	case *types.Subject_ActorSet:
		object := kind.ActorSet.GetObject()
		return object.GetResource() + ":" + object.GetId() + "#" + kind.ActorSet.GetRelation()
	case *types.Subject_Object:
		return kind.Object.GetResource() + ":" + kind.Object.GetId()
	default:
		return fmt.Sprintf("a subject of kind %T", kind)
	}
}

// subject is a relationship's subject as the Rust node reads it back from the
// record's text (`acp::parse_target_subject`): an actor (`Entity`), every actor
// (`Wildcard`), or an object or the actors a relation of it names
// (`EntitySet`, its relation empty for the object itself).
type subject struct {
	kind     string
	resource string
	object   string
	relation string
	text     string
}

// subjectOf is a Go relationship's subject as the record names it: an actor
// by its DID, every actor as `*`, and the actors a relation of an object names
// as `resource:object#relation` (`resource:object` for the object itself),
// the object quoted when it holds a `#`.
func subjectOf(goSubject *types.Subject) (subject, error) {
	switch kind := goSubject.Subject.(type) {
	case *types.Subject_Actor:
		if !isDID(kind.Actor.GetId()) {
			return subject{}, fmt.Errorf("its actor %q is not a DID the Rust node accepts "+
				"(did:key, or did:opk and a 64-digit lowercase hex hash)", kind.Actor.GetId())
		}
		return subject{kind: "Entity", text: kind.Actor.GetId()}, nil
	case *types.Subject_AllActors:
		return subject{kind: "Wildcard", text: "*"}, nil
	case *types.Subject_ActorSet:
		relation := kind.ActorSet.GetRelation()
		if relation == "" || strings.Contains(relation, "#") {
			return subject{}, fmt.Errorf("its subject names relation %q, which the Rust node cannot name",
				relation)
		}
		set, err := objectSubject(kind.ActorSet.GetObject())
		if err != nil {
			return subject{}, err
		}
		set.relation = relation
		set.text += "#" + relation
		return set, nil
	case *types.Subject_Object:
		return objectSubject(kind.Object)
	default:
		return subject{}, fmt.Errorf("its subject is of a kind the Rust node has no form for: %T", kind)
	}
}

// objectSubject is an object as a subject. A resource named `did` is refused:
// the Rust node reads `did:…` as an actor.
func objectSubject(object *types.Object) (subject, error) {
	resource, id := object.GetResource(), object.GetId()
	if resource == "" || resource == "did" || id == "" || strings.ContainsAny(resource, ":#\"") ||
		strings.Contains(id, "\"") {
		return subject{}, fmt.Errorf("its subject names object %s:%s, which the Rust node cannot name",
			resource, id)
	}
	text := id
	if strings.Contains(id, "#") {
		text = `"` + id + `"`
	}
	return subject{kind: "EntitySet", resource: resource, object: id, text: resource + ":" + text}, nil
}

// isDID reports whether the Rust node accepts id as an actor's DID
// (`identity::Did::new`): `did:key:…`, or `did:opk:` and a 64-digit lowercase
// hex hash.
func isDID(id string) bool {
	if strings.HasPrefix(id, "did:key:") {
		return true
	}
	hash, provider := strings.CutPrefix(id, "did:opk:")
	return provider && len(hash) == 64 &&
		strings.Trim(hash, "0123456789abcdef") == ""
}

func appendOnce(names []string, name string) []string {
	for _, held := range names {
		if held == name {
			return names
		}
	}
	return append(names, name)
}
