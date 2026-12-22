package convert

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"math/big"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode"

	"gopkg.in/yaml.v3"
)

// A Go node keeps each document access-control policy as the definition its
// creator gave it; the Rust node keeps the policy it builds from that
// definition. translatePolicy builds the Rust node's policy from a Go policy's
// definition, under the Go policy's ID, as the Rust node's `add_policy` builds
// one from the same text (`acp::policy_yaml`): the same checks refuse what the
// Rust node would refuse, `owner` is injected first into each resource, each
// permission becomes a relation computed as `owner` and its expression, and
// each relation's `types` become its subject restriction. The ID is the Go
// node's own, so the collections naming it keep naming it.
func translatePolicy(id, definition string) (rustPolicy, error) {
	parsed, err := parsePolicy(definition)
	if err != nil {
		return rustPolicy{}, err
	}
	if parsed.Name == "" {
		return rustPolicy{}, errors.New("name required")
	}
	if err := checkPermissionExpressions(parsed); err != nil {
		return rustPolicy{}, err
	}
	return buildPolicy(parsed, id)
}

// body is the policy as the Rust node's policy record holds it.
func (p rustPolicy) body() (string, error) {
	body, err := json.Marshal(p)
	if err != nil {
		return "", err
	}
	return string(body), nil
}

// parsedPolicy is a policy definition as the Rust node reads it: unknown keys
// are refused.
type parsedPolicy struct {
	Name        string            `yaml:"name"`
	Description string            `yaml:"description"`
	Spec        string            `yaml:"spec"`
	Meta        map[string]string `yaml:"meta"`
	Actor       parsedActor       `yaml:"actor"`
	Resources   []parsedResource  `yaml:"resources"`
}

type parsedActor struct {
	Relations []parsedRelation `yaml:"relations"`
}

type parsedResource struct {
	Name        string             `yaml:"name"`
	Description string             `yaml:"description"`
	Permissions []parsedPermission `yaml:"permissions"`
	Relations   []parsedRelation   `yaml:"relations"`
	Collection  *parsedCollection  `yaml:"collection"`
}

type parsedCollection struct {
	Create *string `yaml:"create"`
}

type parsedPermission struct {
	Name string `yaml:"name"`
	Doc  string `yaml:"doc"`
	Expr string `yaml:"expr"`
}

type parsedRelation struct {
	Name    string   `yaml:"name"`
	Doc     string   `yaml:"doc"`
	Types   []string `yaml:"types"`
	Manages []string `yaml:"manages"`
}

// The bounds the Rust node reads a definition within (`bounded_yaml`): its
// size, and the values and string bytes it expands to, alias copies included.
const (
	definitionLimit = 64 * 1024
	expansionNodes  = 64 * 1024
	expansionBytes  = 1024 * 1024
)

// parsePolicy reads a definition, YAML or JSON (which is YAML), as the Rust
// node's `parse_policy_yaml` reads it: within its bounds, one document, each
// value of the type its field holds (an explicit null reads as an empty list,
// map or section, and as no `create`, but never as text), and no key the Rust
// node does not know.
func parsePolicy(definition string) (parsedPolicy, error) {
	if len(definition) > definitionLimit {
		return parsedPolicy{}, errors.New("policy definition exceeds 64 KiB")
	}
	var document yaml.Node
	decoder := yaml.NewDecoder(strings.NewReader(definition))
	if err := decoder.Decode(&document); err != nil {
		return parsedPolicy{}, fmt.Errorf("invalid policy YAML: %w", err)
	}
	if err := decoder.Decode(new(yaml.Node)); !errors.Is(err, io.EOF) {
		return parsedPolicy{}, errors.New("invalid policy YAML: it holds more than one document")
	}
	budget := expansion{nodes: expansionNodes, bytes: expansionBytes}
	if err := budget.charge(&document); err != nil {
		return parsedPolicy{}, fmt.Errorf("invalid policy YAML: %w", err)
	}
	var parsed parsedPolicy
	for _, value := range document.Content {
		if err := policyShape.check(value, "policy"); err != nil {
			return parsedPolicy{}, fmt.Errorf("invalid policy YAML: %w", err)
		}
		// Decoded as checked, so yaml.v3's own YAML 1.1 reading never
		// differs from the Rust node's.
		normalize(value)
		if err := value.Decode(&parsed); err != nil {
			return parsedPolicy{}, fmt.Errorf("invalid policy YAML: %w", err)
		}
	}
	return parsed, nil
}

// normalize tags each value as the Rust node reads it, its own tags dropped:
// text as a string, null as null, and a sequence or mapping as one.
func normalize(node *yaml.Node) {
	if node.Kind == yaml.AliasNode {
		// The node it names is normalized where it stands.
		return
	}
	kind := scalarOther
	if node.Kind == yaml.ScalarNode {
		// Read the scalar with its tag still set: an explicit `!!str` says
		// what it is, even when its text is a null word or empty.
		kind = scalarKind(node)
	}
	node.Style &^= yaml.TaggedStyle
	switch node.Kind {
	case yaml.SequenceNode:
		node.Tag = "!!seq"
	case yaml.MappingNode:
		node.Tag = "!!map"
	case yaml.ScalarNode:
		switch kind {
		case scalarText:
			node.Tag = "!!str"
		case scalarNull:
			node.Tag, node.Value, node.Style = "!!null", "", 0
		}
	}
	for _, child := range node.Content {
		normalize(child)
	}
}

