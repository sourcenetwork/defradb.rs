/-!
# PeerKeyLoad: a start key is used as given and leaves the store untouched

The story, in plain words. A node's store remembers two things about its peer
key: a plaintext key it made itself, and the identity of a keyring key it was
told to use. Each start loads the key one of three ways: plain (the store's
own key, made on the first start), from a keyring (checked against the store,
whose identity is then recorded), or from a start key the caller hands in for
that one start, as Go's `P2PPrivateKey` is.

What must never happen: a start key is refused, or changes what the store
remembers. Either would make a per-start option leave its mark on every later
start.

This file proves, for one start at a time, that loading with a start key
answers that key (`start_key_is_used`) and hands the store back unchanged
(`start_key_leaves_store`), so a plain start after it loads exactly what it
would have loaded without it (`plain_after_start_key`). A keyring key has two
halves, an Ed25519 key and an ML-DSA-65 seed; after a keyring start the store
records both, so a keyring that lost the seed is refused
(`lost_seed_is_refused`) and one that starts again starts the same pair
(`keyring_restart_keeps_the_pair`). The sequence of starts is the TLA+ model
`proofs/tla/PeerKeyLoad.tla`.

Rust anchors: `crates/entry-points/defra-node/src/peer_key.rs` `load_with_keyring`,
`load_or_create`, `StartPeerKey`.
-/

namespace PeerKeyLoad

-- What the store remembers about the peer key. Keys are named by numbers.
structure Store where
  -- The plaintext key the store made, or none.
  plain : Option Nat
  -- The Ed25519 half of the keyring identity the store records, or none.
  pinned : Option Nat
  -- Its ML-DSA-65 half, or none when an older build recorded the identity.
  pinnedSeed : Option Nat
  deriving DecidableEq

-- How one start finds its key.
inductive Source where
  -- No key option: the store's own key.
  | plain
  -- A keyring holding this Ed25519 key and, unless it was lost, this
  -- ML-DSA-65 seed.
  | keyring (key : Nat) (seed : Option Nat)
  -- A key the caller hands in for this start only.
  | startKey (key : Nat)

-- Why a start is refused.
inductive Refusal where
  -- A keyring identity is recorded, so a keyring is required (`PeerKeyringRequired`).
  | keyringRequired
  -- The store holds a plaintext key a keyring cannot take over (`PlaintextPeerKey`).
  | plaintextKey
  -- The keyring holds another key than the one recorded (`KeyringIdentityMismatch`).
  | identityMismatch
  -- The keyring lost a half the store records (`KeyringKeyMissing`).
  | keyMissing

-- The key one start uses: one key, or the two halves of a keyring key.
inductive Used where
  -- A plaintext key or a start key.
  | whole (key : Nat)
  -- A keyring's Ed25519 key and ML-DSA-65 seed.
  | pair (key seed : Nat)

-- One start: the key it uses and the store after it, or why it is refused.
-- `fresh` is the key a plain start makes when the store has none, and the
-- seed a keyring start makes when the keyring never had one.
def load (store : Store) (fresh : Nat) : Source → Except Refusal (Used × Store)
  -- A plain start: refused when a keyring identity is recorded, otherwise
  -- the store's key, made from `fresh` on the first start.
  | .plain =>
    if store.pinned.isSome then .error .keyringRequired
    else
      match store.plain with
      | some key => .ok (.whole key, store)
      | none => .ok (.whole fresh, { store with plain := some fresh })
  -- A keyring start: refused over a plaintext key or another recorded
  -- identity, otherwise the keyring's pair, both halves recorded.
  | .keyring key seed =>
    if store.plain.isSome then .error .plaintextKey
    else if store.pinned.isSome ∧ store.pinned ≠ some key then .error .identityMismatch
    else
      match seed, store.pinnedSeed with
      -- The store records a seed the keyring no longer holds.
      | none, some _ => .error .keyMissing
      -- Neither has one: make it once.
      | none, none =>
        .ok (.pair key fresh, { store with pinned := some key, pinnedSeed := some fresh })
      -- The keyring's seed must be the one recorded.
      | some held, some recorded =>
        if held = recorded then .ok (.pair key held, { store with pinned := some key })
        else .error .identityMismatch
      -- An older build recorded no seed: record the keyring's.
      | some held, none =>
        .ok (.pair key held, { store with pinned := some key, pinnedSeed := some held })
  -- A start key: used as given, the store untouched.
  | .startKey key => .ok (.whole key, store)

