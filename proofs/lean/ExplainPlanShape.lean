/-!
A scenario checks an explain plan. A cursor can request five rows even when
the scan fetches only two. The matcher must never mistake a page size or an
attribute for a scan result, or discard a cursor or all-documents wrapper.

Rust owner: tools/integration-test/src/scenario/matcher/explain.rs
`is_plan_node`, `trim_pattern`, `find_target`, `match_explain_graph`, `match_explain_scan`.
-/
namespace ExplainPlanShape

-- A plan path can carry extra attributes at any level. Only named plan
-- edges belong to its skeleton or lead to a target scan.
inductive Key where -- Keys on one path through the explanation.
  | cursor | allDocs | scan | attribute -- The attribute may look like a plan object.
  deriving DecidableEq -- Structural equality on these four tags.

def child : Key → Bool -- Shared recognition for shape and traversal.
  | .attribute => false -- Ignore arbitrary attributes, even object-valued ones.
  | _ => true -- Each named plan edge contributes one level.

def skeleton (path : List Key) := path.filter child -- Keep the order of plan edges.

-- Stacking either wrapper above a child cannot erase the subtree.
theorem keep_wrapper (k : Key) (rest : List Key) (h : k = .cursor ∨ k = .allDocs) : -- Both cases.
    skeleton (k :: rest) = k :: skeleton rest := by -- One more level, same child.
  rcases h with rfl | rfl <;> simp [skeleton, child] -- Both are structural names.

-- Every scan on the path remains reachable through the retained wrappers.
theorem scan_reachable (path : List Key) : -- Arbitrary number of levels.
    Key.scan ∈ skeleton path ↔ Key.scan ∈ path := by -- Neither invent nor lose scans.
  simp [skeleton, child] -- The filter always keeps scan edges.

-- Adding a page size cannot change the expected structure.
theorem ignore_attribute (rest : List Key) : -- Applies at any depth.
    skeleton (.attribute :: rest) = skeleton rest := by -- Attributes add no edges.
  simp [skeleton, child] -- The attribute is not a plan child.

end ExplainPlanShape
