import Std

/-!
# ChunkSplit.Registry: a node cuts with the cutter a definition records

The story, in plain words.

* Who acts: a `@chunk` field's definition names a cutter, say `words`, at a
  version and, for a module cutter, with the module's hash. The node that cuts
  the field asks its own cutters for that name, version and hash.
* What can happen: the node holds a cutter under that name whose version and
  hash agree with the definition's record, and cuts the text with it. Or it
  holds no cutter under that name, or one of another version, or one whose
  module hash differs, and refuses, naming which of the three it is.
* What must never happen: a node cutting a field with a cutter the definition
  did not pick — cutting with `text` because `words` is missing, cutting with
  another version of `words`, or cutting with other module bytes than the
  definition records — since two nodes would then hold "the same" collection
  and cut the same text into different chunks. Nor a refusal that leaves out
  the cutters the node does have, which leaves the reader nothing to do about
  it. Nor a node built with one name held at one version by two cutters, since
  only one of them could ever be the cutter a definition naming them cuts with.

This is what makes the interface extensible: a cutter has a name, a version and
an optional module hash, a node is its text cutter followed by the cutters it
was registered with, and the cutter kept under a name at a version is the one a
definition naming it cuts with. So a provider outside the node adds a cutter by
registering it, with no change to the node, and registering another module
never changes what a recorded one resolves to.

The cutting itself, and what a cutter's version rules, are modeled in
`ChunkSplit.Split`, `Covers`, `Bounded` and `Local`.

Rust anchors:
* `crates/building-blocks/chunk-split/src/split/cutter.rs` `Cutter` (name,
  version, cut, hash), `TEXT_CUTTER`, `UnknownCutter`, `CutterHash`. Modeled by
  `Cutter`, `Unknown` and `Refused`.
* `crates/building-blocks/chunk-split/src/split/registry.rs` `Registration::new`,
  `Cutters::new`, `Cutters::cutter`, `Cutters::resolve`, `Cutters::provided`,
  `Cutters::register_module`, `Cutters::ensure_module_name`,
  `RegistryError::VersionMismatch`. Modeled by `build`, `resolve`, `pick` and
  `Refused`; a module registration under a built-in name is refused like a
  static one. `Cutters::new` refuses a name registered twice
  (`RegistryError::Duplicate`) and a cutter reporting a name it did not register
  under (`RegistryError::NameMismatch`). Modeled by `Registrable` and the three
  theorems under it: a build of registrations that hold one name at one version
  once, and never the text one, holds every name at every version once.
* `crates/entry-points/defra-node/src/node_builder.rs` `NodeBuilder::with_cutter`:
  a provider's registration, and no node change. Modeled by `build` too.

Verify: `cd proofs/lean && lake build ChunkSplit`
-/

namespace ChunkSplit.Registry

-- A way of cutting a `@chunk` field's text. Its name, version and module hash
-- are modeled by numbers.
structure Cutter where
  -- The cutter's name, as a field definition writes it.
  name : Nat
  -- The version of the cutter's rules. Required: there is no unversioned cutter.
  version : Nat
  -- The module's hash, or none for a cutter of this build.
  hash : Option Nat
  -- Two cutters can be compared for equality.
  deriving DecidableEq, Repr

-- The name a definition writes for the built-in text cutter.
def textName : Nat := 0

-- The text cutter, which every node has and which cuts as the text was cut
-- before cutters were named.
def textCutter : Cutter :=
  -- Its name is `text`, its version is the definition's splitter version, and it is no module.
  ⟨textName, 1, none⟩

-- One node's cutters, in the order it holds them.
abbrev Cutters := List Cutter

-- What a field definition records about the cutter that cuts it.
structure Recorded where
  -- The name the definition writes.
  name : Nat
  -- The version of the cutter's rules the definition records.
  version : Nat
  -- The module hash the definition records, or none for a built-in cutter.
  hash : Option Nat
  -- Two records can be compared for equality.
  deriving DecidableEq, Repr