// expansion is what is left of the Rust node's budget for a definition's
// values: each value, key and tag costs a node, each string and tag its bytes,
// and an alias costs what it names, each time it is named.
type expansion struct {
	nodes int
	bytes int
}

func (b *expansion) charge(node *yaml.Node) error {
	node = resolved(node)
	if node.Kind == yaml.DocumentNode {
		for _, child := range node.Content {
			if err := b.charge(child); err != nil {
				return err
			}
		}
		return nil
	}
	b.nodes--
	if tag, own := ownTag(node); own {
		// The Rust node holds the tag, less its `!`, then the value.
		b.nodes--
		b.bytes -= max(1, len(tag)-1)
	}
	if node.Kind == yaml.ScalarNode && scalarKind(node) == scalarText {
		b.bytes -= len(node.Value)
	}
	if b.nodes < 0 {
		return errors.New("policy YAML expansion exceeds node limit")
	}
	if b.bytes < 0 {
		return errors.New("policy YAML expansion exceeds byte limit")
	}
	for _, child := range node.Content {
		if err := b.charge(child); err != nil {
			return err
		}
	}
	return nil
}

// resolved is the node an alias names, or the node itself.
func resolved(node *yaml.Node) *yaml.Node {
	for node.Kind == yaml.AliasNode {
		node = node.Alias
	}
	return node
}

// ownTag is a tag written on the node that is not one of YAML's own (`!!…`):
// the Rust node reads past it to the value under it.
func ownTag(node *yaml.Node) (string, bool) {
	return node.Tag, node.Style&yaml.TaggedStyle != 0 && !strings.HasPrefix(node.Tag, "!!")
}

// What the Rust node reads a scalar as.
type scalar int

const (
	scalarText scalar = iota
	scalarNull
	// scalarOther is a boolean or a number, or a value its tag refuses.
	scalarOther
)

// scalarKind reads a scalar as serde_yaml does (YAML 1.2), not as yaml.v3
// resolves it (YAML 1.1): a quoted scalar is text, `!!null`, `!!bool`,
// `!!int` and `!!float` say what it is, and a plain one, or one under a tag of
// its own, is null, a boolean, a number or else text by its value.
func scalarKind(node *yaml.Node) scalar {
	plain := node.Style&^yaml.TaggedStyle == 0
	if node.Style&yaml.TaggedStyle != 0 {
		switch node.Tag {
		case "!!null":
			if isNullWord(node.Value) {
				return scalarNull
			}
			return scalarOther
		case "!!bool", "!!int", "!!float":
			return scalarOther
		}
		if _, own := ownTag(node); !own {
			return scalarText
		}
	}
	if !plain {
		return scalarText
	}
	v := node.Value
	switch {
	case v == "" || isNullWord(v):
		return scalarNull
	case v == "true" || v == "True" || v == "TRUE" || v == "false" || v == "False" || v == "FALSE":
		return scalarOther
	case isInteger(v):
		return scalarOther
	case !digitsButNotNumber(v) && isFloat(v):
		return scalarOther
	default:
		return scalarText
	}
}

func isNullWord(v string) bool {
	return v == "~" || v == "null" || v == "Null" || v == "NULL"
}

// digitsButNotNumber is a zero followed by digits, which YAML 1.2 reads as
// text.
func digitsButNotNumber(v string) bool {
	if len(v) > 0 && (v[0] == '-' || v[0] == '+') {
		v = v[1:]
	}
	return len(v) > 1 && v[0] == '0' && strings.Trim(v[1:], "0123456789") == ""
}

var radixPrefixes = []struct {
	prefix string
	base   int
}{{"0x", 16}, {"0o", 8}, {"0b", 2}}

// isInteger reports whether serde_yaml reads v as an integer: an unsigned one
// up to 128 bits or a negative one down to -2^127, in decimal or after `0x`,
// `0o` or `0b`.
func isInteger(v string) bool {
	unpositive := strings.TrimPrefix(v, "+")
	for _, radix := range radixPrefixes {
		if rest, ok := strings.CutPrefix(unpositive, radix.prefix); ok {
			if strings.HasPrefix(rest, "+") || strings.HasPrefix(rest, "-") {
				return false
			}
			if fitsInteger(rest, radix.base) {
				return true
			}
		}
	}
	if !strings.HasPrefix(unpositive, "+") && !strings.HasPrefix(unpositive, "-") &&
		!digitsButNotNumber(v) && fitsInteger(unpositive, 10) {
		return true
	}
	for _, radix := range radixPrefixes {
		if rest, ok := strings.CutPrefix(v, "-"+radix.prefix); ok && fitsInteger("-"+rest, radix.base) {
			return true
		}
	}
	return !digitsButNotNumber(v) && fitsInteger(v, 10)
}

