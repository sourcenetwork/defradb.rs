package convert

import "testing"

// TestAValueIsReportedOnceHoweverManyDocumentsHoldIt requires a value three
// documents share to be named once, with the first two holders, not once per
// later holder; a document holding it twice (an array repeating an element) is
// no collision, and another value is its own.
func TestAValueIsReportedOnceHoweverManyDocumentsHoldIt(t *testing.T) {
	held := make(map[string]*holder)
	type claimed struct {
		key, doc string
		first    string
		report   bool
	}
	for _, step := range []claimed{
		{key: `"X"`, doc: "a"},
		{key: `"X"`, doc: "a"},
		{key: `"X"`, doc: "b", first: "a", report: true},
		{key: `"X"`, doc: "c"},
		{key: `"Y"`, doc: "c"},
		{key: `"Y"`, doc: "d", first: "c", report: true},
	} {
		first, report := claim(held, step.key, step.doc)
		if first != step.first || report != step.report {
			t.Fatalf("claim %s by %s = (%q, %v), want (%q, %v)",
				step.key, step.doc, first, report, step.first, step.report)
		}
	}
}