-- What a definition that names the text cutter records.
def textRecorded : Recorded :=
  -- `text`, the text cutter's version, and no module hash.
  ⟨textName, textCutter.version, none⟩

-- What a node is built with: the text cutter, then what a provider registered.
def build (regs : Cutters) : Cutters :=
  -- A registration is the whole of adding a cutter.
  textCutter :: regs

-- The cutters one node holds under `name`, in the order it holds them.
def named : Cutters → Nat → Cutters
  -- A node with no cutters has none under any name.
  | [], _ => []
  -- This one is kept when it has the name, and so are the ones after it;
  -- otherwise only the ones after it are.
  | c :: cs, n => if c.name = n then c :: named cs n else named cs n

-- A definition names a cutter the node it reached was not built with.
structure Unknown where
  -- The name the definition writes.
  name : Nat
  -- The names the refusing node does have.
  provided : List Nat
  -- Two refusals can be compared for equality.
  deriving DecidableEq, Repr

-- What a node holding `cs` refuses a definition naming `n` with.
def refusal (cs : Cutters) (n : Nat) : Unknown :=
  -- The name it lacked, and every name it does have, in order.
  ⟨n, cs.map Cutter.name⟩

-- Why a definition's recorded cutter did not resolve: no cutter under the name,
-- or another version of it, or another module hash.
inductive Refused where
  -- The node holds no cutter under the recorded name.
  | unknown (u : Unknown)
  -- The node holds that name only at another version: what was recorded, what it holds.
  | version (recorded held : Nat)
  -- The node holds that name and version, but at another module hash: what was recorded, what it holds.
  | hash (recorded held : Option Nat)
  -- Two refusals can be compared for equality.
  deriving DecidableEq, Repr

-- Among the cutters `all` held under a name, the one at the recorded version,
-- refused with the version the node holds when there is none, and with the
-- module hash when the one it holds is not the recorded module.
def pick (first : Cutter) (all : Cutters) (r : Recorded) : Except Refused Cutter :=
  -- Look through the cutters held under the recorded name
  match all.find? (fun c => decide (c.version = r.version)) with
  -- none at the recorded version: refuse with the version the node holds,
  | none => .error (.version r.version first.version)
  -- the one at the recorded version: the answer only at the recorded hash.
  | some c => if c.hash = r.hash then .ok c else .error (.hash r.hash c.hash)

-- The cutter a definition recording `r` resolves to on a node holding `cs`:
-- the one cutter kept under `r.name` whose version and hash are `r`'s.
def resolve (cs : Cutters) (r : Recorded) : Except Refused Cutter :=
  -- Look only among the cutters kept under the recorded name.
  match named cs r.name with
  -- None is kept under that name: the node lacks the cutter.
  | [] => .error (.unknown (refusal cs r.name))
  -- Otherwise look for the recorded version among the cutters kept under that name.
  | first :: rest => pick first (first :: rest) r

-- A node that keeps no cutter under the recorded name refuses the definition.
theorem resolve_when_none (cs : Cutters) (r : Recorded) (h : named cs r.name = []) :
    resolve cs r = .error (.unknown (refusal cs r.name)) := by
  -- Resolution looks only among the cutters kept under the recorded name.
  simp [resolve, h]

-- A node that keeps cutters under the recorded name looks for the recorded version among them.
theorem resolve_when_some (cs : Cutters) (r : Recorded) (first : Cutter)
    (rest : Cutters) (h : named cs r.name = first :: rest) :
    resolve cs r = pick first (first :: rest) r := by
  -- Resolution looks only among the cutters kept under the recorded name.
  simp [resolve, h]

-- No cutter held under the name is at the recorded version.
theorem pick_when_none (first : Cutter) (all : Cutters) (r : Recorded)
    (h : all.find? (fun c => decide (c.version = r.version)) = none) :
    pick first all r = .error (.version r.version first.version) := by
  -- The lookup answers with none.
  simp [pick, h]

