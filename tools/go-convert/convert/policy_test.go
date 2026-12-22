package convert

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// The fixture's policy, as the Go node held it.
const fixturePolicy = `description: A Policy
name: test
resources:
- name: article
  permissions:
  - expr: reader
    name: read
  - expr: writer
    name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
  - name: writer
    types:
    - actor`

// TestAPolicyBodyIsTheOneTheRustNodeBuilds requires the body of a Go policy
// to be the policy the Rust node builds from the same text, under the Go
// policy's ID: `owner` first in each resource, each permission computed as
// `owner` and its expression (`owner` alone with none), each relation's types
// its subject restriction, and an actor resource with the actor's relations.
func TestAPolicyBodyIsTheOneTheRustNodeBuilds(t *testing.T) {
	body, err := translated(t, "go-id", fixturePolicy).body()
	if err != nil {
		t.Fatal(err)
	}
	owner := `{"computed_userset":{"relation":"owner"}}`
	want := `{"id":"go-id","name":"test","description":"A Policy",` +
		`"actor":{"name":"actor","relations":[]},"resources":[{"name":"article","relations":[` +
		`{"name":"owner","expression":"this","subject_restriction":null,"manages":[]},` +
		`{"name":"reader","expression":"this","subject_restriction":"Actor","manages":[]},` +
		`{"name":"writer","expression":"this","subject_restriction":"Actor","manages":[]},` +
		`{"name":"read","expression":{"union":[` + owner + `,{"computed_userset":{"relation":"reader"}}]},` +
		`"subject_restriction":null,"manages":[]},` +
		`{"name":"update","expression":{"union":[` + owner + `,{"computed_userset":{"relation":"writer"}}]},` +
		`"subject_restriction":null,"manages":[]},` +
		`{"name":"delete","expression":` + owner + `,"subject_restriction":null,"manages":[]}]}],` +
		`"attributes":{}}`
	if body != want {
		t.Fatalf("body\n got %s\nwant %s", body, want)
	}
}

// TestADefraPolicyReadsThroughWrite requires a policy of the Defra
// specification to let `write` read, as the Rust node builds it, and to carry
// its specification, attributes, documentation, managed relations, collection
// rule and every kind of subject type.
func TestADefraPolicyReadsThroughWrite(t *testing.T) {
	definition := `name: p
spec: Defra
meta:
  k: v
actor:
  relations:
  - name: friend
    types: [actor:individual]
resources:
- name: doc
  description: d
  collection:
    create: owner
  permissions:
  - name: read
    expr: reader + group->member
  - name: write
    doc: w
  relations:
  - name: reader
    doc: r
    manages: [group]
    types: [actor, group->member, group]
  - name: group
- name: group
  permissions:
  - name: read
  - name: write
  relations:
  - name: member
    types: [actor]`
	body, err := translated(t, "id", definition).body()
	if err != nil {
		t.Fatal(err)
	}
	var policy map[string]any
	if err := json.Unmarshal([]byte(body), &policy); err != nil {
		t.Fatal(err)
	}
	if policy["specification"] != "defra" {
		t.Errorf("specification: %v", policy["specification"])
	}
	if got, _ := json.Marshal(policy["attributes"]); string(got) != `{"k":"v"}` {
		t.Errorf("attributes: %s", got)
	}
	actor, _ := json.Marshal(policy["actor"])
	if want := `{"name":"actor","relations":[{"expression":"this","manages":[],"name":"friend",` +
		`"subject_restriction":"Entity"}]}`; string(actor) != want {
		t.Errorf("actor\n got %s\nwant %s", actor, want)
	}
	doc := policy["resources"].([]any)[0].(map[string]any)
	if doc["description"] != "d" || doc["collection_create"] != "owner" {
		t.Errorf("resource: %v", doc)
	}
	relations, _ := json.Marshal(doc["relations"])
	for _, want := range []string{
		`{"description":"r","expression":"this","manages":["group"],"name":"reader",` +
			`"subject_restriction":{"AnyOf":["Actor",{"EntitySet":{"relation":"member","resource":"group"}},` +
			`{"EntitySet":{"relation":"","resource":"group"}}]}}`,
		`{"expression":{"union":[{"union":[{"computed_userset":{"relation":"owner"}},{"union":[` +
			`{"computed_userset":{"relation":"reader"}},{"tuple_to_userset":{"computed_relation":"member",` +
			`"tuple_relation":"group"}}]}]},{"computed_userset":{"relation":"write"}}]},"manages":[],` +
			`"name":"read","subject_restriction":null}`,
		`{"description":"w","expression":{"computed_userset":{"relation":"owner"}},"manages":[],` +
			`"name":"write","subject_restriction":null}`,
	} {
		if !strings.Contains(string(relations), want) {
			t.Errorf("relations hold no %s:\n%s", want, relations)
		}
	}
}

