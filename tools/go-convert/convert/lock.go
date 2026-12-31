package convert

import (
	"bytes"
	"crypto/ecdh"
	"errors"
	"fmt"
	"sort"
	"strings"

	"filippo.io/edwards25519"
	"github.com/decred/dcrd/dcrec/secp256k1/v4"
	"github.com/multiformats/go-multibase"
	"github.com/multiformats/go-varint"

	"github.com/sourcenetwork/acp_core/pkg/types"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// lockedOwner is the identity a locking conversion registers each locked
// object to, with no other relationship: named, when the caller names one
// (checked by CheckLockedOwner), else the node's own identity, the key Go
// keeps in its keyring under `node-identity-key`, which a Rust node started
// on that keyring takes as its own. With neither, a locking conversion is
// refused.
func lockedOwner(s *store.Store, named string) (string, error) {
	if named != "" {
		return named, nil
	}
	did, err := s.NodeIdentity()
	if err != nil {
		return "", err
	}
	if did == "" {
		return "", fmt.Errorf("the node's keyring holds no node identity (%s) to own the locked "+
			"documents: name the identity of the node the backup is restored into with --locked-owner "+
			"<did> (`defradb client node-identity` on that node prints it)", store.NodeIdentityKeyName)
	}
	return did, nil
}

// CheckLockedOwner refuses an owner named for the locked objects that is not
// the `did:key` the Rust node derives from a public key an identity can hold:
// the base58btc multibase of the key's multicodec and the key. A DID of no
// key, such as a mistyped one, would leave the locked objects to an owner no
// one can act as.
func CheckLockedOwner(named string) error {
	refused := fmt.Errorf("the locked documents' owner %q is not the did:key of a public key "+
		"(ed25519, secp256k1, P-256 or ML-DSA-65) an identity can hold", named)
	encoded, ok := strings.CutPrefix(named, "did:key:")
	if !ok {
		return refused
	}
	// Base58btc spells a byte string one way and FromUvarint takes only the
	// shortest varint, so an accepted DID is the very text the node derives.
	base, decoded, err := multibase.Decode(encoded)
	if err != nil || base != multibase.Base58BTC {
		return refused
	}
	codec, read, err := varint.FromUvarint(decoded)
	if err != nil || !isIdentityKey(codec, decoded[read:]) {
		return refused
	}
	return nil
}

// isIdentityKey reports whether key is the bytes the Rust node derives the DID
// of a public key of that multicodec from (`crypto::keys`), for the key types
// an identity can sign a request's token with.
func isIdentityKey(codec uint64, key []byte) bool {
	switch codec {
	case 0xed: // ed25519-pub: the canonical encoding of a point, not of small order
		// SetBytes also reads a y not below the field's prime, and a sign bit on x = 0.
		point, err := new(edwards25519.Point).SetBytes(key)
		return err == nil && bytes.Equal(point.Bytes(), key) &&
			new(edwards25519.Point).MultByCofactor(point).Equal(edwards25519.NewIdentityPoint()) == 0
	case 0xe7: // secp256k1-pub: the uncompressed point
		// ParsePubKey also reads the compressed and hybrid forms.
		public, err := secp256k1.ParsePubKey(key)
		return err == nil && bytes.Equal(public.SerializeUncompressed(), key)
	case 0x1200: // p256-pub: the uncompressed point, the one form ecdh reads
		_, err := ecdh.P256().NewPublicKey(key)
		return err == nil
	case 0x1211: // mldsa-65-pub
		return len(key) == 1952
	}
	return false
}

// LockedObject is one object a locking conversion carries locked.
type LockedObject struct {
	// Collection is the name of the collection the object is in, or is.
	Collection string
	// Object is the document's DocID, or the collection's ID for a
	// `@branchable` collection's own history.
	Object string
	// IsCollection says Object is a collection's ID.
	IsCollection bool
	// Policy and Resource are what the object is registered under.
	Policy   string
	Resource string
	// Reasons is each broken rule on the object.
	Reasons []string
}

// brokenRule is one rule of the Go node's document access control the Rust
// node cannot carry, and the held objects it is on.
type brokenRule struct {
	rule    string
	objects []heldObject
	// policy and standIn name a policy a collection is under that cannot be
	// carried, which a locking conversion carries as a stand-in.
	policy  string
	standIn bool
}

// keptRelationship is a relationship a locking conversion carries unless its
// object is locked, and the object its subject names, if any.
type keptRelationship struct {
	state car.RelationshipState
	names *namedSubject
}

// namedSubject is an object a relationship's subject names, by itself or by a
// relation of it (`resource:object` or `resource:object#relation`).
type namedSubject struct {
	under governed
	id    string
}

// namedObject is the object the subject of a carried relationship of policy id
// names, nil for an actor or every actor. The subject is one subjectOf
// accepted.
func namedObject(id string, record *types.RelationshipRecord) *namedSubject {
	var object *types.Object
	switch kind := record.Relationship.Subject.Subject.(type) {
	case *types.Subject_ActorSet:
		object = kind.ActorSet.GetObject()
	case *types.Subject_Object:
		object = kind.Object
	default:
		return nil
	}
	return &namedSubject{
		under: governed{policy: id, resource: object.GetResource()},
		id:    object.GetId(),
	}
}

// lockDependents is a rule per object a locking conversion must lock too as a
// relationship on it names a locked object: locking drops the locked object's
// relationships, so a permission that subtracts what that object grants
// (`read = reader - blocked`, `blocked` naming `article:B#reader`) would grant
// more than the Go node did. Locking the naming object drops its relationships
// in turn, so it repeats until no carried relationship names a locked object.
func lockDependents(
	broken []brokenRule,
	kept []keptRelationship,
	byID map[governed]map[string]heldObject,
) []brokenRule {
	locked := make(map[namedSubject]bool)
	for _, rule := range broken {
		for _, object := range rule.objects {
			locked[namedSubject{under: object.under, id: object.id}] = true
		}
	}
	var dependents []brokenRule
	for grew := true; grew; {
		grew = false
		for _, relationship := range kept {
			state := relationship.state
			on := namedSubject{under: governed{policy: state.Policy, resource: state.Resource}, id: state.Object}
			if relationship.names == nil || !locked[*relationship.names] || locked[on] {
				continue
			}
			locked[on], grew = true, true
			dependents = append(dependents, brokenRule{
				rule: fmt.Sprintf("the %s relationship on %s %s of policy %s, to %s, names %s %s, which is "+
					"locked, so it would no longer grant or withhold what it did on the Go node",
					state.Relation, state.Resource, state.Object, state.Policy, state.Subject,
					relationship.names.under.resource, relationship.names.id),
				objects: []heldObject{byID[on.under][on.id]},
			})
		}
	}
	return dependents
}

// refusal names every broken rule and the objects each is on, and each
// further object a locking conversion would lock (lockDependents), with its
// rule.
func refusal(broken, dependents []brokenRule) error {
	var text strings.Builder
	list := func(header string, rules []brokenRule) {
		text.WriteString(header)
		for _, rule := range rules {
			fmt.Fprintf(&text, "\n  %s; %s", rule.rule, affected(rule.objects))
		}
	}
	list("the node's document access control holds rules the Rust node cannot carry:", broken)
	if len(dependents) > 0 {
		list("\nwith --lock-broken-access these are locked too, as a relationship on each names "+
			"a locked object:", dependents)
	}
	text.WriteString("\nconvert a store without them, or convert with --lock-broken-access to carry " +
		"every document they affect locked: owned by the node's own identity, or the one --locked-owner " +
		"names, and shared with no one")
	return errors.New(text.String())
}

// affected names the objects a broken rule is on, by collection.
func affected(objects []heldObject) string {
	if len(objects) == 0 {
		return "it affects no document the backup holds"
	}
	byCollection := make(map[string][]heldObject)
	var names []string
	for _, object := range objects {
		if byCollection[object.collection] == nil {
			names = append(names, object.collection)
		}
		byCollection[object.collection] = append(byCollection[object.collection], object)
	}
	sort.Strings(names)
	parts := make([]string, 0, len(names))
	for _, name := range names {
		var documents []string
		own := ""
		for _, object := range byCollection[name] {
			if object.isCollection {
				own = fmt.Sprintf("the collection's own history (%s)", object.id)
			} else {
				documents = append(documents, object.id)
			}
		}
		var named []string
		switch len(documents) {
		case 0:
		case 1:
			named = append(named, "document "+documents[0])
		default:
			named = append(named, "documents "+strings.Join(documents, ", "))
		}
		if own != "" {
			named = append(named, own)
		}
		parts = append(parts, fmt.Sprintf("collection %s: %s", name, strings.Join(named, " and ")))
	}
	return "it affects " + strings.Join(parts, "; ")
}

// lock records every object a broken rule is on as locked, with each rule on
// it; a stand-in for each policy a collection is under that cannot be
// carried, as carried; and every other rule on no held object as dropped. It
// answers the locked objects by policy resource.
func (plan *access) lock(broken []brokenRule, resources map[string][]string) (map[governed]map[string]bool, error) {
	locked := make(map[governed]map[string]bool)
	at := make(map[governed]map[string]int)
	for _, rule := range broken {
		if rule.standIn {
			body, err := standInPolicy(rule.policy, resources[rule.policy]).body()
			if err != nil {
				return nil, fmt.Errorf("stand-in for policy %s: %w", rule.policy, err)
			}
			plan.policies = append(plan.policies, car.PolicyState{ID: rule.policy, Body: body})
			plan.standIns = append(plan.standIns, rule.rule)
		} else if len(rule.objects) == 0 {
			plan.dropped = append(plan.dropped, rule.rule)
		}
		for _, object := range rule.objects {
			if at[object.under] == nil {
				at[object.under] = make(map[string]int)
				locked[object.under] = make(map[string]bool)
			}
			index, seen := at[object.under][object.id]
			if !seen {
				index = len(plan.locked)
				at[object.under][object.id] = index
				locked[object.under][object.id] = true
				plan.locked = append(plan.locked, LockedObject{
					Collection:   object.collection,
					Object:       object.id,
					IsCollection: object.isCollection,
					Policy:       object.under.policy,
					Resource:     object.under.resource,
				})
			}
			plan.locked[index].Reasons = append(plan.locked[index].Reasons, rule.rule)
		}
	}
	sort.Slice(plan.locked, func(i, j int) bool {
		a, b := plan.locked[i], plan.locked[j]
		if a.Collection != b.Collection {
			return a.Collection < b.Collection
		}
		if a.IsCollection != b.IsCollection {
			return b.IsCollection
		}
		return a.Object < b.Object
	})
	return locked, nil
}

// standInPolicy is the policy a collection under a policy that cannot be
// carried is restored under: the policy the Rust node builds for itself when
// it holds none under an ID (`ZanzibarDocumentACP::create_default_policy`),
// under the Go policy's ID so the collection keeps naming it, with each
// resource a collection names. Each resource declares `owner`; `admin`, which
// its owner holds and which manages `reader`, `updater` and `deleter`; those
// three; and the permissions `read`, `update` and `delete` computed from them.
func standInPolicy(id string, resources []string) rustPolicy {
	direct := func(name string) rustRelation {
		return rustRelation{Name: name, Expression: expression{kind: exprThis}, Manages: []string{}}
	}
	computed := func(name string, from ...string) rustRelation {
		parts := make([]expression, 0, len(from))
		for _, relation := range from {
			parts = append(parts, expression{kind: exprComputed, relation: relation})
		}
		return rustRelation{Name: name, Expression: expression{kind: exprUnion, parts: parts}, Manages: []string{}}
	}
	built := make([]rustResource, 0, len(resources))
	for _, name := range resources {
		admin := rustRelation{
			Name: "admin",
			Expression: expression{kind: exprUnion, parts: []expression{
				{kind: exprThis}, {kind: exprComputed, relation: "owner"},
			}},
			Manages: []string{"reader", "updater", "deleter"},
		}
		built = append(built, rustResource{Name: name, Relations: []rustRelation{
			direct("owner"),
			admin,
			direct("reader"),
			direct("updater"),
			direct("deleter"),
			computed("read", "owner", "admin", "reader", "updater", "deleter"),
			computed("update", "owner", "admin", "updater"),
			computed("delete", "owner", "admin", "deleter"),
		}})
	}
	return rustPolicy{
		ID:         id,
		Name:       "Policy for " + strings.Join(resources, ", "),
		Resources:  built,
		Attributes: map[string]string{},
	}
}
