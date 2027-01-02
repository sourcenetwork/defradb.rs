package convert_test

import (
	"bytes"
	"context"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"encoding/json"
	"fmt"
	"math/big"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/decred/dcrd/dcrec/secp256k1/v4"
	"github.com/multiformats/go-multibase"
	"github.com/multiformats/go-varint"
	"github.com/sourcenetwork/acp_core/pkg/auth"
	"github.com/sourcenetwork/acp_core/pkg/runtime"
	"github.com/sourcenetwork/acp_core/pkg/services"
	acptypes "github.com/sourcenetwork/acp_core/pkg/types"
	"github.com/sourcenetwork/defradb/crypto"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// fixtureDocIDs is each document of collection in a fixture, by the value of
// its field, as the Go node answered its owner's `showDeleted` query.
func fixtureDocIDs(t *testing.T, dir, collection, field string) map[string]string {
	t.Helper()
	text, err := os.ReadFile(filepath.Join(dir, "documents.json"))
	if err != nil {
		t.Fatal(err)
	}
	var entries []struct {
		Request string                      `json:"request"`
		Data    map[string][]map[string]any `json:"data"`
	}
	if err := json.Unmarshal(text, &entries); err != nil {
		t.Fatal(err)
	}
	prefix := fmt.Sprintf("query { %s(showDeleted: true) ", collection)
	for _, entry := range entries {
		if !strings.HasPrefix(entry.Request, prefix) {
			continue
		}
		ids := make(map[string]string)
		for _, doc := range entry.Data[collection] {
			ids[doc[field].(string)] = doc["_docID"].(string)
		}
		return ids
	}
	t.Fatalf("%s holds no query of %s's documents", dir, collection)
	return nil
}

// fixtureCollection is what the Go node reported about the named collection.
func fixtureCollection(t *testing.T, dir, name string) (collectionID, policyID string) {
	t.Helper()
	text, err := os.ReadFile(filepath.Join(dir, "expected.json"))
	if err != nil {
		t.Fatal(err)
	}
	var collections []struct {
		Name, CollectionID string
		Policy             struct{ ID string }
	}
	if err := json.Unmarshal(text, &collections); err != nil {
		t.Fatal(err)
	}
	for _, c := range collections {
		if c.Name == name {
			return c.CollectionID, c.Policy.ID
		}
	}
	t.Fatalf("%s reports no collection %s", dir, name)
	return "", ""
}

// relationshipsOf is each relationship record of a backup as
// `<object> <relation> <subject>`, sorted.
func relationshipsOf(t *testing.T, backup []byte) []string {
	t.Helper()
	var held []string
	for _, record := range stateRecords(t, backup) {
		if record["kind"] == "relationship" {
			held = append(held, fmt.Sprintf("%s %s %s", record["object"], record["relation"], record["subject"]))
		}
	}
	slices.Sort(held)
	return held
}

// policiesOf is each policy record of a backup, by its ID, with its body.
func policiesOf(t *testing.T, backup []byte) map[string]string {
	t.Helper()
	held := make(map[string]string)
	for _, record := range stateRecords(t, backup) {
		if record["kind"] == "policy" {
			held[record["id"].(string)] = record["body"].(string)
		}
	}
	return held
}

// TestBrokenAccessIsRefusedNamingEveryRule requires a store whose document
// access control holds several rules the Rust node cannot carry to be refused
// once, before anything is written, naming every one of them with the
// collection and the documents it is on: the broken fixture's policy the Rust
// node refuses with both documents of Note under it, its archived document's
// owner relationship, and both grants to an actor whose DID the Rust node
// refuses. The documents nothing broken is on are named nowhere, and the
// refusal says how to convert anyway.
func TestBrokenAccessIsRefusedNamingEveryRule(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "broken")
	_, s := openFixture(t, "broken")
	defer s.Close()
	articles := fixtureDocIDs(t, dir, "Article", "title")
	notes := fixtureDocIDs(t, dir, "Note", "text")
	diary := fixtureDocIDs(t, dir, "Diary", "entry")["Mine"]
	_, notePolicy := fixtureCollection(t, dir, "Note")
	diaryID, _ := fixtureCollection(t, dir, "Diary")

	var out bytes.Buffer
	_, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	if err == nil {
		t.Fatal("a store with broken document access control converted")
	}
	if out.Len() != 0 {
		t.Fatalf("the refusal wrote %d bytes", out.Len())
	}
	lines := strings.Split(err.Error(), "\n")
	find := func(want ...string) {
		t.Helper()
		for _, line := range lines {
			found := true
			for _, part := range want {
				found = found && strings.Contains(line, part)
			}
			if found {
				return
			}
		}
		t.Errorf("no line of the refusal names %q:\n%v", want, err)
	}
	find("policy "+notePolicy+" (the policy of collection Diary, Note) is one the Rust node refuses",
		"policy.description: invalid type",
		"collection Diary: document "+diary+" and the collection's own history ("+diaryID+")",
		"collection Note: documents ", notes["Owned"], notes["Unowned"])
	find("the owner relationship on article "+articles["Archived"], "to "+ownerDID, "is archived",
		"collection Article: document "+articles["Archived"])
	for _, title := range []string{"Strange", "Mixed"} {
		find("the reader relationship on article "+articles[title], "to did:example:stranger",
			"is one the Rust node refuses", "collection Article: document "+articles[title])
	}
	for _, title := range []string{"Kept", "Shared", "Public"} {
		if strings.Contains(err.Error(), articles[title]) {
			t.Errorf("the refusal names %s, which nothing broken is on:\n%v", title, err)
		}
	}
	if !strings.Contains(err.Error(), "--lock-broken-access") {
		t.Errorf("the refusal does not say how to convert with the documents locked: %v", err)
	}
	if strings.Contains(err.Error(), "locked too") {
		t.Errorf("no relationship names a locked object, yet the refusal lists further ones: %v", err)
	}
}

