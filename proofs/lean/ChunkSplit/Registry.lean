import Std

/-!
# ChunkSplit.Registry: a node cuts with the cutters it is built with

The story, in plain words.

* Who acts: a `@chunk` field's definition names a cutter, say `words`, and the
  node that cuts the field asks its own cutters for that name.
* What can happen: the node was built with a cutter under that name, and cuts
  the text with it. Or it was built without it, and refuses.
* What must never happen: a node cutting a field with a cutter the definition
  did not name — cutting with `text` because `words` is missing — since two
  nodes would then hold "the same" collection and cut the same text into
  different chunks. Nor a refusal that leaves out the cutters the node does
  have, which leaves the reader nothing to do about it. Nor a node built with
  one name held by two cutters, since only one of them could ever be the
  cutter a definition naming it cuts with.

This is what makes the interface extensible: a cutter has a name and a version,
a node is its text cutter followed by the cutters it was registered with, and
the cutter kept under a name is the one a definition naming it cuts with. So a
provider outside the node adds a cutter by registering it, with no change to the
node.

The cutting itself, and what a cutter's version rules, are modeled in
`ChunkSplit.Split`, `Covers`, `Bounded` and `Local`.

Rust anchors:
* `crates/building-blocks/chunk-split/src/split/cutter.rs` `Cutter` (name,
  version, cut), `TEXT_CUTTER`, `UnknownCutter`. Modeled by `Cutter` and
  `Unknown`.
* `crates/building-blocks/chunk-split/src/split/registry.rs` `Registration::new`,
  `Cutters::new`, `Cutters::cutter`, `Cutters::provided`,
  `Cutters::register_module`, `Cutters::ensure_module_name`. Modeled by `build`,
  `resolve` and `refusal`; a module registration under a built-in name is refused
  like a static one. `Cutters::new` refuses a name registered twice
  (`RegistryError::Duplicate`) and a cutter reporting a name it did not register
  under (`RegistryError::NameMismatch`). Modeled by `Registrable` and the three
  theorems under it: a build of registrations that hold one name once, and never
  the text one, holds every name once.
* `crates/entry-points/defra-node/src/node_builder.rs` `NodeBuilder::with_cutter`:
  a provider's registration, and no node change. Modeled by `build` too.

Verify: `cd proofs/lean && lake build ChunkSplit`
-/

namespace ChunkSplit.Registry

-- A way of cutting a `@chunk` field's text. Its name is modeled by a number.
structure Cutter where
  -- The cutter's name, as a field definition writes it.
  name : Nat
  -- The version of the cutter's rules. Required: there is no unversioned cutter.
  version : Nat
  -- Two cutters can be compared for equality.
  deriving DecidableEq, Repr

-- The name a definition writes for the built-in text cutter.
def textName : Nat := 0

-- The text cutter, which every node has and which cuts as the text was cut
-- before cutters were named.
def textCutter : Cutter :=
  -- Its name is `text`, and its version is the definition's splitter version.
  ⟨textName, 1⟩

-- One node's cutters, in the order it holds them.
abbrev Cutters := List Cutter

-- What a node is built with: the text cutter, then what a provider registered.
def build (regs : Cutters) : Cutters :=
  -- A registration is the whole of adding a cutter.
  textCutter :: regs

-- The cutter kept under `name`.
def resolve : Cutters → Nat → Option Cutter
  -- This node has no cutter.
  | [], _ => none
  -- This one is kept under `name`, or the ones after it are.
  | c :: cs, n => if c.name = n then some c else resolve cs n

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

/-- The text cutter is the default: a definition that names it cuts with it,
whatever else the node was built with. -/
theorem text_stays_the_default (regs : Cutters) :
    resolve (build regs) textName = some textCutter := by
  -- The text cutter is the first the node holds, and `textName` is its name.
  simp [build, resolve, textCutter, textName]