-- The cutter at the recorded version is held at the recorded module hash.
theorem pick_when_hash (first : Cutter) (all : Cutters) (r : Recorded) (c : Cutter)
    (h : all.find? (fun x => decide (x.version = r.version)) = some c)
    (hhash : c.hash = r.hash) : pick first all r = .ok c := by
  -- The lookup answers with `c`, whose hash is the recorded one.
  simp [pick, h, hhash]

-- The cutter at the recorded version is held at another module hash.
theorem pick_when_other_hash (first : Cutter) (all : Cutters) (r : Recorded) (c : Cutter)
    (h : all.find? (fun x => decide (x.version = r.version)) = some c)
    (hhash : c.hash ≠ r.hash) : pick first all r = .error (.hash r.hash c.hash) := by
  -- The lookup answers with `c`, whose hash is not the recorded one.
  simp [pick, h, hhash]

-- A cutter kept under a name is named by that name.
private theorem name_of_mem_named : ∀ (cs : Cutters) (n : Nat) (c : Cutter),
    c ∈ named cs n → c.name = n
  -- No cutter is kept under any name here.
  | [], _, _, h => by cases h
  -- This one is kept when it has the name, and the rest are kept under it either way.
  | d :: ds, n, c, h => by
    simp only [named] at h
    by_cases hd : d.name = n
    · rw [if_pos hd] at h
      rcases List.mem_cons.mp h with heq | hmem
      · rw [heq]; exact hd
      · exact name_of_mem_named ds n c hmem
    · rw [if_neg hd] at h
      exact name_of_mem_named ds n c h

-- A cutter of another name changes nothing kept under a name.
private theorem named_other (cs : Cutters) (n : Nat) (m : Cutter) (h : m.name ≠ n) :
    named (cs ++ [m]) n = named cs n := by
  -- Go through the node's cutters.
  induction cs with
  | nil =>
    -- Only the new cutter is there, and it has another name.
    simp [named, h]
  | cons d ds ih =>
    -- This one is unchanged, and the rest follow the induction.
    simp only [List.cons_append, named, ih]

-- A cutter of the same name is kept at the end of what is kept under the name.
private theorem named_same (cs : Cutters) (n : Nat) (m : Cutter) (h : m.name = n) :
    named (cs ++ [m]) n = named cs n ++ [m] := by
  -- Go through the node's cutters.
  induction cs with
  | nil =>
    -- Only the new cutter is there, and it has the name.
    simp [named, h]
  | cons d ds ih =>
    -- This one is kept or not on its own name, and the rest follow the induction.
    by_cases hd : d.name = n
    · simp [List.cons_append, named, hd, ih]
    · simp [List.cons_append, named, hd, ih]

-- A list of cutters none of which is named `n` keeps none under `n`.
private theorem named_empty (cs : Cutters) (n : Nat) (h : ∀ c ∈ cs, c.name ≠ n) :
    named cs n = [] := by
  -- Go through the node's cutters.
  induction cs with
  | nil => rfl
  | cons d ds ih =>
    -- This one is named otherwise,
    simp only [named]
    rw [if_neg (h d (List.mem_cons_self ..))]
    -- and so is every one after it.
    exact ih (fun c hc => h c (List.mem_cons_of_mem d hc))

-- A cutter no list element is found by predicate `p` for gives no answer.
private theorem find?_none_of (l : Cutters) (p : Cutter → Bool)
    (h : ∀ c ∈ l, p c = false) : l.find? p = none := by
  -- Go through the list.
  induction l with
  | nil => rfl
  | cons x xs ih =>
    -- This one is not found,
    have hx : p x = false := h x (List.mem_cons_self ..)
    -- and neither is any one after it.
    have hxs : ∀ c ∈ xs, p c = false := fun c hc => h c (List.mem_cons_of_mem x hc)
    simp [List.find?_cons, hx, ih hxs]

-- A cutter the predicate misses at the end of a list is not found in the list.
private theorem find?_snoc_false (l : Cutters) (m : Cutter) (p : Cutter → Bool)
    (hm : p m = false) : (l ++ [m]).find? p = l.find? p := by
  -- Go through the list.
  induction l with
  | nil =>
    -- Only the missed cutter is there.
    simp [hm]
  | cons x xs ih =>
    -- This one is found or not, and if not the rest are searched alike.
    rw [List.cons_append, List.find?_cons, List.find?_cons]
    cases hx : p x <;> simp [hx, ih]