// openBrokenWithKeptNamingStrange opens the broken fixture with one more
// grant on its Go node: `Kept`, which nothing broken is on, is also read by
// the readers of `Strange`, which a broken grant locks. The policy's `reader`
// is edited to take an article's readers.
func openBrokenWithKeptNamingStrange(t *testing.T) (s *store.Store, kept, strange, policy string) {
	t.Helper()
	dir := filepath.Join("..", "fixtures", "broken")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	articles := fixtureDocIDs(t, dir, "Article", "title")
	kept, strange = articles["Kept"], articles["Strange"]
	_, policy = fixtureCollection(t, dir, "Article")

	definition, err := os.ReadFile(filepath.Join(dir, "policy.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	reader := "- name: reader\n    types:\n    - actor\n"
	edited := strings.Replace(string(definition), reader, reader+"    - article->reader\n", 1)
	if edited == string(definition) {
		t.Fatalf("the fixture policy declares no reader of actors:\n%s", definition)
	}
	manager, err := runtime.NewRuntimeManager(runtime.WithPersistentKV(filepath.Join(root, "local_document_acp")))
	if err != nil {
		t.Fatal(err)
	}
	principal, err := acptypes.NewDIDPrincipal(ownerDID)
	if err != nil {
		t.Fatal(err)
	}
	engine, ctx := services.NewACPEngine(manager), auth.InjectPrincipal(context.Background(), principal)
	if _, err := engine.EditPolicy(ctx, &acptypes.EditPolicyRequest{
		PolicyId: policy, Policy: edited, MarshalType: acptypes.PolicyMarshalingType_YAML,
	}); err != nil {
		t.Fatalf("edit the fixture policy: %v", err)
	}
	if _, err := engine.SetRelationship(ctx, &acptypes.SetRelationshipRequest{
		PolicyId: policy,
		Relationship: &acptypes.Relationship{
			Object:   &acptypes.Object{Resource: "article", Id: kept},
			Relation: "reader",
			Subject: &acptypes.Subject{Subject: &acptypes.Subject_ActorSet{ActorSet: &acptypes.ActorSet{
				Object:   &acptypes.Object{Resource: "article", Id: strange},
				Relation: "reader",
			}}},
		},
	}); err != nil {
		t.Fatalf("share Kept with the readers of Strange: %v", err)
	}
	if err := manager.Terminate(); err != nil {
		t.Fatal(err)
	}
	s, err = store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	return s, kept, strange, policy
}

// namesStrange is the rule that locks Kept in openBrokenWithKeptNamingStrange.
func namesStrange(kept, strange, policy string) string {
	return fmt.Sprintf("the reader relationship on article %s of policy %s, to article:%s#reader, "+
		"names article %s, which is locked, so it would no longer grant or withhold what it did on "+
		"the Go node", kept, policy, strange, strange)
}

// TestALockedConversionLocksADocumentThatNamesALockedOne requires a locking
// conversion to lock a document a relationship of which names a locked one:
// `Kept`, read by the readers of the locked `Strange`, is carried with the
// node's identity as its owner and none of its Go relationships, and the
// report names the relationship that locked it.
func TestALockedConversionLocksADocumentThatNamesALockedOne(t *testing.T) {
	s, kept, strange, policy := openBrokenWithKeptNamingStrange(t)
	defer s.Close()
	node := fixtureNodeIdentity(t, filepath.Join("..", "fixtures", "broken"))

	var out bytes.Buffer
	report, err := convert.Run(s, &out, convert.Options{
		Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
	})
	if err != nil {
		t.Fatalf("convert with LockBrokenAccess: %v", err)
	}
	var carried []string
	for _, relationship := range relationshipsOf(t, out.Bytes()) {
		if strings.HasPrefix(relationship, kept+" ") {
			carried = append(carried, relationship)
		}
	}
	if want := []string{kept + " owner " + node}; !slices.Equal(carried, want) {
		t.Errorf("Kept is carried with %q, want %q", carried, want)
	}
	var reasons []string
	for _, object := range report.Locked {
		if object.Object == kept {
			reasons = object.Reasons
		}
	}
	if want := []string{namesStrange(kept, strange, policy)}; len(report.Locked) != 8 ||
		!slices.Equal(reasons, want) {
		t.Errorf("%d objects locked, Kept for %q, want 8 and %q", len(report.Locked), reasons, want)
	}
}

// TestTheRefusalNamesWhatTheLockFlagWouldAlsoLock requires the default
// refusal of a store in which a relationship names an object a broken rule is
// on to name the further object the flag would lock, with its rule, after the
// broken rules and before the way to convert.
func TestTheRefusalNamesWhatTheLockFlagWouldAlsoLock(t *testing.T) {
	s, kept, strange, policy := openBrokenWithKeptNamingStrange(t)
	defer s.Close()

	var out bytes.Buffer
	_, err := convert.Run(s, &out, convert.Options{Created: fixtureCreated, IncludeKeys: true})
	if err == nil || out.Len() != 0 {
		t.Fatalf("a store with broken document access control: %v, %d bytes written", err, out.Len())
	}
	want := "\nwith --lock-broken-access these are locked too, as a relationship on each names a " +
		"locked object:\n  " + namesStrange(kept, strange, policy) +
		"; it affects collection Article: document " + kept + "\nconvert a store without them, "
	if !strings.Contains(err.Error(), want) {
		t.Errorf("the refusal does not name Kept as locked too:\n%v\nwant it to hold:%s", err, want)
	}
}

// TestALockedConversionLocksOnlyWhatABrokenRuleIsOn requires the broken
// fixture, converted with LockBrokenAccess, to carry every document, each
// one nothing broken is on with its Go relationships, and each one a broken
// rule is on registered to the node's own identity, as the Go node reported
// it, with no other relationship (a grant to every actor dropped with the
// rest); Note's policy, which the Rust
// node refuses, is carried as the Rust node's own stand-in under the same ID;
// and the report names the owner and each locked document with the rule on
// it.
func TestALockedConversionLocksOnlyWhatABrokenRuleIsOn(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "broken")
	_, s := openFixture(t, "broken")
	defer s.Close()
	articles := fixtureDocIDs(t, dir, "Article", "title")
	notes := fixtureDocIDs(t, dir, "Note", "text")
	diary := fixtureDocIDs(t, dir, "Diary", "entry")["Mine"]
	diaryID, _ := fixtureCollection(t, dir, "Diary")
	_, articlePolicy := fixtureCollection(t, dir, "Article")
	_, notePolicy := fixtureCollection(t, dir, "Note")
	node := fixtureNodeIdentity(t, dir)

	var out bytes.Buffer
	report, err := convert.Run(s, &out, convert.Options{
		Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
	})
	if err != nil {
		t.Fatalf("convert with LockBrokenAccess: %v", err)
	}
	for _, c := range report.Collections {
		if want := map[string]int{"Article": 6, "Note": 2, "Diary": 1}[c.Name]; c.Documents != want {
			t.Errorf("collection %s carried %d documents, want %d", c.Name, c.Documents, want)
		}
	}

	want := []string{
		articles["Kept"] + " owner " + ownerDID,
		articles["Kept"] + " reader " + readerDID,
		articles["Shared"] + " owner " + ownerDID,
		articles["Shared"] + " reader *",
		articles["Strange"] + " owner " + node,
		articles["Mixed"] + " owner " + node,
		articles["Archived"] + " owner " + node,
		notes["Owned"] + " owner " + node,
		notes["Unowned"] + " owner " + node,
		diary + " owner " + node,
		diaryID + " owner " + node,
	}
	slices.Sort(want)
	if got := relationshipsOf(t, out.Bytes()); !slices.Equal(got, want) {
		t.Errorf("relationships\n got %q\nwant %q", got, want)
	}

	policies := policiesOf(t, out.Bytes())
	if len(policies) != 2 || policies[articlePolicy] == "" {
		t.Fatalf("policies %v, want Article's %s and Note's %s", policies, articlePolicy, notePolicy)
	}
	var standIn struct {
		ID        string `json:"id"`
		Name      string `json:"name"`
		Resources []struct {
			Name      string `json:"name"`
			Relations []struct {
				Name    string   `json:"name"`
				Manages []string `json:"manages"`
			} `json:"relations"`
		} `json:"resources"`
	}
	if err := json.Unmarshal([]byte(policies[notePolicy]), &standIn); err != nil {
		t.Fatalf("Note's policy record: %v", err)
	}
	var relations []string
	for _, resource := range standIn.Resources {
		for _, relation := range resource.Relations {
			relations = append(relations, resource.Name+"."+relation.Name)
			if relation.Name == "admin" && !slices.Equal(relation.Manages, []string{"reader", "updater", "deleter"}) {
				t.Errorf("the stand-in's admin manages %v", relation.Manages)
			}
		}
	}
	if standIn.ID != notePolicy || standIn.Name != "Policy for note" || !slices.Equal(relations, []string{
		"note.owner", "note.admin", "note.reader", "note.updater", "note.deleter",
		"note.read", "note.update", "note.delete",
	}) {
		t.Errorf("Note's policy is not the Rust node's stand-in: %s", policies[notePolicy])
	}

	var locked []string
	for _, object := range report.Locked {
		if len(object.Reasons) != 1 || object.IsCollection != (object.Object == diaryID) {
			t.Errorf("locked %+v", object)
		}
		locked = append(locked, object.Collection+" "+object.Object+": "+object.Reasons[0])
	}
	for _, wanted := range []struct{ collection, doc, reason string }{
		{"Article", articles["Archived"], "is archived"},
		{"Article", articles["Mixed"], "did:example:stranger"},
		{"Article", articles["Strange"], "did:example:stranger"},
		{"Note", notes["Owned"], "policy " + notePolicy},
		{"Note", notes["Unowned"], "policy " + notePolicy},
		{"Diary", diary, "policy " + notePolicy},
		{"Diary", diaryID, "policy " + notePolicy},
	} {
		if !slices.ContainsFunc(locked, func(line string) bool {
			return strings.HasPrefix(line, wanted.collection+" "+wanted.doc+": ") &&
				strings.Contains(line, wanted.reason)
		}) {
			t.Errorf("the report does not lock %s %s for %q: %q", wanted.collection, wanted.doc,
				wanted.reason, locked)
		}
	}
	if len(locked) != 7 || !slices.IsSorted(locked) || len(report.Dropped) != 0 ||
		len(report.StandIns) != 1 || !strings.HasPrefix(report.StandIns[0], "policy "+notePolicy) ||
		report.LockedOwner != node {
		t.Errorf("the report locks %q for %s, drops %q and stands in for %q", locked, report.LockedOwner,
			report.Dropped, report.StandIns)
	}
}

// fixtureNodeIdentity is the DID of a fixture node's own identity, as the Go
// node reported it.
func fixtureNodeIdentity(t *testing.T, dir string) string {
	t.Helper()
	text, err := os.ReadFile(filepath.Join(dir, "node-identity"))
	if err != nil {
		t.Fatal(err)
	}
	return strings.TrimSpace(string(text))
}

// TestTheNodeIdentityIsTheOneTheGoNodeReported requires the identity the
// conversion reads from the Go node's keyring to be the one the Go node
// reported as its own: the identity the locked documents are registered to.
func TestTheNodeIdentityIsTheOneTheGoNodeReported(t *testing.T) {
	_, s := openFixture(t, "broken")
	defer s.Close()
	did, err := s.NodeIdentity()
	if err != nil {
		t.Fatal(err)
	}
	if want := fixtureNodeIdentity(t, filepath.Join("..", "fixtures", "broken")); did != want {
		t.Errorf("the node identity read from the keyring is %s, the Go node reported %s", did, want)
	}
}

// ownerKeys is a public key of each elliptic curve an identity holds, as the
// bytes a did:key names it by.
type ownerKeys struct {
	ed25519 ed25519.PublicKey
	k1      *secp256k1.PublicKey
	r1      *ecdsa.PublicKey
	// r1Point is r1's uncompressed point.
	r1Point []byte
}

func newOwnerKeys(t *testing.T) ownerKeys {
	t.Helper()
	seed := bytes.Repeat([]byte{42}, 32)
	r1, err := ecdh.P256().NewPrivateKey(seed)
	if err != nil {
		t.Fatal(err)
	}
	point := r1.PublicKey().Bytes()
	return ownerKeys{
		ed25519: ed25519.NewKeyFromSeed(seed).Public().(ed25519.PublicKey),
		k1:      secp256k1.PrivKeyFromBytes(seed).PubKey(),
		r1: &ecdsa.PublicKey{
			Curve: elliptic.P256(),
			X:     new(big.Int).SetBytes(point[1:33]),
			Y:     new(big.Int).SetBytes(point[33:]),
		},
		r1Point: point,
	}
}

// didKey is the did:key of a multicodec's varint and a key.
func didKey(t *testing.T, codec, key []byte) string {
	t.Helper()
	encoded, err := multibase.Encode(multibase.Base58BTC, slices.Concat(codec, key))
	if err != nil {
		t.Fatal(err)
	}
	return "did:key:" + encoded
}

// TestALockedOwnerNamedReplacesTheNodeIdentity requires an owner the caller
// names, the DID a node derives from each type of key an identity holds, to
// own every locked object in place of the node's identity.
func TestALockedOwnerNamedReplacesTheNodeIdentity(t *testing.T) {
	keys := newOwnerKeys(t)
	derived := func(key crypto.PublicKey) string {
		t.Helper()
		did, err := key.DID()
		if err != nil {
			t.Fatal(err)
		}
		return did
	}
	_, s := openFixture(t, "broken")
	defer s.Close()
	node := fixtureNodeIdentity(t, filepath.Join("..", "fixtures", "broken"))
	for name, named := range map[string]string{
		"ed25519":   derived(crypto.NewPublicKey(keys.ed25519)),
		"secp256k1": derived(crypto.NewPublicKey(keys.k1)),
		"P-256":     derived(crypto.NewPublicKey(keys.r1)),
		"ML-DSA-65": didKey(t, varint.ToUvarint(0x1211), bytes.Repeat([]byte{42}, 1952)),
	} {
		t.Run(name, func(t *testing.T) {
			var out bytes.Buffer
			report, err := convert.Run(s, &out, convert.Options{
				Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true, LockedOwner: named,
			})
			if err != nil {
				t.Fatalf("convert with LockedOwner: %v", err)
			}
			owned := 0
			for _, relationship := range relationshipsOf(t, out.Bytes()) {
				if strings.Contains(relationship, node) {
					t.Errorf("the node identity is still on %s", relationship)
				}
				if strings.HasSuffix(relationship, " owner "+named) {
					owned++
				}
			}
			if owned != len(report.Locked) || owned != 7 || report.LockedOwner != named {
				t.Errorf("%d objects owned by the named owner, %d locked for %s", owned, len(report.Locked),
					report.LockedOwner)
			}
		})
	}
}

// TestALockedOwnerThatIsNoKeysDIDIsRefused requires a name that is not the
// DID a node derives from a public key to be refused before anything is
// written, from a store with nothing to lock as well.
func TestALockedOwnerThatIsNoKeysDIDIsRefused(t *testing.T) {
	keys := newOwnerKeys(t)
	k1Point := keys.k1.SerializeUncompressed()
	k1, p256 := varint.ToUvarint(0xe7), varint.ToUvarint(0x1200)

	// A point with one bit of Y flipped has a key's prefix and length, and is
	// on neither curve.
	offCurve := func(point []byte) []byte {
		bad := slices.Clone(point)
		bad[64] ^= 1
		return bad
	}
	// The hybrid form is the uncompressed point under a prefix naming the
	// parity of Y, which the secp256k1 parser reads.
	hybrid := slices.Clone(k1Point)
	hybrid[0] = 0x06 | hybrid[64]&1
	if _, err := secp256k1.ParsePubKey(hybrid); err != nil {
		t.Fatalf("the hybrid form of a key: %v", err)
	}

	refused := map[string]string{
		"another method":            "did:example:administrator",
		"not base58btc":             "did:key:typo",
		"not a key":                 "did:key:defradb-convert-locked",
		"a hash's multicodec":       didKey(t, varint.ToUvarint(0x12), make([]byte, 32)),
		"too few bytes":             didKey(t, k1, make([]byte, 10)),
		"compressed secp256k1":      didKey(t, k1, keys.k1.SerializeCompressed()),
		"compressed P-256":          didKey(t, p256, elliptic.MarshalCompressed(elliptic.P256(), keys.r1.X, keys.r1.Y)),
		"off-curve secp256k1":       didKey(t, k1, offCurve(k1Point)),
		"off-curve P-256":           didKey(t, p256, offCurve(keys.r1Point)),
		"hybrid secp256k1":          didKey(t, k1, hybrid),
		"ed25519 bytes of no point": didKey(t, varint.ToUvarint(0xed), append([]byte{2}, make([]byte, 31)...)),
		// y = p+1 names the identity, and y = p+3 a point of large order.
		"ed25519 y = p+1": didKey(t, varint.ToUvarint(0xed),
			slices.Concat([]byte{0xee}, bytes.Repeat([]byte{0xff}, 30), []byte{0x7f})),
		"ed25519 y = p+3": didKey(t, varint.ToUvarint(0xed),
			slices.Concat([]byte{0xf0}, bytes.Repeat([]byte{0xff}, 30), []byte{0x7f})),
		"ed25519 identity":           didKey(t, varint.ToUvarint(0xed), append([]byte{1}, make([]byte, 31)...)),
		"ML-DSA-65 a byte short":     didKey(t, varint.ToUvarint(0x1211), bytes.Repeat([]byte{42}, 1951)),
		"a varint longer than it is": didKey(t, []byte{0xe7, 0x81, 0x00}, k1Point),
	}
	for _, fixture := range []string{"broken", "policied"} {
		_, s := openFixture(t, fixture)
		defer s.Close()
		for name, named := range refused {
			var out bytes.Buffer
			_, err := convert.Run(s, &out, convert.Options{
				Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true, LockedOwner: named,
			})
			if err == nil || !strings.Contains(err.Error(), "is not the did:key of a public key") ||
				out.Len() != 0 {
				t.Errorf("the %s fixture locked to %s (%s): %v, %d bytes written",
					fixture, name, named, err, out.Len())
			}
		}
	}
}

// TestALockingConversionWithNoOwnerIsRefused requires a store whose keyring
// holds no node identity to be refused by a locking conversion, before
// anything is written, naming the flag that names an owner.
func TestALockingConversionWithNoOwnerIsRefused(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "broken")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	if err := os.Remove(filepath.Join(root, "keys", store.NodeIdentityKeyName)); err != nil {
		t.Fatal(err)
	}
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()
	var out bytes.Buffer
	_, err = convert.Run(s, &out, convert.Options{
		Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
	})
	if err == nil || !strings.Contains(err.Error(), "--locked-owner") || out.Len() != 0 {
		t.Errorf("a locking conversion with no node identity: %v, %d bytes written", err, out.Len())
	}
}

