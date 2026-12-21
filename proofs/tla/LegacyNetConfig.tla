--------------------------- MODULE LegacyNetConfig ---------------------------
\* An operator starts a node from an old file, with or without flags. The
\* loader migrates the legacy settings and keeps a failure in the file until
\* `defradb start`'s flags have been applied; the effective value is checked
\* once, on the config the flags leave. A flag that replaces a setting the
\* file would fail with starts the node anyway, while a malformed flag fails
\* it. Every accepted restriction or bind stays in effect.
\* Rust owner: crates/entry-points/cli/src/config/removed_keys.rs apply,
\* migrate_allowlist and migrate_bind, and config/mod.rs Config::validate.
CONSTANT Bug
\* The input records whether the old setting is empty, usable, or invalid.
\* The new setting is absent, agrees with the old, differs from it, or is
\* malformed. The flag names no value, a value the endpoint accepts, or one
\* it refuses. A malformed current list is refused only when no flag replaces
\* it, and then even when the old list is empty.
\* A null legacy bind counts as empty. An explicit null current bind
\* counts as different from a non-null legacy bind.
VARIABLES legacy, current, flag, result
\* Start with each kind of setting, flag and no decision yet.
Init ==
    /\ legacy \in {"empty", "valid", "invalid"}
    /\ current \in {"absent", "same", "different", "invalid"}
    /\ flag \in {"none", "valid", "invalid"}
    /\ result = "pending"
\* Decide once, after the flags: the file's value is checked only where it is
\* still the effective one.
Load ==
    /\ result = "pending"
    /\ result' =
        \* A malformed flag value is the effective value.
        IF flag = "invalid" /\ Bug # "ignoreFlag" THEN "error"
        \* A flag's value replaces the file's, unread or conflicting or not.
        ELSE IF flag = "valid" /\ Bug # "early" THEN "flag"
        \* A malformed current value needs an operator correction.
        ELSE IF current = "invalid" /\ Bug # "current" THEN "error"
        \* An invalid legacy value needs an operator correction.
        ELSE IF legacy = "invalid" /\ Bug # "invalid" THEN "error"
        \* An empty legacy setting leaves the current setting alone.
        ELSE IF legacy = "empty" /\ Bug # "empty" THEN current
        \* A different current value could widen access or change the bind.
        ELSE IF current = "different" /\ Bug # "conflict" THEN "error"
        \* An absent or equal current value must keep the old restriction or bind.
        ELSE IF Bug = "drop" THEN current
        ELSE "same"
    \* Loading leaves the file and the flags as they were.
    /\ UNCHANGED <<legacy, current, flag>>
\* After loading, the decision is settled.
Next == Load \/ (result # "pending" /\ UNCHANGED <<legacy, current, flag, result>>)
\* An invalid legacy setting must stop startup when no flag replaces it.
InvalidRefused == (legacy = "invalid" /\ flag = "none") =>
    result \in {"pending", "error"}
\* A malformed current allowlist must stop startup, including under an empty
\* legacy list, unless a flag replaces the list.
CurrentInvalidRefused == (current = "invalid" /\ flag = "none") =>
    result \in {"pending", "error"}
\* A conflicting current setting must stop startup unless a flag replaces it.
ConflictRefused == (legacy = "valid" /\ current = "different" /\ flag = "none") =>
    result \in {"pending", "error"}
\* A compatible legacy restriction or bind remains in force.
RestrictionPreserved ==
    (legacy = "valid" /\ current # "different" /\ current # "invalid" /\ flag = "none") =>
    result \in {"pending", "same"}
\* An empty list or unset legacy bind leaves the current setting intact.
EmptyLegacyPreservesCurrent == (legacy = "empty" /\ current # "invalid" /\ flag = "none") =>
    result \in {"pending", current}
\* A flag that replaces the setting is the effective value: a failure kept for
\* the file's setting does not stop the start.
FlagReplacesFileSetting == flag = "valid" => result \in {"pending", "flag"}
\* A flag value the endpoint refuses stops the start.
InvalidFlagRefused == flag = "invalid" => result \in {"pending", "error"}
=============================================================================