/-- A cutter a definition resolves to has exactly the name, version and module
hash its definition records. -/
theorem a_resolved_cutter_is_the_recorded_one (cs : Cutters) (r : Recorded) (c : Cutter)
    (h : resolve cs r = .ok c) :
    c.name = r.name ∧ c.version = r.version ∧ c.hash = r.hash := by
  -- Look only among the cutters kept under the recorded name.
  cases hn : named cs r.name with
  | nil =>
    -- No cutter is kept under that name, so the definition cannot have resolved.
    rw [resolve_when_none cs r hn] at h
    simp at h
  | cons first rest =>
    -- The node chose among the cutters kept under that name.
    rw [resolve_when_some cs r first rest hn] at h
    cases hf : (first :: rest).find? (fun x => decide (x.version = r.version)) with
    | none =>
      -- No cutter is at the recorded version, so the definition cannot have resolved.
      rw [pick_when_none first (first :: rest) r hf] at h
      simp at h
    | some chosen =>
      -- The chosen cutter is the answer only at the recorded hash.
      by_cases hhash : chosen.hash = r.hash
      · rw [pick_when_hash first (first :: rest) r chosen hf hhash] at h
        injection h with heq
        subst heq
        -- It is kept under the recorded name,
        have hmem : chosen ∈ named cs r.name := by
          rw [hn]
          exact List.mem_of_find?_eq_some hf
        have hname := name_of_mem_named cs r.name chosen hmem
        -- and it was found at the recorded version.
        have hver : chosen.version = r.version := by
          have hsome := List.find?_some hf
          simpa using hsome
        exact ⟨hname, hver, hhash⟩
      · -- Another hash never resolves.
        rw [pick_when_other_hash first (first :: rest) r chosen hf hhash] at h
        simp at h

/-- The text cutter is the default: a definition that records it cuts with it,
whatever else the node was built with. -/
theorem text_stays_the_default (regs : Cutters) (r : Recorded)
    (h : r = textRecorded) :
    resolve (build regs) r = .ok textCutter := by
  -- The definition records the text cutter,
  subst h
  -- which the node holds first, since it is the first cutter a build has.
  have hnamed : named (build regs) textRecorded.name = textCutter :: named regs textName := by
    simp [build, named, textCutter, textName, textRecorded]
  rw [resolve_when_some (build regs) textRecorded textCutter (named regs textName) hnamed]
  -- It is found at the recorded version as the first of them,
  have hf : (textCutter :: named regs textName).find?
      (fun x => decide (x.version = textRecorded.version)) = some textCutter := by
    simp [List.find?_cons, textCutter, textRecorded]
  -- and its record is the one the definition keeps.
  rw [pick_when_hash textCutter (textCutter :: named regs textName) textRecorded textCutter hf rfl]

/-- A cutter registered under another name than the text one is the cutter kept
under that name at its version and hash: a provider outside the node adds one
with no node change. -/
theorem registration_is_the_cutter (c : Cutter) (regs : Cutters)
    (hname : c.name ≠ textName) :
    resolve (build (c :: regs)) ⟨c.name, c.version, c.hash⟩ = .ok c := by
  -- The text cutter the build starts with has another name,
  have hte : textCutter.name ≠ c.name := by
    simp only [textCutter, textName]
    exact fun hh => hname hh.symm
  -- so the registration is the first cutter kept under its name.
  have hnamed : named (build (c :: regs)) c.name = c :: named regs c.name := by
    simp [build, named, hte]
  rw [resolve_when_some (build (c :: regs)) ⟨c.name, c.version, c.hash⟩ c (named regs c.name)
    hnamed]
  -- It is found at its own version as the first of them,
  have hf : (c :: named regs c.name).find? (fun x => decide (x.version = c.version)) = some c := by
    simp [List.find?_cons]
  -- and its record is the definition's.
  rw [pick_when_hash c (c :: named regs c.name) ⟨c.name, c.version, c.hash⟩ c hf rfl]

