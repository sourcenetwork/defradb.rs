---- MODULE PeerKeyFileUpgrade ----
\* The story, in plain words.
\*
\* A hub or a node keeps its peer key in a file: two seeds, which together
\* name it to its peers. The file may be missing, or hold only the first seed
\* because an older build wrote it. The start that finds it so makes what is
\* missing and puts the finished pair at the file's name in one rename.
\*
\* Several starts can do that at once: an operator starts a hub twice, or a
\* supervisor restarts it while the old one is still coming up. Each reads the
\* unfinished file and would make a pair of its own. The starts therefore take
\* a lock beside the file, one after another, and read the file again once
\* they hold it: the first finishes the pair, the others find it.
\*
\* What must never happen: a start runs with a pair the file does not hold.
\* Its peers would know it by an identity that is gone at its next restart -
\* INV_RunsWithTheStoredPair.
\*
\* Each guard has a RED configuration that removes it:
\*   * TakeLock: a start waits for the lock before it finishes the pair
\*     (Red_NoLock);
\*   * ReadUnderLock: a start that holds the lock reads the file again rather
\*     than trusting its first read (Red_NoSecondRead).
\*
\* Rust: crates/database/pinc/src/seed.rs load_or_generate_file, read_key_file,
\* lock_beside, write_key_file. A rename is one step here because write_key_file
\* renames a finished temporary file only it names.
EXTENDS Naturals

CONSTANTS
  Starts,         \* the starts racing on one file
  Unfinished,     \* stands for a missing file or one holding only the first seed
  Nobody,         \* stands for "no start holds the lock"
  TakeLock,       \* TRUE: a start takes the lock before it finishes the pair
  ReadUnderLock   \* TRUE: a start reads the file again once it holds the lock

VARIABLES
  file,   \* Unfinished, or the start whose pair the file holds
  lock,   \* the start that holds the lock, or Nobody
  step,   \* where each start is
  pair    \* the pair each start runs with, named by the start that made it

vars == <<file, lock, step, pair>>

\* Every variable has the kind of value it should.
TypeOK ==
  /\ file \in Starts \cup {Unfinished}
  /\ lock \in Starts \cup {Nobody}
  /\ step \in [Starts -> {"read", "lock", "reread", "write", "run"}]
  /\ pair \in [Starts -> Starts \cup {Unfinished}]

\* The file is unfinished, the lock free, and every start is about to read.
Init ==
  /\ file = Unfinished
  /\ lock = Nobody
  /\ step = [s \in Starts |-> "read"]
  /\ pair = [s \in Starts |-> Unfinished]

\* A start that found the finished pair runs with it.
RunWithFile(s) ==
  /\ step' = [step EXCEPT ![s] = "run"]
  /\ pair' = [pair EXCEPT ![s] = file]

\* The first read: a finished pair is used at once, without the lock.
Read(s) ==
  /\ step[s] = "read"
  /\ IF file # Unfinished
     THEN RunWithFile(s)
     ELSE /\ step' = [step EXCEPT ![s] = IF TakeLock THEN "lock" ELSE "write"]
          /\ UNCHANGED pair
  /\ UNCHANGED <<file, lock>>

\* The start takes the lock once nobody holds it.
Lock(s) ==
  /\ step[s] = "lock"
  /\ lock = Nobody
  /\ lock' = s
  /\ step' = [step EXCEPT ![s] = IF ReadUnderLock THEN "reread" ELSE "write"]
  /\ UNCHANGED <<file, pair>>

\* The read under the lock: a pair another start finished meanwhile is used,
\* and the lock let go.
Reread(s) ==
  /\ step[s] = "reread"
  /\ IF file # Unfinished
     THEN /\ RunWithFile(s)
          /\ lock' = Nobody
     ELSE /\ step' = [step EXCEPT ![s] = "write"]
          /\ UNCHANGED <<pair, lock>>
  /\ UNCHANGED file

\* The start puts its own pair in the file, runs with it and lets go of the
\* lock if it held it.
Write(s) ==
  /\ step[s] = "write"
  /\ file' = s
  /\ pair' = [pair EXCEPT ![s] = s]
  /\ step' = [step EXCEPT ![s] = "run"]
  /\ lock' = IF lock = s THEN Nobody ELSE lock

\* A start stops before it runs (a crash, a kill); the system frees its lock.
\* It begins again from the first read.
Crash(s) ==
  /\ step[s] \in {"lock", "reread", "write"}
  /\ step' = [step EXCEPT ![s] = "read"]
  /\ lock' = IF lock = s THEN Nobody ELSE lock
  /\ UNCHANGED <<file, pair>>

Next ==
  \E s \in Starts :
    \/ Read(s)
    \/ Lock(s)
    \/ Reread(s)
    \/ Write(s)
    \/ Crash(s)

Spec == Init /\ [][Next]_vars

\* ---- what must hold in every state ----

\* Every running start runs with the pair the file holds.
INV_RunsWithTheStoredPair ==
  \A s \in Starts : step[s] = "run" => pair[s] = file
====
