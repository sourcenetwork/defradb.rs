/-!
A user starting or setting up a node can race another config writer.
The CLI must never replace the other settings, show a partial file, leave
temporary files, hide a failed write or skip an uncontested installation.

Rust: crates/entry-points/cli/src/config/mod.rs
`Config::create_if_missing`, `install_defaults`
-/
namespace CliDefaultInstall -- A user starting or setting up a node can race another config writer.

def install (current staged : Option Nat) := current.or staged -- An existing file wins; an incomplete write has no publishable contents.

-- A competing installer can win while the first writer stages its defaults.
theorem competing (contents : Nat) (prepared : Option Nat) : -- Whatever the first writer managed to stage,
    install (some contents) prepared = some contents := rfl -- preserve the intervening settings.

-- Failed staging with an absent destination must leave it absent.
theorem failure : install none none = none := rfl -- Never expose the prefix of a file.

-- With no competitor, the complete default file becomes visible.
theorem complete (defaults : Nat) : install none (some defaults) = some defaults := rfl -- Publish the finished bytes.

end CliDefaultInstall -- Only complete defaults reach an absent configuration path.