/-- The registrations a build accepts: no two cutters under one name at one
version, and none under the text cutter's own name, which the node adds itself. -/
def Registrable (regs : Cutters) : Prop :=
  -- No name is held at one version by two cutters,
  (regs.map (fun c => (c.name, c.version))).Nodup ∧
  -- and none is the text cutter's, which every node has already.
  ∀ c ∈ regs, c.name ≠ textName

/-- A build of registrations a node accepts holds every name at every version
once, so no name is held at one version by two cutters and `resolve` answers
with the one the definition means. -/
theorem build_names_are_nodup (regs : Cutters) (h : Registrable regs) :
    ((build regs).map (fun c => (c.name, c.version))).Nodup := by
  -- The registered names and versions are one per cutter, and none has the text name,
  obtain ⟨hnodup, htext⟩ := h
  -- so the text cutter's pair is not among them.
  simp only [build, List.map_cons, textCutter, textName]
  refine List.nodup_cons.mpr ⟨?_, hnodup⟩
  intro hmem
  obtain ⟨c, hc, hpair⟩ := List.mem_map.mp hmem
  -- the first component of its pair is the text name,
  have hname : c.name = textName := by
    have := congrArg Prod.fst hpair
    simpa [textName] using this
  -- which the registration of `c` says it is not.
  exact htext c hc hname

/-- Two registrations under one name at one version are refused: a node built
with them would hold that name and version twice, and only one of the two could
be the cutter a definition naming them cuts with. -/
theorem a_repeated_name_fails_the_build (c d : Cutter) (regs : Cutters)
    (hname : c.name = d.name) (hversion : c.version = d.version) :
    ¬ Registrable (c :: d :: regs) := by
  -- A name held at one version twice is not one per cutter.
  rintro ⟨hnodup, _⟩
  rw [List.map_cons, List.map_cons, List.nodup_cons] at hnodup
  -- The second registration's name and version
  have hmem : (c.name, c.version) ∈ (d :: regs).map (fun x => (x.name, x.version)) := by
    rw [hname, hversion]
    exact List.mem_cons_self ..
  -- are the first one's, so the first is not alone under it.
  exact hnodup.1 hmem

/-- A registration under the text cutter's own name is refused: the node adds
that cutter itself, so the name would be held by two cutters. -/
theorem a_text_name_registration_fails_the_build (c : Cutter) (regs : Cutters)
    (h : c.name = textName) : ¬ Registrable (c :: regs) := by
  -- The text cutter is added by the node, so nothing may claim its name.
  rintro ⟨_, htext⟩
  exact htext c (List.mem_cons_self ..) h

/-- A definition cuts with the cutter it names, never with another one. -/
theorem cuts_with_the_named_cutter (cs : Cutters) (r : Recorded) (c : Cutter)
    (h : resolve cs r = .ok c) : c.name = r.name := by
  -- A resolved cutter has every part the definition records.
  exact (a_resolved_cutter_is_the_recorded_one cs r c h).1

/-- A name the node has no cutter under is refused, not cut with another. -/
theorem a_name_the_node_lacks_is_refused (cs : Cutters) (r : Recorded)
    (h : ∀ c ∈ cs, c.name ≠ r.name) :
    resolve cs r = .error (.unknown (refusal cs r.name)) := by
  -- The node keeps no cutter under the recorded name,
  have hnamed : named cs r.name = [] := named_empty cs r.name h
  -- so the definition is refused as lacking that name.
  exact resolve_when_none cs r hnamed

/-- A node that holds the recorded name only at another version refuses the
definition with that version mismatch, never cutting with the version it has. -/
theorem a_version_mismatch_never_resolves (cs : Cutters) (r : Recorded)
    (first : Cutter) (rest : Cutters)
    (hnamed : named cs r.name = first :: rest)
    (hversion : ∀ c ∈ first :: rest, c.version ≠ r.version) :
    resolve cs r = .error (.version r.version first.version) := by
  -- The node keeps cutters under the recorded name,
  rw [resolve_when_some cs r first rest hnamed]
  -- none of which is at the recorded version,
  have hnone : (first :: rest).find? (fun c => decide (c.version = r.version)) = none := by
    apply find?_none_of
    intro c hc
    exact decide_eq_false_iff_not.mpr (hversion c hc)
  -- so the definition is refused with the version the node holds.
  exact pick_when_none first (first :: rest) r hnone

