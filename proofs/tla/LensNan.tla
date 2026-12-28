----------------------------- MODULE LensNan -----------------------------
\* Two machines compile a lens, then run a forward or inverse transform.
\* Neither the machine nor the export may change an arithmetic NaN's representation.
\* Rust: crates/foundation/lens/src/engine/shared.rs base_config, LensEngine::new.
\* Wasmtime honoring its compiler option is an external assumption, tested with WASM.
EXTENDS Naturals, FiniteSets
\* The mutants omit the option everywhere, or bypass the common config for inverse.
CONSTANTS Enabled, Shared
\* Each pair names one machine and one export; zero denotes canonical bits.
Calls == {0, 1} \X {"transform", "inverse"}
\* Ready calls have compiled; results are absent until a compiled call runs.
VARIABLES ready, results
\* The full state consists only of these two collections.
vars == <<ready, results>>
\* No call has compiled or produced a result initially.
Init == /\ ready = {} /\ results = {}
\* Compilation captures the common engine's configuration before execution.
Compile == \E call \in Calls: /\ call \notin ready
                               /\ ready' = ready \cup {call}
                               /\ UNCHANGED results
\* A compiled call either gets canonical bits or a machine-selected residue.
Run == \E call \in ready:
         /\ ~\E result \in results: result[1] = call
         /\ results' = results \cup {<<call,
              IF Enabled /\ (Shared \/ call[2] = "transform") THEN 0 ELSE call[1] + 1>>}
         /\ UNCHANGED ready
\* Calls may compile and finish in any order, or pause.
Next == Compile \/ Run \/ UNCHANGED vars
\* Every observed arithmetic NaN is canonical, for either machine and export.
INV_Canonical == \A result \in results: result[2] = 0
\* A call cannot produce output before its compilation completes.
INV_Compiled == \A result \in results: result[1] \in ready
\* This finite safety model allows the executor to pause between operations.
Spec == Init /\ [][Next]_vars
=============================================================================