// TestAPolicyThatCannotBeCarriedLocksEveryObjectUnderIt requires a policied
// collection whose policy the conversion cannot read, from a node with no
// document ACP store and from one whose store does not hold it, to convert
// with LockBrokenAccess under the Rust node's stand-in for that policy, with
// every object under it locked: each Article, the one no one registered
// included, the Journal document and Journal's own history.
func TestAPolicyThatCannotBeCarriedLocksEveryObjectUnderIt(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	plain := extract(t, filepath.Join("..", "fixtures", "plain", "node.tar.zst"))
	articles := fixtureDocIDs(t, dir, "Article", "title")
	journal, policy := fixtureCollection(t, dir, "Journal")
	entries := fixtureDocIDs(t, dir, "Journal", "entry")
	for name, keep := range map[string]bool{"no document ACP store": false, "a store without the policy": true} {
		t.Run(name, func(t *testing.T) {
			root, s := openFixture(t, "policied")
			defer s.Close()
			node, err := s.NodeIdentity()
			if err != nil || node == "" {
				t.Fatalf("the policied node's identity %q: %v", node, err)
			}
			acpStore := filepath.Join(root, "local_document_acp")
			if err := os.RemoveAll(acpStore); err != nil {
				t.Fatal(err)
			}
			if keep {
				if err := os.CopyFS(acpStore, os.DirFS(filepath.Join(plain, "local_document_acp"))); err != nil {
					t.Fatal(err)
				}
			}
			var out bytes.Buffer
			report, err := convert.Run(s, &out, convert.Options{
				Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
			})
			if err != nil {
				t.Fatalf("convert with LockBrokenAccess: %v", err)
			}
			var want []string
			for _, doc := range articles {
				want = append(want, doc+" owner "+node)
			}
			for _, doc := range entries {
				want = append(want, doc+" owner "+node)
			}
			want = append(want, journal+" owner "+node)
			slices.Sort(want)
			if got := relationshipsOf(t, out.Bytes()); !slices.Equal(got, want) {
				t.Errorf("relationships\n got %q\nwant %q", got, want)
			}
			policies := policiesOf(t, out.Bytes())
			if len(policies) != 1 || !strings.Contains(policies[policy], `"name":"Policy for article"`) {
				t.Errorf("policies %v, want the stand-in for %s alone", policies, policy)
			}
			if len(report.Locked) != len(want) {
				t.Errorf("the report locks %d objects, want %d: %+v", len(report.Locked), len(want), report.Locked)
			}
			last := report.Locked[len(report.Locked)-1]
			if !last.IsCollection || last.Object != journal || last.Collection != "Journal" {
				t.Errorf("the report does not end with Journal's own history: %+v", report.Locked)
			}
		})
	}
}