// fitsInteger reports whether s, in base, is an integer of at most 128 bits
// unsigned, or at least -2^127.
func fitsInteger(s string, base int) bool {
	n, ok := new(big.Int).SetString(s, base)
	if !ok {
		return false
	}
	if n.Sign() < 0 {
		return n.Cmp(new(big.Int).Neg(new(big.Int).Lsh(big.NewInt(1), 127))) >= 0
	}
	return n.BitLen() <= 128
}

// rustFloat is the text Rust's `f64` parse reads as a number.
var rustFloat = regexp.MustCompile(`^[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?$`)

// isFloat reports whether serde_yaml reads v as a float: `.inf`, `-.inf` and
// `.nan` in their three cases, or a finite decimal.
func isFloat(v string) bool {
	unpositive := v
	if rest, ok := strings.CutPrefix(v, "+"); ok {
		if strings.HasPrefix(rest, "+") || strings.HasPrefix(rest, "-") {
			return false
		}
		unpositive = rest
	}
	switch {
	case unpositive == ".inf" || unpositive == ".Inf" || unpositive == ".INF":
		return true
	case v == "-.inf" || v == "-.Inf" || v == "-.INF" || v == ".nan" || v == ".NaN" || v == ".NAN":
		return true
	case !rustFloat.MatchString(unpositive):
		return false
	}
	float, err := strconv.ParseFloat(unpositive, 64)
	return err == nil && !math.IsInf(float, 0)
}

// yamlShape is the type a definition's value must have for the Rust node to read
// it into its field.
type yamlShape struct {
	kind   shapeKind
	elem   *yamlShape
	fields map[string]*yamlShape
}

type shapeKind int

const (
	// shapeText is a `String`: text, never null.
	shapeText shapeKind = iota
	// shapeOptionalText is an `Option<String>`: text or null.
	shapeOptionalText
	// shapeList is a `Vec`: a sequence of elem, or null.
	shapeList
	// shapeTexts is a `BTreeMap<String, String>`: a mapping of text to text,
	// or null.
	shapeTexts
	// shapeSection is a struct, or an `Option` of one: a mapping, or null.
	shapeSection
)

var (
	textShape     = &yamlShape{kind: shapeText}
	textListShape = &yamlShape{kind: shapeList, elem: textShape}
	relationShape = &yamlShape{kind: shapeSection, fields: map[string]*yamlShape{
		"name": textShape, "doc": textShape, "types": textListShape, "manages": textListShape,
	}}
	relationsShape = &yamlShape{kind: shapeList, elem: relationShape}
	policyShape    = &yamlShape{kind: shapeSection, fields: map[string]*yamlShape{
		"name":        textShape,
		"description": textShape,
		"spec":        textShape,
		"meta":        {kind: shapeTexts},
		"actor":       {kind: shapeSection, fields: map[string]*yamlShape{"relations": relationsShape}},
		"resources": {kind: shapeList, elem: &yamlShape{kind: shapeSection, fields: map[string]*yamlShape{
			"name":        textShape,
			"description": textShape,
			"permissions": {kind: shapeList, elem: &yamlShape{kind: shapeSection, fields: map[string]*yamlShape{
				"name": textShape, "doc": textShape, "expr": textShape,
			}}},
			"relations": relationsShape,
			"collection": {kind: shapeSection, fields: map[string]*yamlShape{
				"create": {kind: shapeOptionalText},
			}},
		}}},
	}}
)

// check refuses a value at path the Rust node cannot read as this shape, and a
// key of a section the shape does not name.
func (s *yamlShape) check(node *yaml.Node, path string) error {
	node = resolved(node)
	kind := scalarOther
	if node.Kind == yaml.ScalarNode {
		kind = scalarKind(node)
	}
	switch {
	case s.kind == shapeText && kind == scalarText:
		return nil
	case s.kind == shapeText:
		return fmt.Errorf("%s: invalid type, expected a string", path)
	case kind == scalarNull:
		return nil
	case s.kind == shapeOptionalText && kind == scalarText:
		return nil
	case s.kind == shapeOptionalText:
		return fmt.Errorf("%s: invalid type, expected a string or null", path)
	case s.kind == shapeList && node.Kind == yaml.SequenceNode:
		for i, element := range node.Content {
			if err := s.elem.check(element, fmt.Sprintf("%s[%d]", path, i)); err != nil {
				return err
			}
		}
		return nil
	case s.kind == shapeList:
		return fmt.Errorf("%s: invalid type, expected a sequence", path)
	case node.Kind != yaml.MappingNode:
		return fmt.Errorf("%s: invalid type, expected a mapping", path)
	}
	seen := make(map[string]bool, len(node.Content)/2)
	for i := 0; i+1 < len(node.Content); i += 2 {
		key := resolved(node.Content[i])
		if key.Kind != yaml.ScalarNode || scalarKind(key) != scalarText {
			return fmt.Errorf("%s: invalid type, expected a string key", path)
		}
		if seen[key.Value] {
			return fmt.Errorf("%s: duplicate entry with key %q", path, key.Value)
		}
		seen[key.Value] = true
		value := node.Content[i+1]
		if s.kind == shapeTexts {
			if err := textShape.check(value, path+"."+key.Value); err != nil {
				return err
			}
			continue
		}
		field := s.fields[key.Value]
		if field == nil {
			return fmt.Errorf("%s: unknown field `%s`", path, key.Value)
		}
		if err := field.check(value, path+"."+key.Value); err != nil {
			return err
		}
	}
	return nil
}