// TestAnExpressionParsesAsTheRustNodeParsesIt requires `+`, `&` and `-` to
// bind equally from the left, parentheses to group, a union of unions and an
// intersection of intersections to flatten, and an arrow to be a tuple to
// userset rather than a difference.
func TestAnExpressionParsesAsTheRustNodeParsesIt(t *testing.T) {
	for _, tc := range []struct{ expr, want string }{
		{"_this", `"this"`},
		{"a + b + c", `{"union":[{"computed_userset":{"relation":"a"}},{"computed_userset":{"relation":"b"}},` +
			`{"computed_userset":{"relation":"c"}}]}`},
		{"a + (b + c)", `{"union":[{"computed_userset":{"relation":"a"}},{"computed_userset":{"relation":"b"}},` +
			`{"computed_userset":{"relation":"c"}}]}`},
		{"a + b - c & d", `{"intersection":[{"difference":{"base":{"union":[{"computed_userset":` +
			`{"relation":"a"}},{"computed_userset":{"relation":"b"}}]},"subtract":{"computed_userset":` +
			`{"relation":"c"}}}},{"computed_userset":{"relation":"d"}}]}`},
		{"a & (b - c)", `{"intersection":[{"computed_userset":{"relation":"a"}},{"difference":{"base":` +
			`{"computed_userset":{"relation":"b"}},"subtract":{"computed_userset":{"relation":"c"}}}}]}`},
		{"((x->y))", `{"tuple_to_userset":{"computed_relation":"y","tuple_relation":"x"}}`},
		{"a-b", `{"difference":{"base":{"computed_userset":{"relation":"a"}},"subtract":` +
			`{"computed_userset":{"relation":"b"}}}}`},
	} {
		parsed, err := parseExpression(tc.expr)
		if err != nil {
			t.Errorf("%q: %v", tc.expr, err)
			continue
		}
		got, err := json.Marshal(parsed)
		if err != nil {
			t.Fatal(err)
		}
		// Compared as values: a map marshals its keys sorted.
		var gotValue, wantValue any
		_ = json.Unmarshal(got, &gotValue)
		_ = json.Unmarshal([]byte(tc.want), &wantValue)
		gotJSON, _ := json.Marshal(gotValue)
		wantJSON, _ := json.Marshal(wantValue)
		if string(gotJSON) != string(wantJSON) {
			t.Errorf("%q\n got %s\nwant %s", tc.expr, gotJSON, wantJSON)
		}
	}
	for _, expr := range []string{"", "a->b->c", "a +", "1a", "a->", "(a"} {
		if _, err := parseExpression(expr); err == nil {
			t.Errorf("%q parsed", expr)
		}
	}
}

