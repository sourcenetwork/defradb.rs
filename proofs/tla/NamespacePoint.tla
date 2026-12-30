-------------------------- MODULE NamespacePoint ----------------------------
\* A caller reads or writes a logical key through a namespace. No point request
\* must ever access the bare prefix. An empty scan must never be refused as a point.
\* Rust: crates/engine/storage/src/namespace.rs Namespace::point_key, Namespace::scope
CONSTANT Fault                                                 \* Choose an unchecked route.
VARIABLES phase, path, action, key, seeded, sentinel, target, error \* Inputs, physical target and sentinel existence.
vars == <<phase,path,action,key,seeded,sentinel,target,error>>   \* Entire state.
Init == /\ phase = "encode" /\ path \in {"txn", "retry", "scoped"} \* Direct, retry and scoped paths.
        /\ action \in {"read", "set", "delete", "merge", "scan"} \* Logical operations.
        /\ key \in {"empty", "key"} /\ seeded \in BOOLEAN       \* Sentinel may already exist.
        /\ sentinel = seeded /\ target = "none" /\ error = FALSE \* No request has reached the store.
Encode == /\ phase = "encode" /\ phase' = "send"                \* Validate the unprefixed key.
          /\ error' = (key = "empty" /\ Fault # path /\ (action # "scan" \/ Fault = "bounds")) \* Bounds legitimately use the prefix.
          /\ target' = IF error' THEN "none" ELSE IF key = "empty" THEN "prefix" ELSE "prefix-key" \* No physical call on error.
          /\ UNCHANGED <<path,action,key,seeded,sentinel>>      \* No side effects yet.
Send == /\ phase = "send" /\ phase' = "done"                   \* Apply at most one point operation.
        /\ sentinel' = IF target = "prefix" /\ action \in {"set","delete","merge"} THEN action # "delete" ELSE sentinel \* Only a bare point could change the sentinel.
        /\ UNCHANGED <<path,action,key,seeded,target,error>>    \* Preserve the observed result.
Next == Encode \/ Send                                         \* Stop after dispatch.
\* Point calls must never touch the sentinel; an empty range still covers the namespace.
INV_Point == phase = "done" =>                                \* Check every interface and both initial rows.
    /\ sentinel = seeded                                       \* Nothing created or deleted at the prefix.
    /\ error = (action # "scan" /\ key = "empty")             \* EmptyKey is a logical error.
    /\ (target = "none") = error                              \* No work on rejection.
    /\ (target = "prefix") = (action = "scan" /\ key = "empty") \* Preserve range semantics.
Spec == Init /\ [][Next]_vars                                  \* Permit delayed operations.
=============================================================================
