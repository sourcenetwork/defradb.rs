/-!
A user names a workspace and a datastore or file keyring inside or outside it.
The loader and the command both handle relative paths. They must agree on the
same destination even before any directory exists. We model path components,
not filesystem aliases or symlink traversal.
Rust: crates/entry-points/cli/src/config/mod.rs Config::resolve_rootdir,
resolve_paths, data_path and keyring_path, used by commands/mod.rs open_keyring
and commands/start/node.rs when opening the datastore.
-/
namespace CliRootdir -- Keep this path model separate from other proofs.

-- A path has a starting point and an ordered list of directory names.
inductive Path where
  | relative (names : List String) -- Start at a supplied directory.
  | absolute (names : List String) -- Start at the filesystem root.
  deriving DecidableEq -- We can compare concrete examples.

open Path -- Use the two starting points by their short names.

-- Joining a path onto a base leaves absolute names alone.
def join (base : Path) : Path → Path
  | absolute names => absolute names -- No prefix is needed.
  | relative names => match base with -- Preserve the base's starting point.
    | absolute dirs => absolute (dirs ++ names) -- The result is absolute.
    | relative dirs => relative (dirs ++ names) -- A relative base stays relative.

-- Config::resolve_paths leaves the empty setting for the getter to handle.
def prepare (root : Path) : Path → Path
  | relative [] => relative [] -- Nothing was written in the setting.
  | path => join root path -- Otherwise prepare the path for the command.

-- When a root cannot fit a string, the getter must join the original child instead.
def consume (root child : Path) (fits : Bool) :=
  join root (if fits then prepare root child else child) -- Never substitute a different name.

-- An absolute base makes the two steps equivalent to joining just once.
theorem once (base : List String) (child : Path) (fits : Bool) :
    consume (absolute base) child fits = join (absolute base) child := by
  cases fits with -- Can this root be saved as text without replacing bytes?
  | false => rfl -- The getter handles the original child directly.
  | true => cases child with -- Check both kinds of prepared paths.
    | absolute => rfl -- Both steps preserve this name.
    | relative names => cases names <;> rfl -- Empty or not, only one step prefixes it.

-- A relative root and its absolute spelling give the same location for every child.
theorem same_destination (cwd root : List String) (child : Path) (fits : Bool) :
    consume (join (absolute cwd) (relative root)) child fits = -- A relative flag or environment.
      join (absolute (cwd ++ root)) child := -- The independent, single-join destination.
  once (cwd ++ root) child fits -- Anchoring the root gives exactly this absolute base.

-- An absolute child is independent of the root, even if that root is relative.
theorem external_unchanged (root : Path) (names : List String) (fits : Bool) :
    consume root (absolute names) fits = absolute names := by
  cases fits <;> rfl -- Neither step adds a prefix in either representation.

-- Without anchoring, even the default file keyring would land in a different directory.
example : join (absolute ["cwd"]) (consume (relative ["workspace"]) (relative ["keys"]) true) ≠
    absolute ["cwd", "workspace", "keys"] := by decide -- The old path repeats workspace.

#print axioms same_destination -- Check the main result's dependencies.
#print axioms external_unchanged -- Check the independent absolute-path result too.
end CliRootdir -- End of the CLI path model.