// TestAPolicyTheRustNodeRefusesIsNotTranslated requires each definition the
// Rust node refuses to add to be refused here too, rather than carried as a
// body the restore stores unchecked or refuses midway.
func TestAPolicyTheRustNodeRefusesIsNotTranslated(t *testing.T) {
	for name, definition := range map[string]string{
		"unknown key":       "name: p\nresources: []\nextra: 1",
		"no name":           "resources: []",
		"owner in expr":     "name: p\nresources:\n- name: r\n  permissions:\n  - name: read\n    expr: owner",
		"unknown relation":  "name: p\nresources:\n- name: r\n  permissions:\n  - name: read\n    expr: nobody",
		"declared owner":    "name: p\nresources:\n- name: r\n  relations:\n  - name: owner",
		"reserved resource": "name: p\nresources:\n- name: actor",
		"twice":             "name: p\nresources:\n- name: r\n  relations:\n  - name: a\n  - name: a",
		"unknown type":      "name: p\nresources:\n- name: r\n  relations:\n  - name: a\n    types: [nowhere]",
		"unknown spec":      "name: p\nspec: other",
		"defra without write": "name: p\nspec: defra\nresources:\n- name: r\n  permissions:\n" +
			"  - name: read",
		"bad expression": "name: p\nresources:\n- name: r\n  relations:\n  - name: a\n" +
			"  permissions:\n  - name: read\n    expr: a +",
		"go short form": "name: p\nresources:\n  r:\n    relations:\n      a: {}",
	} {
		if policy, err := translatePolicy("id", definition); err == nil {
			t.Errorf("%s: translated to %+v", name, policy)
		}
	}
}