// specification is the policy's `spec`: `none` or `defra`, any case.
func (p parsedPolicy) specification() (string, error) {
	switch strings.ToLower(p.Spec) {
	case "", "none":
		return "", nil
	case "defra":
		return "defra", nil
	default:
		return "", fmt.Errorf("unknown policy specification '%s'", p.Spec)
	}
}

func (r parsedResource) hasPermission(name string) bool {
	for _, permission := range r.Permissions {
		if permission.Name == name {
			return true
		}
	}
	return false
}

func (r parsedResource) hasRelation(name string) bool {
	for _, relation := range r.Relations {
		if relation.Name == name {
			return true
		}
	}
	return false
}

func (r parsedResource) collectionCreate() *string {
	if r.Collection == nil {
		return nil
	}
	return r.Collection.Create
}

// checkPermissionExpressions refuses an `owner` relation a resource declares
// (it is injected), a permission whose expression names `owner`, and one
// naming a relation its resource does not have.
func checkPermissionExpressions(policy parsedPolicy) error {
	for _, resource := range policy.Resources {
		if resource.hasRelation("owner") {
			return fmt.Errorf("resource %s declares 'owner', a reserved relation name", resource.Name)
		}
		for _, permission := range resource.Permissions {
			if permission.Expr == "" {
				continue
			}
			tokens, err := expressionTokens(permission.Expr)
			if err != nil {
				return err
			}
			afterArrow := false
			for _, token := range tokens {
				switch token.kind {
				case tokenArrow:
					afterArrow = true
				case tokenIdentifier:
					if afterArrow {
						afterArrow = false
						continue
					}
					if token.text == "owner" {
						return errors.New("permission cannot reference `owner` relation")
					}
					if !resource.hasRelation(token.text) && !resource.hasPermission(token.text) {
						return fmt.Errorf("permission %s of resource %s names %s, which the resource does not have",
							permission.Name, resource.Name, token.text)
					}
				}
			}
		}
	}
	return nil
}

type tokenKind int

const (
	tokenIdentifier tokenKind = iota
	tokenOperator
	tokenArrow
	tokenParen
)

type token struct {
	kind tokenKind
	text string
}