/-- A node that holds the recorded name and version only with another module
hash refuses the definition with that hash mismatch, never cutting with module
bytes the definition does not record. -/
theorem a_hash_mismatch_never_resolves (cs : Cutters) (r : Recorded)
    (first : Cutter) (rest : Cutters) (c : Cutter)
    (hnamed : named cs r.name = first :: rest)
    (hfind : (first :: rest).find? (fun x => decide (x.version = r.version)) = some c)
    (hhash : c.hash ≠ r.hash) :
    resolve cs r = .error (.hash r.hash c.hash) := by
  -- The node holds the recorded name,
  rw [resolve_when_some cs r first rest hnamed]
  -- and finds the cutter at the recorded version,
  -- but its module hash is not the one recorded, so the definition is refused.
  exact pick_when_other_hash first (first :: rest) r c hfind hhash

/-- Registering another cutter — under another name or at another version —
never changes what a definition that resolved still resolves to. -/
theorem another_registration_changes_nothing (cs : Cutters) (r : Recorded)
    (c m : Cutter) (h : resolve cs r = .ok c)
    (hother : m.name ≠ r.name ∨ m.version ≠ r.version) :
    resolve (cs ++ [m]) r = .ok c := by
  -- The node resolved the definition, so it keeps cutters under that name.
  cases hn : named cs r.name with
  | nil =>
    rw [resolve_when_none cs r hn] at h
    simp at h
  | cons first rest =>
    rw [resolve_when_some cs r first rest hn] at h
    by_cases hname : m.name = r.name
    · -- The new cutter has the recorded name, so by the assumption it has another version.
      have hver : m.version ≠ r.version := by
        rcases hother with h' | h'
        · exact absurd hname h'
        · exact h'
      -- The new cutter is kept at the end of the cutters kept under the name,
      have hsame : named (cs ++ [m]) r.name = first :: (rest ++ [m]) := by
        rw [named_same cs r.name m hname, hn]
        rfl
      rw [resolve_when_some (cs ++ [m]) r first (rest ++ [m]) hsame]
      -- and is never found at the recorded version, so the lookup is unchanged.
      have hfind : (first :: (rest ++ [m])).find? (fun x => decide (x.version = r.version))
          = (first :: rest).find? (fun x => decide (x.version = r.version)) := by
        rw [← List.cons_append]
        exact find?_snoc_false (first :: rest) m _ (decide_eq_false_iff_not.mpr hver)
      cases hf : (first :: rest).find? (fun x => decide (x.version = r.version)) with
      | none =>
        rw [pick_when_none first (first :: rest) r hf] at h
        simp at h
      | some chosen =>
        by_cases hhash : chosen.hash = r.hash
        · rw [pick_when_hash first (first :: rest) r chosen hf hhash] at h
          rw [pick_when_hash first (first :: (rest ++ [m])) r chosen (by rw [hfind]; exact hf) hhash]
          exact h
        · rw [pick_when_other_hash first (first :: rest) r chosen hf hhash] at h
          simp at h
    · -- The new cutter has another name, so the cutters kept under this name are unchanged.
      have hsame : named (cs ++ [m]) r.name = first :: rest := by
        rw [named_other cs r.name m hname, hn]
      rw [resolve_when_some (cs ++ [m]) r first rest hsame]
      exact h

/-- The refusal names every cutter the node has, so a reader can register the
one it lacks. -/
theorem refusal_names_every_cutter (cs : Cutters) (n : Nat) :
    (refusal cs n).provided = cs.map Cutter.name := by
  -- It writes the node's names as they are.
  rfl

end ChunkSplit.Registry
