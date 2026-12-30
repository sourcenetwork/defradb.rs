/-!
An input provider can panic while sizing an already fetched answer.
The service must never strand either joined caller or a sibling key, cache
an unsized value, or discard an independent cacheable result.

Rust: crates/building-blocks/inputs/src/service.rs
`Inner::cache_answer`, `Inner::settle_all`
-/
namespace CacheSizing -- An input provider can panic while sizing an already fetched answer.

inductive Size where -- The provider may answer, decline or unwind.
  | measured (bytes : Nat) -- A cache weight is known.
  | declined -- The provider requests no caching.
  | panicked -- Sizing failed after a successful fetch.

def weight : Size → Option Nat -- Convert a provider result to a cache decision.
  | .measured bytes => some bytes -- Preserve the reported weight.
  | .declined | .panicked => none -- Neither outcome authorizes caching.

def settle (answer : Nat) (result : Size) := (answer, weight result) -- Delivery is independent of cache cost.

-- No provider decision can change the answer handed to the flight.
theorem delivered (v : Nat) (s : Size) : (settle v s).1 = v := by rfl -- Project the successful value.

-- A failed measurement must never populate the cache.
theorem not_cached (v : Nat) : (settle v .panicked).2 = none := by rfl -- The next caller fetches again.

-- A panic on the first key preserves the next key's cache decision.
theorem sibling (a b n : Nat) : -- Each answer belongs to one key.
    [settle a .panicked, settle b (.measured n)] = [(a, none), (b, some n)] := by rfl -- Keep the measured sibling.

end CacheSizing -- A failed measurement skips caching only the affected key.
