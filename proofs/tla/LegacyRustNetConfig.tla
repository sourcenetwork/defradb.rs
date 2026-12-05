---- MODULE LegacyRustNetConfig ----
\* An operator starts the node with a saved config. The CLI first removes
\* retired settings and then parses the remaining settings strictly.
\* An old default must not prevent startup. An unknown key or old access
\* restriction must still prevent startup until the operator fixes it.
\* Rust owners: config/mod.rs Config::load_from_file, removed_keys.rs apply,
\* and sections.rs NetConfig, under crates/entry-points/cli/src/.
\* Select which loader rule to break, or "None" for the real rules.
CONSTANT Bug
\* The saved key category, the key still on hand, and the loader's phase.
VARIABLES saved, remaining, phase
\* Cover the presence or absence of an old allowlist restriction separately.
Init ==
    \* Try each kind of entry that could appear in the saved file.
    /\ saved \in {"retired", "empty allowlist", "restricted", "unknown", "current"}
    \* Before processing, the entry is still present.
    /\ remaining = saved
    \* Start just after reading the file.
    /\ phase = "read"
\* Remove only the retired entries that the new transport can safely ignore.
Normalize ==
    \* Normalize once, after reading the file.
    /\ phase = "read"
    \* The normal rule removes known retired keys and empty allowlists.
    \* The broken rules skip removal or also drop an access restriction.
    /\ remaining' = IF (saved \in {"retired", "empty allowlist"} /\ Bug # "Skip")
                       \/ (saved = "restricted" /\ Bug = "DropRestriction")
                    THEN "absent" ELSE saved
    \* The parser can now check what remains.
    /\ phase' = "normalized"
    \* Remember what was originally in the file.
    /\ UNCHANGED saved
\* Strict parsing happens after normalization and accepts current settings.
Parse ==
    \* The broken ordering allows parsing immediately after reading the file.
    /\ phase = "normalized" \/ (phase = "read" /\ Bug = "ParseFirst")
    \* The broken parser accepts everything. The normal parser accepts
    \* an entry it knows or a slot cleared by normalization.
    /\ phase' = IF remaining \in {"current", "absent"} \/ Bug = "AcceptUnknown"
                THEN "loaded" ELSE "rejected"
    \* Parsing decides success without modifying either copy of the entry.
    /\ UNCHANGED <<saved, remaining>>
\* Each loader state either normalizes or parses, then stops.
Spec == Init /\ [][Normalize \/ Parse]_<<saved, remaining, phase>>
\* The old defaults load, and unknown keys and access restrictions fail.
INV_Compatibility ==
    \* Rejection requires a real problem in the file.
    /\ phase = "rejected" => saved \in {"restricted", "unknown"}
    \* A successful load cannot hide a problem in the file.
    /\ phase = "loaded" => saved \notin {"restricted", "unknown"}
====
