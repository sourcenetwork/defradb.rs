package convert

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"unicode"

	"gopkg.in/yaml.v3"
)

// A Go node keeps each document access-control policy as the definition its
// creator gave it; the Rust node keeps the policy it builds from that
// definition. policyBody builds the Rust node's policy from a Go policy's
// definition, under the Go policy's ID, as the Rust node's `add_policy` builds
// one from the same text (`acp::policy_yaml`): the same checks refuse what the
// Rust node would refuse, `owner` is injected first into each resource, each
// permission becomes a relation computed as `owner` and its expression, and
// each relation's `types` become its subject restriction. The ID is the Go
// node's own, so the collections naming it keep naming it.
func policyBody(id, definition string) (string, error) {
	parsed, err := parsePolicy(definition)
	if err != nil {
		return "", err
	}
	if parsed.Name == "" {
		return "", errors.New("name required")
	}
	if err := checkPermissionExpressions(parsed); err != nil {
		return "", err
	}
	policy, err := buildPolicy(parsed, id)
	if err != nil {
		return "", err
	}
	body, err := json.Marshal(policy)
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

// parsePolicy reads a definition, YAML or JSON (which is YAML), refusing a key
// the Rust node does not know.
func parsePolicy(definition string) (parsedPolicy, error) {
	var parsed parsedPolicy
	decoder := yaml.NewDecoder(strings.NewReader(definition))
	decoder.KnownFields(true)
	if err := decoder.Decode(&parsed); err != nil {
		return parsedPolicy{}, fmt.Errorf("invalid policy YAML: %w", err)
	}
	return parsed, nil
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
	for _, candidate := range p.Resources {
		if candidate.Name == resource {
			return candidate.hasRelation(relation)
		}
	}
	return p.Actor != nil && p.Actor.Name == resource && p.Actor.hasRelation(relation)
}

func (r rustResource) hasRelation(name string) bool {
	for _, relation := range r.Relations {
		if relation.Name == name {
			return true
		}
	}
	return false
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
