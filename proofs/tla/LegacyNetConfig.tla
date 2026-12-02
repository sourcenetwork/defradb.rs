--------------------------- MODULE LegacyNetConfig ---------------------------
\* An operator starts a node from an old file. The loader first checks the
\* legacy setting, then chooses the current setting or refuses to start.
\* Every accepted nonempty legacy list or non-null bind must stay in effect.
\* Rust owner: crates/entry-points/cli/src/config/removed_keys.rs migrate_allowlist and migrate_bind.
CONSTANT Bug
\* The input records whether the old setting is empty, usable, or invalid.
\* The new setting is absent, agrees with the old, or differs from it.
\* A null legacy bind counts as empty. An explicit null current bind
\* counts as different from a non-null legacy bind.
VARIABLES legacy, current, result
\* Start with each kind of setting and no decision yet.
Init ==
    /\ legacy \in {"empty", "valid", "invalid"}
    /\ current \in {"absent", "same", "different"}
    /\ result = "pending"
\* Decide once. An invalid setting or a conflicting current value blocks loading.
Load ==
    /\ result = "pending"
    /\ result' =
        \* An invalid legacy value needs an operator correction.
        IF legacy = "invalid" /\ Bug # "invalid" THEN "error"
        \* An empty legacy setting leaves the current setting alone.
        ELSE IF legacy = "empty" /\ Bug # "empty" THEN current
        \* A different current value could widen access or change the bind.
        ELSE IF current = "different" /\ Bug # "conflict" THEN "error"
        \* An absent or equal current value must keep the old restriction or bind.
        ELSE IF Bug = "drop" THEN current
        ELSE "same"
    \* Loading leaves the file as it was.
    /\ UNCHANGED <<legacy, current>>
\* After loading, the decision is settled.
Next == Load \/ (result # "pending" /\ UNCHANGED <<legacy, current, result>>)
\* An invalid legacy setting must stop startup.
InvalidRefused == legacy = "invalid" => result \in {"pending", "error"}
\* A conflicting current setting must stop startup.
ConflictRefused == (legacy = "valid" /\ current = "different") =>
    result \in {"pending", "error"}
\* A compatible legacy restriction or bind remains in force.
RestrictionPreserved == (legacy = "valid" /\ current # "different") =>
    result \in {"pending", "same"}
\* An empty list or unset legacy bind leaves the current setting intact.
EmptyLegacyPreservesCurrent == legacy = "empty" =>
    result \in {"pending", current}
=============================================================================
