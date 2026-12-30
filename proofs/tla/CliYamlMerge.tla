--------------------------- MODULE CliYamlMerge ---------------------------
\* A user can inherit a retry schedule from a YAML mapping or override it
\* with an explicit list. Loading must never discard an inherited setting,
\* let a later merge replace an explicit key, or accept a scalar merge source.
\* Rust: crates/entry-points/cli/src/config/yaml_value/mod.rs yaml_options, parse_yaml_value
CONSTANT Fault                                                             \* Select a broken interpretation of the file.
VARIABLES phase, source, direct, before, merged, loaded                      \* Remember both the source and the native schedule.
vars == <<phase,source,direct,before,merged,loaded>>                         \* The explicit key can appear before or after the merge.
Init == /\ phase = "yaml" /\ source \in {"map","scalar","absent"}          \* Only a valid mapping can supply an inherited key.
        /\ direct \in BOOLEAN /\ before \in BOOLEAN                        \* The file may override the inherited list.
        /\ merged = "unset" /\ loaded = "unset"                            \* No defaults have been chosen yet.
Expand == /\ phase = "yaml" /\ phase' = "layout"                            \* Resolve inheritance before moving any keys.
          /\ merged' = IF source = "scalar" /\ Fault # "silent" THEN "error" \* Bad merge operands are diagnosed.
                          ELSE IF source = "map" /\ direct /\ before /\ Fault = "order" THEN "inherited" \* An earlier explicit key still wins.
                          ELSE IF direct THEN "direct" ELSE            \* Explicit values take precedence independently of order.
                                      IF source = "map" /\ Fault # "ignore" THEN "inherited" ELSE "unset" \* Expand a valid merge.
          /\ UNCHANGED <<source,direct,before,loaded>>                        \* Migration has not run yet.
Migrate == /\ phase = "layout" /\ phase' = "done"                           \* Translate the resolved key into the native setting.
           /\ loaded' = IF merged = "unset" THEN "default" ELSE merged       \* Defaults fill only absent values.
           /\ UNCHANGED <<source,direct,before,merged>>                      \* Retain the initial file for comparison.
Next == Expand \/ Migrate                                                    \* Parse first and then perform layout translation.
\* Reject malformed input and preserve direct and inherited schedules with the documented precedence.
INV_Merge == phase = "done" => loaded =                                      \* Check the effective schedule, not only the parser tree.
  (IF source = "scalar" THEN "error" ELSE IF direct THEN "direct"             \* Errors come first, then explicit values.
   ELSE IF source = "map" THEN "inherited" ELSE "default")                   \* Inherited values precede defaults.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
