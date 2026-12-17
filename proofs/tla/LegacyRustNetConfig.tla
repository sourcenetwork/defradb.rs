---- MODULE LegacyRustNetConfig ----
\* An operator starts the node with a saved config. The CLI first removes
\* retired settings, rejects a legacy access restriction it cannot migrate,
\* and migrates a usable one; then it parses strictly. An old default must not
\* prevent startup. Unknown keys must still prevent startup, and a rejected
\* restriction stops normalization before the parser sees anything.
\* Rust owners: config/mod.rs Config::load_from_file, removed_keys.rs apply,
\* and sections.rs NetConfig, under crates/entry-points/cli/src/.
\* Select which loader rule to break, or "None" for the real rules.
CONSTANT Bug
\* The saved key category, the normalized key, and the loader's phase.
VARIABLES saved, remaining, phase
\* Invalid/conflicting restrictions differ from valid migratable restrictions.
Init ==
    \* Try every kind of saved setting, including one that must be migrated.
    /\ saved \in {"retired", "empty allowlist", "restricted", "migratable", "unknown", "current"}
    \* Before normalization the key has its old spelling.
    /\ remaining = saved
    \* Start just after reading the file.
    /\ phase = "read"
\* Normalize old keys before the strict parser sees them.
Normalize ==
    \* Apply normalization exactly once after reading the file.
    /\ phase = "read"
    \* Ignore retired defaults and carry a usable restriction into the current
    \* allowlist instead of dropping it. `apply` refuses an invalid
    \* restriction itself, so normalization rejects it, not the parser.
    /\ remaining' = IF (saved \in {"retired", "empty allowlist"} /\ Bug # "Skip")
                       \/ (saved = "restricted" /\ Bug = "DropRestriction")
                       \/ (saved = "migratable" /\ Bug = "DropMigration")
                    THEN "absent"
                    ELSE IF saved = "migratable" THEN "current restriction" ELSE saved
    \* An invalid restriction ends the load here; the rest is normalized.
    /\ phase' = IF remaining' = "restricted" THEN "rejected" ELSE "normalized"
    \* Keep the saved input for the invariants.
    /\ UNCHANGED saved
\* Parsing early wrongly rejects retired keys; accepting unknowns hides typos.
Parse ==
    \* Normal parsing waits for normalization; ParseFirst removes that rule.
    /\ phase = "normalized" \/ (phase = "read" /\ Bug = "ParseFirst")
    \* Only current settings and removed slots are accepted by strict parsing.
    /\ phase' = IF remaining \in {"current", "current restriction", "absent"}
                       \/ Bug = "AcceptUnknown"
                THEN "loaded" ELSE "rejected"
    \* Parsing leaves both saved and normalized maps unchanged.
    /\ UNCHANGED <<saved, remaining>>
\* Normalize, then parse, then leave the final state alone.
Spec == Init /\ [][Normalize \/ Parse]_<<saved, remaining, phase>>
\* Promise: compatible old files load, unknown settings and invalid
\* restrictions fail, and a migrated restriction remains under its current key.
INV_Compatibility ==
    \* Reject only inputs that really need an operator correction.
    /\ (phase = "rejected" => saved \in {"restricted", "unknown"})
    \* Never accept an invalid restriction or an unknown setting.
    /\ (phase = "loaded" => saved \notin {"restricted", "unknown"})
    \* A valid restriction stays in effect after migration.
    /\ (phase = "loaded" /\ saved = "migratable" => remaining = "current restriction")
    \* An invalid restriction is refused before strict parsing reads the map.
    /\ (saved = "restricted" /\ phase = "normalized" => FALSE)
====