-- A start with a start key always starts, with that key.
theorem start_key_is_used (store : Store) (fresh key : Nat) :
    (load store fresh (.startKey key)).map Prod.fst = .ok (.whole key) := by
  -- The start key branch answers the key at once.
  rfl

-- A start with a start key hands the store back exactly as it found it.
theorem start_key_leaves_store (store : Store) (fresh key : Nat) :
    (load store fresh (.startKey key)).map Prod.snd = .ok store := by
  -- The start key branch returns the store it was given.
  rfl

-- A plain start after a start key loads exactly what it would have loaded
-- had the start key never been used: the start key changed nothing it reads.
theorem plain_after_start_key (store : Store) (fresh fresh' key : Nat) :
    (do
      let (_, after) ← load store fresh' (.startKey key)
      load after fresh .plain) = load store fresh .plain := by
  -- The start key answers the same store, so the plain start reads the same.
  rfl

-- Once a seed is recorded, a keyring without one never starts.
theorem lost_seed_is_refused (store : Store) (fresh key recorded : Nat)
    (hasSeed : store.pinnedSeed = some recorded) :
    ∃ refusal, load store fresh (.keyring key none) = .error refusal := by
  -- Each of the three checks refuses with its own reason.
  simp only [load, hasSeed]
  -- The plaintext check, then the Ed25519 check, then the missing seed.
  split
  · exact ⟨_, rfl⟩
  · split <;> exact ⟨_, rfl⟩

-- A keyring start that succeeds records both halves of the pair it uses.
theorem keyring_start_records_the_pair (store after : Store) (fresh key : Nat)
    (seed : Option Nat) (used : Used)
    (first : load store fresh (.keyring key seed) = .ok (used, after)) :
    ∃ half, used = .pair key half ∧ after.pinned = some key
      ∧ after.pinnedSeed = some half := by
  -- Go through every branch: a refusing one contradicts success, and each of
  -- the others names the seed it records.
  simp only [load] at first
  repeat' split at first
  all_goals simp_all
  all_goals (obtain ⟨rfl, rfl⟩ := first; simp_all)

-- A keyring start against a recorded pair that succeeds uses that pair.
theorem recorded_pair_is_used (store after : Store) (fresh key key' half : Nat)
    (seed : Option Nat) (used : Used)
    (hasKey : store.pinned = some key) (hasSeed : store.pinnedSeed = some half)
    (start : load store fresh (.keyring key' seed) = .ok (used, after)) :
    used = .pair key half := by
  -- Only the branch where both halves equal the recorded ones succeeds.
  simp only [load, hasKey, hasSeed] at start
  repeat' split at start
  all_goals simp_all

-- After a keyring start, a later keyring start that succeeds, whatever the
-- keyring holds by then, uses the same pair.
theorem keyring_restart_keeps_the_pair (store after final : Store)
    (fresh fresh' key key' : Nat) (seed seed' : Option Nat) (used used' : Used)
    (first : load store fresh (.keyring key seed) = .ok (used, after))
    (again : load after fresh' (.keyring key' seed') = .ok (used', final)) :
    used' = used := by
  -- The first start records its pair, and the second can only use that one.
  obtain ⟨half, isPair, hasKey, hasSeed⟩ :=
    keyring_start_records_the_pair store after fresh key seed used first
  rw [isPair]
  exact recorded_pair_is_used after final fresh' key key' half seed' used' hasKey hasSeed again

end PeerKeyLoad