// TestARefusedPolicyNoCollectionIsUnderIsDroppedWhenLocking requires a policy
// the Rust node refuses that no collection is under, which a plain conversion
// refuses, to be left out of a locking conversion and reported, with nothing
// locked: the policied fixture with such a policy added converts to its
// committed backup byte for byte.
func TestARefusedPolicyNoCollectionIsUnderIsDroppedWhenLocking(t *testing.T) {
	dir := filepath.Join("..", "fixtures", "policied")
	root := extract(t, filepath.Join(dir, "node.tar.zst"))
	setSecret(t, dir)
	manager, err := runtime.NewRuntimeManager(runtime.WithPersistentKV(filepath.Join(root, "local_document_acp")))
	if err != nil {
		t.Fatal(err)
	}
	principal, err := acptypes.NewDIDPrincipal(ownerDID)
	if err != nil {
		t.Fatal(err)
	}
	created, err := services.NewACPEngine(manager).CreatePolicy(
		auth.InjectPrincipal(context.Background(), principal),
		&acptypes.CreatePolicyRequest{
			Policy:      "name: unused\ndescription: null\nresources:\n- name: note\n",
			MarshalType: acptypes.PolicyMarshalingType_YAML,
		})
	if err != nil {
		t.Fatalf("the Go node's ACP refused the policy: %v", err)
	}
	if err := manager.Terminate(); err != nil {
		t.Fatal(err)
	}
	s, err := store.Open(root)
	if err != nil {
		t.Fatalf("open the fixture: %v", err)
	}
	defer s.Close()

	var out bytes.Buffer
	report, err := convert.Run(s, &out, convert.Options{
		Created: fixtureCreated, IncludeKeys: true, LockBrokenAccess: true,
	})
	if err != nil {
		t.Fatalf("convert with LockBrokenAccess: %v", err)
	}
	if len(report.Locked) != 0 || len(report.Dropped) != 1 ||
		!strings.Contains(report.Dropped[0], "policy "+created.Record.Policy.Id+" is one the Rust node refuses") {
		t.Errorf("locked %+v, dropped %q", report.Locked, report.Dropped)
	}
	committed, err := os.ReadFile(filepath.Join(dir, "store.car"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(out.Bytes(), committed) {
		t.Error("the locking conversion differs from the policied fixture's committed backup")
	}
}
