---- MODULE YubiKeyClaim ----
\* Two processes can race to create a lock for one card. A stranger may
\* already own the path. Only an ordinary file controlled by the service or
\* root may reach locking. An existing file must keep its original mode.
\* Rust: crates/foundation/keyring/src/yubikey/claim.rs open_claim on Unix.
CONSTANTS NoFollow, Nonblocking, Validate, PreserveMode  \* Safeguards on open.
VARIABLES entry, handle, stage, changed  \* Path, opened object, action and permission change.
vars == <<entry, handle, stage, changed>>  \* One snapshot.
Objects == {"claim", "foreign", "fifo", "link", "hardlink"}  \* Possible pre-existing paths.
Init == /\ entry = "missing" /\ handle = "none"  \* No claim yet.
        /\ stage = "create" /\ changed = FALSE  \* No mode changes yet.
Race == /\ stage = "create" /\ entry = "missing"  \* Another account gets there first.
        /\ entry' \in Objects  \* It installs the entry.
        /\ UNCHANGED <<handle, stage, changed>>  \* No file is open yet.
Create == /\ stage = "create"  \* Exclusive creation never follows an existing path.
          /\ entry' = IF entry = "missing" THEN "claim" ELSE entry  \* One winner.
          /\ handle' = IF entry = "missing" THEN "claim" ELSE handle  \* Losing yields no handle.
          /\ stage' = IF entry = "missing" THEN "created" ELSE "open"  \* Reopen existing files.
          /\ UNCHANGED changed  \* Creation leaves existing files alone.
Open == /\ stage = "open"  \* The name is resolved again by the kernel.
        /\ handle' = IF entry = "link" THEN "claim" ELSE entry  \* A followed link can target a trusted file.
        /\ stage' = CASE entry = "link" /\ NoFollow -> "refused"  \* Reject links at open.
                      [] entry = "fifo" /\ ~Nonblocking -> "blocked"  \* Waiting on a writer precedes the deadline.
                      [] OTHER -> "check"  \* Inspect the open descriptor.
        /\ UNCHANGED <<entry, changed>>  \* No chmod at open.
Check == /\ stage \in {"check", "created"}  \* Admission depends on the descriptor.
         /\ stage' = IF Validate /\ handle # "claim" THEN "refused" ELSE "lock"  \* Only a trusted single-link file.
         /\ changed' = (stage = "check" /\ ~PreserveMode)  \* A chmod here would also affect an existing object.
         /\ UNCHANGED <<entry, handle>>  \* Inspection cannot redirect the handle.
Next == Race \/ Create \/ Open \/ Check  \* One operation at a time.
\* A symlink must never supply the claim.
NoRedirect == stage = "lock" => entry # "link"
\* Opening a FIFO must not wait for a writer.
NoBlockedOpen == stage # "blocked"
\* An untrusted handle must never be locked.
TrustedFile == stage = "lock" => handle = "claim"
\* The opener cannot broaden existing permissions.
ModeUnchanged == ~changed
====