// expressionTokens splits a permission expression into identifiers,
// operators (`+`, `-`, `&`), arrows (`->`) and parentheses.
func expressionTokens(expr string) ([]token, error) {
	var tokens []token
	runes := []rune(expr)
	for i := 0; i < len(runes); {
		r := runes[i]
		switch {
		case r == ' ' || r == '\t' || r == '\n' || r == '\r':
			i++
		case r == '-' && i+1 < len(runes) && runes[i+1] == '>':
			tokens = append(tokens, token{kind: tokenArrow})
			i += 2
		case r == '+' || r == '-' || r == '&':
			tokens = append(tokens, token{kind: tokenOperator})
			i++
		case r == '(' || r == ')':
			tokens = append(tokens, token{kind: tokenParen})
			i++
		case (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || r == '_':
			start := i
			for i < len(runes) && (unicode.IsLetter(runes[i]) || unicode.IsNumber(runes[i]) || runes[i] == '_') {
				i++
			}
			tokens = append(tokens, token{kind: tokenIdentifier, text: string(runes[start:i])})
		default:
			return nil, fmt.Errorf("permission expression %q: token recognition error", expr)
		}
	}
	return tokens, nil
}

// The Rust node's policy, as its JSON body holds it.
type rustPolicy struct {
	ID            string            `json:"id"`
	Name          string            `json:"name"`
	Description   string            `json:"description,omitempty"`
	Actor         *rustResource     `json:"actor,omitempty"`
	Resources     []rustResource    `json:"resources"`
	Attributes    map[string]string `json:"attributes"`
	Specification string            `json:"specification,omitempty"`
}

type rustResource struct {
	Name             string         `json:"name"`
	Description      string         `json:"description,omitempty"`
	Relations        []rustRelation `json:"relations"`
	CollectionCreate *string        `json:"collection_create,omitempty"`
}

type rustRelation struct {
	Name               string       `json:"name"`
	Description        string       `json:"description,omitempty"`
	Expression         expression   `json:"expression"`
	SubjectRestriction *restriction `json:"subject_restriction"`
	Manages            []string     `json:"manages"`
}

// buildPolicy checks the definition as the Rust node's schema does and builds
// its policy under id.
func buildPolicy(parsed parsedPolicy, id string) (rustPolicy, error) {
	if err := checkSchema(parsed); err != nil {
		return rustPolicy{}, err
	}
	spec, err := parsed.specification()
	if err != nil {
		return rustPolicy{}, err
	}
	if spec == "defra" {
		for _, resource := range parsed.Resources {
			for _, permission := range []string{"read", "write"} {
				if !resource.hasPermission(permission) {
					return rustPolicy{}, fmt.Errorf(
						"Defra specification requires permission '%s' on resource '%s'",
						permission, resource.Name)
				}
			}
		}
	}

	resources := make([]rustResource, 0, len(parsed.Resources))
	for _, resource := range parsed.Resources {
		// The reserved `owner` relation comes first, as the Rust node injects
		// it.
		owner := rustRelation{Name: "owner", Expression: expression{kind: exprThis}, Manages: []string{}}
		for _, relation := range resource.Relations {
			if relation.Name == "owner" {
				owner, err = buildRelation(relation)
				if err != nil {
					return rustPolicy{}, err
				}
			}
		}
		relations := []rustRelation{owner}
		for _, relation := range resource.Relations {
			if relation.Name == "owner" {
				continue
			}
			built, err := buildRelation(relation)
			if err != nil {
				return rustPolicy{}, err
			}
			relations = append(relations, built)
		}
		for _, permission := range resource.Permissions {
			computed := expression{kind: exprComputed, relation: "owner"}
			if permission.Expr != "" {
				user, err := parseExpression(permission.Expr)
				if err != nil {
					return rustPolicy{}, fmt.Errorf("permission %s of resource %s: %w",
						permission.Name, resource.Name, err)
				}
				computed = expression{kind: exprUnion, parts: []expression{computed, user}}
			}
			if spec == "defra" && permission.Name == "read" {
				computed = expression{kind: exprUnion, parts: []expression{
					computed, {kind: exprComputed, relation: "write"},
				}}
			}
			relations = append(relations, rustRelation{
				Name:        permission.Name,
				Description: permission.Doc,
				Expression:  computed,
				Manages:     []string{},
			})
		}
		resources = append(resources, rustResource{
			Name:             resource.Name,
			Description:      resource.Description,
			Relations:        relations,
			CollectionCreate: resource.collectionCreate(),
		})
	}

	actorRelations := make([]rustRelation, 0, len(parsed.Actor.Relations))
	for _, relation := range parsed.Actor.Relations {
		built, err := buildRelation(relation)
		if err != nil {
			return rustPolicy{}, err
		}
		actorRelations = append(actorRelations, built)
	}
	attributes := parsed.Meta
	if attributes == nil {
		attributes = map[string]string{}
	}
	policy := rustPolicy{
		ID:            id,
		Name:          parsed.Name,
		Description:   parsed.Description,
		Actor:         &rustResource{Name: "actor", Relations: actorRelations},
		Resources:     resources,
		Attributes:    attributes,
		Specification: spec,
	}
	if err := policy.check(); err != nil {
		return rustPolicy{}, err
	}
	return policy, nil
}

func buildRelation(parsed parsedRelation) (rustRelation, error) {
	restriction, err := subjectRestriction(parsed.Types)
	if err != nil {
		return rustRelation{}, err
	}
	manages := parsed.Manages
	if manages == nil {
		manages = []string{}
	}
	return rustRelation{
		Name:               parsed.Name,
		Description:        parsed.Doc,
		Expression:         expression{kind: exprThis},
		SubjectRestriction: restriction,
		Manages:            manages,
	}, nil
}

// checkSchema refuses what the Rust node's policy schema refuses: a name that
// is empty or too long, an identifier it cannot hold, a resource named twice
// or named `actor`, a relation or permission named twice, an `owner` relation
// with types or managed relations, an empty `collection.create`, a managed
// relation the resource does not have, and a subject type naming no resource
// or relation.
func checkSchema(policy parsedPolicy) error {
	if strings.TrimSpace(policy.Name) == "" || len(policy.Name) > 256 {
		return errors.New("policy name must contain 1–256 bytes")
	}
	names := make(map[string]map[string]bool, len(policy.Resources)+1)
	for _, resource := range policy.Resources {
		if err := checkIdentifier(resource.Name); err != nil {
			return err
		}
		if _, seen := names[resource.Name]; seen || resource.Name == "actor" {
			return fmt.Errorf("duplicate or reserved resource '%s'", resource.Name)
		}
		relations, err := relationNames(resource.Relations, true)
		if err != nil {
			return err
		}
		for _, permission := range resource.Permissions {
			if err := checkIdentifier(permission.Name); err != nil {
				return err
			}
			if relations[permission.Name] {
				return fmt.Errorf("duplicate or reserved relation '%s'", permission.Name)
			}
			relations[permission.Name] = true
		}
		if create := resource.collectionCreate(); create != nil && strings.TrimSpace(*create) == "" {
			return fmt.Errorf("collection create of resource '%s' must not be empty", resource.Name)
		}
		names[resource.Name] = relations
	}
	actor, err := relationNames(policy.Actor.Relations, false)
	if err != nil {
		return err
	}
	names["actor"] = actor
	for _, resource := range policy.Resources {
		if err := checkReferences(resource.Relations, names); err != nil {
			return err
		}
	}
	return checkReferences(policy.Actor.Relations, names)
}

func checkIdentifier(name string) error {
	if len(name) == 0 || len(name) > 128 {
		return fmt.Errorf("invalid policy identifier '%s'", name)
	}
	for i := range len(name) {
		c := name[i]
		letter := (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_'
		if !letter && (i == 0 || c < '0' || c > '9') {
			return fmt.Errorf("invalid policy identifier '%s'", name)
		}
	}
	return nil
}

func relationNames(relations []parsedRelation, withOwner bool) (map[string]bool, error) {
	names := make(map[string]bool, len(relations)+1)
	for _, relation := range relations {
		if err := checkIdentifier(relation.Name); err != nil {
			return nil, err
		}
		if names[relation.Name] {
			return nil, fmt.Errorf("duplicate relation '%s'", relation.Name)
		}
		names[relation.Name] = true
		if relation.Name == "owner" && (!withOwner || len(relation.Types) > 0 || len(relation.Manages) > 0) {
			return nil, errors.New("the owner relation cannot be customized")
		}
	}
	if withOwner {
		names["owner"] = true
	}
	return names, nil
}

func checkReferences(relations []parsedRelation, resources map[string]map[string]bool) error {
	for _, relation := range relations {
		for _, managed := range relation.Manages {
			held := false
			for _, other := range relations {
				held = held || other.Name == managed
			}
			if managed == "owner" || !held {
				return fmt.Errorf("invalid managed relation '%s'", managed)
			}
		}
		for _, subjectType := range relation.Types {
			subjectType = strings.TrimSpace(subjectType)
			if subjectType == "actor:individual" {
				continue
			}
			resource, named, _ := strings.Cut(subjectType, "->")
			relations, held := resources[resource]
			if !held || (named != "" && !relations[named]) {
				return fmt.Errorf("unknown subject type '%s'", subjectType)
			}
		}
	}
	return nil
}

// check refuses a relation whose expression names a relation its resource
// does not have, as the Rust node's `Policy::validate` does.
func (p rustPolicy) check() error {
	resources := append([]rustResource(nil), p.Resources...)
	if p.Actor != nil {
		resources = append(resources, *p.Actor)
	}
	for _, resource := range resources {
		for _, relation := range resource.Relations {
			if err := p.checkExpression(resource.Name, relation.Expression); err != nil {
				return err
			}
		}
	}
	return nil
}

func (p rustPolicy) hasRelation(resource, relation string) bool {
	found := p.resource(resource)
	return found != nil && found.relation(relation) != nil
}

// resource is the policy's resource of that name, its actor resource last.
func (p rustPolicy) resource(name string) *rustResource {
	for i := range p.Resources {
		if p.Resources[i].Name == name {
			return &p.Resources[i]
		}
	}
	if p.Actor != nil && p.Actor.Name == name {
		return p.Actor
	}
	return nil
}

func (r rustResource) relation(name string) *rustRelation {
	for i := range r.Relations {
		if r.Relations[i].Name == name {
			return &r.Relations[i]
		}
	}
	return nil
}

// checkRelationship refuses a relationship the Rust node's import refuses
// against the policy (`Relationship::validate`): an actor object or subject
// that is not a DID, a relation the resource does not have, a subject naming a
// resource or relation the policy does not have, and a subject the relation's
// restriction does not admit.
func (p rustPolicy) checkRelationship(resource, object, relation string, s subject) error {
	isActor := func(name string) bool { return p.Actor != nil && p.Actor.Name == name }
	if isActor(resource) && !isDID(object) {
		return errors.New("actor object must be a DID")
	}
	if s.kind == "EntitySet" && isActor(s.resource) && !isDID(s.object) {
		return errors.New("actor subject must be a DID")
	}
	found := p.resource(resource)
	if found == nil || found.relation(relation) == nil {
		return fmt.Errorf("relation '%s' not found on resource '%s'", relation, resource)
	}
	if s.kind == "EntitySet" {
		exists := p.resource(s.resource) != nil
		if s.relation != "" {
			exists = p.hasRelation(s.resource, s.relation)
		}
		if !exists {
			return fmt.Errorf("its subject names %s#%s, which the policy does not have",
				s.resource, s.relation)
		}
	}
	terminal := s
	if s.kind == "EntitySet" && isActor(s.resource) && s.relation == "" {
		terminal = subject{kind: "Entity"}
	}
	if restriction := found.relation(relation).SubjectRestriction; restriction != nil &&
		!restriction.admits(terminal) {
		return fmt.Errorf("its %s subject is not of a type relation '%s' declares", terminal.kind, relation)
	}
	return nil
}

func (p rustPolicy) checkExpression(resource string, expr expression) error {
	switch expr.kind {
	case exprComputed:
		if !p.hasRelation(resource, expr.relation) {
			return fmt.Errorf("ComputedUserset references non-existent relation '%s' in resource '%s'",
				expr.relation, resource)
		}
	case exprTupleToUserset:
		if !p.hasRelation(resource, expr.tupleRelation) {
			return fmt.Errorf("TupleToUserset references non-existent tuple relation '%s' in resource '%s'",
				expr.tupleRelation, resource)
		}
	case exprUnion, exprIntersection:
		for _, part := range expr.parts {
			if err := p.checkExpression(resource, part); err != nil {
				return err
			}
		}
	case exprDifference:
		if err := p.checkExpression(resource, *expr.base); err != nil {
			return err
		}
		return p.checkExpression(resource, *expr.subtract)
	}
	return nil
}

// restriction is a relation's subject restriction, as the Rust node's
// `SubjectRestriction` holds it: `Actor` (a DID or every actor), `Entity` (a
// DID only), `EntitySet` (the actors a resource's relation names, or an
// object of the resource when the relation is empty), or `AnyOf` the ones a
// relation's several types name.
type restriction struct {
	kind     string
	resource string
	relation string
	anyOf    []restriction
}

func (r restriction) MarshalJSON() ([]byte, error) {
	switch r.kind {
	case "Actor", "Entity":
		return json.Marshal(r.kind)
	case "EntitySet":
		return json.Marshal(map[string]any{
			"EntitySet": struct {
				Resource string `json:"resource"`
				Relation string `json:"relation"`
			}{r.resource, r.relation},
		})
	case "AnyOf":
		return json.Marshal(map[string]any{"AnyOf": r.anyOf})
	default:
		return nil, fmt.Errorf("subject restriction %q", r.kind)
	}
}

// admits reports whether the restriction admits the subject, as the Rust
// node's `SubjectRestriction::satisfies` does.
func (r restriction) admits(s subject) bool {
	switch r.kind {
	case "Entity":
		return s.kind == "Entity"
	case "Actor":
		return s.kind == "Entity" || s.kind == "Wildcard"
	case "EntitySet":
		return s.kind == "EntitySet" && s.resource == r.resource && s.relation == r.relation
	case "AnyOf":
		return slices.ContainsFunc(r.anyOf, func(inner restriction) bool { return inner.admits(s) })
	default:
		return false
	}
}

// subjectRestriction maps a relation's declared types as the Rust node does:
// `actor`, `actor:individual`, `resource->relation` and a bare `resource`,
// several of them as any of them, none as no restriction.
func subjectRestriction(types []string) (*restriction, error) {
	restrictions := make([]restriction, 0, len(types))
	for _, subjectType := range types {
		subjectType = strings.TrimSpace(subjectType)
		var built restriction
		switch {
		case subjectType == "actor":
			built = restriction{kind: "Actor"}
		case subjectType == "actor:individual":
			built = restriction{kind: "Entity"}
		case strings.Contains(subjectType, "->"):
			resource, relation, _ := strings.Cut(subjectType, "->")
			if resource == "" || relation == "" {
				return nil, fmt.Errorf(
					"invalid relation type '%s': expected 'actor', 'resource', or 'resource->relation'",
					subjectType)
			}
			built = restriction{kind: "EntitySet", resource: resource, relation: relation}
		case subjectType == "":
			return nil, errors.New("empty relation type")
		default:
			built = restriction{kind: "EntitySet", resource: subjectType}
		}
		restrictions = append(restrictions, built)
	}
	switch len(restrictions) {
	case 0:
		return nil, nil
	case 1:
		return &restrictions[0], nil
	default:
		return &restriction{kind: "AnyOf", anyOf: restrictions}, nil
	}
}

type exprKind int

const (
	exprThis exprKind = iota
	exprComputed
	exprTupleToUserset
	exprUnion
	exprIntersection
	exprDifference
)

// expression is a relation's expression, as the Rust node's
// `RelationExpression` holds it.
type expression struct {
	kind             exprKind
	relation         string
	tupleRelation    string
	computedRelation string
	parts            []expression
	base, subtract   *expression
}

func (e expression) MarshalJSON() ([]byte, error) {
	switch e.kind {
	case exprThis:
		return json.Marshal("this")
	case exprComputed:
		return json.Marshal(map[string]any{
			"computed_userset": map[string]string{"relation": e.relation},
		})
	case exprTupleToUserset:
		return json.Marshal(map[string]any{
			"tuple_to_userset": map[string]string{
				"tuple_relation":    e.tupleRelation,
				"computed_relation": e.computedRelation,
			},
		})
	case exprUnion:
		return json.Marshal(map[string]any{"union": e.parts})
	case exprIntersection:
		return json.Marshal(map[string]any{"intersection": e.parts})
	case exprDifference:
		var out bytes.Buffer
		out.WriteString(`{"difference":{"base":`)
		base, err := json.Marshal(e.base)
		if err != nil {
			return nil, err
		}
		out.Write(base)
		out.WriteString(`,"subtract":`)
		subtract, err := json.Marshal(e.subtract)
		if err != nil {
			return nil, err
		}
		out.Write(subtract)
		out.WriteString(`}}`)
		return out.Bytes(), nil
	default:
		return nil, fmt.Errorf("expression kind %d", e.kind)
	}
}

// parseExpression parses a permission expression as the Rust node does:
// `_this`, a relation, `relation->relation`, and `+`, `&`, `-` of equal
// precedence from the left, with parentheses; a union of unions and an
// intersection of intersections flattened.
func parseExpression(input string) (expression, error) {
	return parseBounded(input, 128)
}

func parseBounded(input string, remaining int) (expression, error) {
	if remaining == 0 {
		return expression{}, errors.New("expression exceeds nesting limit of 128")
	}
	input = strings.TrimSpace(input)
	if input == "" {
		return expression{}, errors.New("empty expression")
	}
	if strings.HasPrefix(input, "(") && strings.HasSuffix(input, ")") && fullyParenthesized(input) {
		return parseBounded(input[1:len(input)-1], remaining-1)
	}
	if at, op, found := rightmostOperator(input); found {
		left, err := parseBounded(input[:at], remaining-1)
		if err != nil {
			return expression{}, err
		}
		right, err := parseBounded(input[at+1:], remaining-1)
		if err != nil {
			return expression{}, err
		}
		switch op {
		case '+':
			return merged(exprUnion, left, right), nil
		case '&':
			return merged(exprIntersection, left, right), nil
		default:
			return expression{kind: exprDifference, base: &left, subtract: &right}, nil
		}
	}
	return parseTerm(input)
}

// fullyParenthesized is whether the outer parentheses enclose the whole input.
func fullyParenthesized(input string) bool {
	depth := 0
	for i := range len(input) {
		switch input[i] {
		case '(':
			depth++
		case ')':
			depth--
			if depth == 0 && i < len(input)-1 {
				return false
			}
		}
	}
	return true
}

// rightmostOperator is the last `+`, `&` or `-` outside parentheses, never the
// `-` of an arrow.
func rightmostOperator(input string) (int, byte, bool) {
	depth := 0
	at, op, found := 0, byte(0), false
	for i := range len(input) {
		switch c := input[i]; c {
		case '(':
			depth++
		case ')':
			depth--
		case '+', '&':
			if depth == 0 {
				at, op, found = i, c, true
			}
		case '-':
			if depth == 0 && !(i+1 < len(input) && input[i+1] == '>') {
				at, op, found = i, c, true
			}
		}
	}
	return at, op, found
}

func parseTerm(input string) (expression, error) {
	input = strings.TrimSpace(input)
	if input == "_this" {
		return expression{kind: exprThis}, nil
	}
	arrows := strings.Split(input, "->")
	switch {
	case len(arrows) == 2:
		tuple, computed := strings.TrimSpace(arrows[0]), strings.TrimSpace(arrows[1])
		if tuple == "" {
			return expression{}, errors.New("empty tuple relation in TupleToUserset")
		}
		if computed == "" {
			return expression{}, errors.New("empty computed relation in TupleToUserset")
		}
		if err := checkExpressionIdentifier(tuple); err != nil {
			return expression{}, err
		}
		if err := checkExpressionIdentifier(computed); err != nil {
			return expression{}, err
		}
		return expression{kind: exprTupleToUserset, tupleRelation: tuple, computedRelation: computed}, nil
	case len(arrows) > 2:
		return expression{}, errors.New("too many '->' in expression")
	default:
		if err := checkExpressionIdentifier(input); err != nil {
			return expression{}, err
		}
		return expression{kind: exprComputed, relation: input}, nil
	}
}

func checkExpressionIdentifier(name string) error {
	if name == "" {
		return errors.New("empty identifier")
	}
	for i := range len(name) {
		c := name[i]
		letter := (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_'
		if i == 0 && !letter {
			return fmt.Errorf("identifier must start with letter or underscore: '%s'", name)
		}
		if !letter && !(c >= '0' && c <= '9') {
			return fmt.Errorf("invalid character '%c' in identifier: '%s'", c, name)
		}
	}
	return nil
}

// merged joins two expressions under kind, taking the parts of either side
// that is already of that kind.
func merged(kind exprKind, left, right expression) expression {
	var parts []expression
	for _, side := range []expression{left, right} {
		if side.kind == kind {
			parts = append(parts, side.parts...)
		} else {
			parts = append(parts, side)
		}
	}
	return expression{kind: kind, parts: parts}
}