/-- A cutter registered under another name than the text one is the cutter kept
under that name: a provider outside the node adds one with no node change. -/
theorem registration_is_the_cutter (c : Cutter) (regs : Cutters)
    (hname : c.name ≠ textName) :
    resolve (build (c :: regs)) c.name = some c := by
  -- The text cutter comes first, and is named otherwise,
  have h : textCutter.name ≠ c.name := by
    simp only [textCutter, textName] at hname ⊢
    exact Ne.symm hname
  -- so the registration is the cutter kept under its name.
  simp [build, resolve, h]

/-- The registrations a build accepts: one cutter per name, and none of them
under the text cutter's own name, which the node adds itself. -/
def Registrable (regs : Cutters) : Prop :=
  -- The names are one per cutter,
  (regs.map Cutter.name).Nodup ∧
  -- and none is the text cutter's, which every node has already.
  ∀ c ∈ regs, c.name ≠ textName

/-- A build of registrations a node accepts holds every name once, so no name
is held by two cutters and `resolve` answers with the one the definition means. -/
theorem build_names_are_nodup (regs : Cutters) (h : Registrable regs) :
    ((build regs).map Cutter.name).Nodup := by
  -- The registered names are one per cutter, and none is the text one,
  obtain ⟨hnodup, htext⟩ := h
  -- so the text cutter's name is not among them,
  simp only [build, List.map_cons, textCutter]
  refine List.nodup_cons.mpr ⟨?_, hnodup⟩
  intro hmem
  obtain ⟨c, hc, hname⟩ := List.mem_map.mp hmem
  -- which the registration of `c` says it is not.
  exact htext c hc hname

/-- Two registrations under one name are refused: a node built with them would
hold a name twice, and only one of the two could be the cutter a definition
naming it cuts with. -/
theorem a_repeated_name_fails_the_build (c d : Cutter) (regs : Cutters)
    (h : c.name = d.name) : ¬ Registrable (c :: d :: regs) := by
  -- A name held twice is not one per cutter.
  rintro ⟨hnodup, _⟩
  rw [List.map_cons, List.map_cons, List.nodup_cons] at hnodup
  -- The second registration's name
  have hmem : c.name ∈ (d :: regs).map Cutter.name := by
    rw [h]
    exact List.mem_cons_self ..
  -- is the first one's, so the first is not alone under it.
  exact hnodup.1 hmem

/-- A registration under the text cutter's own name is refused: the node adds
that cutter itself, so the name would be held by two cutters. -/
theorem a_text_name_registration_fails_the_build (c : Cutter) (regs : Cutters)
    (h : c.name = textName) : ¬ Registrable (c :: regs) := by
  -- The text cutter is added by the node, so nothing may claim its name.
  rintro ⟨_, htext⟩
  exact htext c (List.mem_cons_self ..) h

/-- A definition cuts with the cutter it names, never with another one. -/
theorem cuts_with_the_named_cutter (cs : Cutters) (n : Nat) (c : Cutter)
    (h : resolve cs n = some c) : c.name = n := by
  -- Go through the node's cutters.
  induction cs with
  | nil => simp [resolve] at h
  | cons d ds ih =>
    -- This one is kept under `n`, so it is the cutter,
    unfold resolve at h
    by_cases hd : d.name = n
    · rw [if_pos hd] at h
      injection h with hc
      rw [← hc]
      exact hd
    -- or a later one is.
    · rw [if_neg hd] at h
      exact ih h

/-- A name the node has no cutter under is refused, not cut with another. -/
theorem a_name_the_node_lacks_is_refused (cs : Cutters) (n : Nat)
    (h : ∀ c ∈ cs, c.name ≠ n) : resolve cs n = none := by
  -- Go through the node's cutters.
  induction cs with
  | nil => rfl
  | cons d ds ih =>
    -- This one is named otherwise,
    unfold resolve
    rw [if_neg (h d (List.mem_cons_self ..))]
    -- and so is every one after it.
    exact ih (fun c hc => h c (List.mem_cons_of_mem d hc))

/-- The refusal names every cutter the node has, so a reader can register the
one it lacks. -/
theorem refusal_names_every_cutter (cs : Cutters) (n : Nat) :
    (refusal cs n).provided = cs.map Cutter.name := by
  -- It writes the node's names as they are.
  rfl

end ChunkSplit.Registry