// TestADefinitionIsReadAsTheRustNodeReadsIt requires a definition to be read
// within the Rust node's bounds and types: one document of at most 64 KiB,
// whose aliases expand to at most 64Ki values and 1 MiB of text, with text
// where a field holds text, and an explicit null read as an empty list, map
// or section, or as no `create`.
func TestADefinitionIsReadAsTheRustNodeReadsIt(t *testing.T) {
	bomb := "name: p\nl0: &l0 [x, x, x, x, x, x, x, x, x, x]\n"
	for i := 1; i < 6; i++ {
		bomb += fmt.Sprintf("l%d: &l%d [%s]\n", i, i,
			strings.TrimSuffix(strings.Repeat(fmt.Sprintf("*l%d, ", i-1), 10), ", "))
	}
	copies := "name: p\ns: &s " + strings.Repeat("a", 40_000) + "\nl: [" +
		strings.TrimSuffix(strings.Repeat("*s, ", 30), ", ") + "]\n"
	// bodies holds, for cases that translate, the text the policy's body must
	// hold.
	bodies := map[string]string{}
	cases := map[string]struct {
		definition string
		refusal    string
	}{
		"null sections": {definition: "name: p\nmeta: null\nactor: null\nresources:\n- name: r\n" +
			"  permissions: null\n  relations: null\n  collection: null"},
		// YAML 1.2 reads these as text, where YAML 1.1 reads a date, a
		// number or a boolean.
		"text YAML 1.1 reads otherwise": {definition: "name: p\ndescription: 2025-01-15\n" +
			"meta: {a: 1_000, b: 0777, c: 'yes', d: yes, e: 1e400, f: on, g: 0b2}"},
		"text under a tag of its own":   {definition: "name: p\ndescription: !note hello"},
		"null under a tag of its own":   {definition: "name: p\nmeta: !note null"},
		"a number under a tag":          {"name: !note 123", "policy.name: invalid type"},
		"a hex number":                  {"name: 0x1F", "policy.name: invalid type"},
		"an exponent":                   {"name: 1e5", "policy.name: invalid type"},
		"infinity":                      {"name: .inf", "policy.name: invalid type"},
		"a boolean":                     {"name: True", "policy.name: invalid type"},
		"a tagged integer":              {"name: !!int '7'", "policy.name: invalid type"},
		"a key named twice by an alias": {"name: p\nmeta:\n  &k a: x\n  *k: y", "duplicate entry"},
		"a number as key":               {"name: p\nmeta: {1: x}", "expected a string key"},
		"no create":                     {definition: "name: p\nresources:\n- name: r\n  collection:\n    create: null"},
		"empty create under a tag":      {"name: p\nresources:\n- name: r\n  collection:\n    create: !!str", "collection create of resource 'r' must not be empty"},
		"over 64 KiB":                   {"name: p\ndescription: " + strings.Repeat("a", 64*1024), "exceeds 64 KiB"},
		"two documents":                 {"name: p\n---\nname: q", "more than one document"},
		"a number as name":              {"name: 123", "policy.name: invalid type"},
		"a null description":            {"name: p\ndescription: null", "policy.description: invalid type"},
		"a number in meta":              {"name: p\nmeta: {k: 42}", "policy.meta.k: invalid type"},
		"a null type":                   {"name: p\nresources:\n- name: r\n  relations:\n  - name: a\n    types: [null]", "types[0]: invalid type"},
		"a section as text":             {"name: p\nresources:\n- name: r\n  collection: anyone", "collection: invalid type"},
		"aliases past values":           {bomb, "exceeds node limit"},
		"aliases past its text":         {copies, "exceeds byte limit"},
	}
	// A scalar explicitly tagged as text is text even when its value is empty
	// or a YAML null word: the Rust node reads `!!str null` as "null".
	for _, spelling := range []string{"", "~", "null", "Null", "NULL"} {
		tagged := "!!str " + spelling
		label := spelling
		if spelling == "" {
			tagged, label = `!!str ""`, `""`
		}
		quoted := fmt.Sprintf("%q", spelling)
		name := "tagged string " + label + " as "
		cases[name+"description"] = struct{ definition, refusal string }{
			definition: "name: p\ndescription: " + tagged,
		}
		// An empty description is omitted from the Rust node's body.
		if spelling != "" {
			bodies[name+"description"] = `"description":` + quoted
		}
		cases[name+"name"] = struct{ definition, refusal string }{
			definition: "name: " + tagged + "\nresources: []",
		}
		if spelling == "" {
			// The Rust node refuses an empty name, as it does a blank one.
			cases[name+"name"] = struct{ definition, refusal string }{
				definition: "name: " + tagged + "\nresources: []",
				refusal:    "name required",
			}
		} else {
			bodies[name+"name"] = `"name":` + quoted
		}
		cases[name+"meta value"] = struct{ definition, refusal string }{
			definition: "name: p\nmeta: {k: " + tagged + "}",
		}
		bodies[name+"meta value"] = `"attributes":{"k":` + quoted + `}`
		// A resource cannot be named by "" or "~", so a type naming one is
		// refused as unknown; a resource named by a null word is not.
		if spelling == "" || spelling == "~" {
			cases[name+"type"] = struct{ definition, refusal string }{
				definition: "name: p\nresources:\n- name: \"null\"\n  relations:\n  - name: a\n" +
					"    types: [" + tagged + "]",
				refusal: "unknown subject type '" + spelling + "'",
			}
			continue
		}
		cases[name+"type"] = struct{ definition, refusal string }{
			definition: "name: p\nresources:\n- name: \"" + spelling + "\"\n  relations:\n  - name: a\n" +
				"    types: [" + tagged + "]",
		}
		bodies[name+"type"] = `"subject_restriction":{"EntitySet":{"resource":` + quoted + `,"relation":""}}`
	}
	for name, tc := range cases {
		policy, err := translatePolicy("id", tc.definition)
		switch {
		case tc.refusal == "" && err != nil:
			t.Errorf("%s: %v", name, err)
		case tc.refusal == "":
			if want := bodies[name]; want != "" {
				body, err := policy.body()
				if err != nil {
					t.Fatal(err)
				}
				if !strings.Contains(body, want) {
					t.Errorf("%s: body holds no %s: %s", name, want, body)
				}
			}
		case err == nil:
			t.Errorf("%s: translated to %+v", name, policy)
		case !strings.Contains(err.Error(), tc.refusal):
			t.Errorf("%s: refused without saying %q: %v", name, tc.refusal, err)
		}
	}
}
