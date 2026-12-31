-- The story: a node keeps the chunk cuts of parent texts it has read, so a
-- later read of the same text does not cut it again. An entry is filed under
-- a key made from the text's digest, the splitter settings and the cutter's
-- name, version and hash, and it holds the cut of exactly that text with
-- those settings and that cutter. A reader looks its text
-- up and uses what it finds, or cuts the text itself.
-- What must never happen: a reader gets a cut of some other text (another
-- transaction's edit, another version's lensed text, another head's merge),
-- or of the same text under other settings.
-- Assumption: the digest does not collide (SHA-256), stated as `key` being
-- injective on (text, settings) pairs.
-- Correspondence: crates/engine/query/src/plan/chunk_parent.rs
-- ChunkCutCache::get_or_cut, CutKey::new, text_hashes.

namespace ChunkCutCache

-- Texts, splitter settings, keys and cuts are kept abstract.
variable {Text Settings Key Cut : Type}

-- The cache is a list of filed entries, newest first (eviction only removes).
abbrev Cache (Key Cut : Type) := List (Key × Cut)

-- Look a key up: the first entry filed under it, if any.
def lookup [DecidableEq Key] (cache : Cache Key Cut) (k : Key) : Option Cut :=
  -- Find the first pair with this key and take its cut.
  (cache.find? (fun entry => entry.1 = k)).map Prod.snd

-- A cache is sound when every entry holds the cut of the text and settings
-- its key was made from.
def Sound (key : Text → Settings → Key) (cut : Text → Settings → Cut)
    (cache : Cache Key Cut) : Prop :=
  -- Each entry was filed by some read of a text with some settings.
  ∀ entry ∈ cache, ∃ t s, entry.1 = key t s ∧ entry.2 = cut t s

-- A read: answer from the cache, or cut the text.
def read [DecidableEq Key] (key : Text → Settings → Key) (cut : Text → Settings → Cut)
    (cache : Cache Key Cut) (t : Text) (s : Settings) : Cut :=
  -- A hit returns the filed cut; a miss cuts afresh.
  (lookup cache (key t s)).getD (cut t s)

-- A miss files the fresh cut under its key, in front.
def file (key : Text → Settings → Key) (cut : Text → Settings → Cut)
    (cache : Cache Key Cut) (t : Text) (s : Settings) : Cache Key Cut :=
  -- The new entry goes first; older entries stay behind it.
  (key t s, cut t s) :: cache

-- Filing a fresh cut keeps a sound cache sound.
theorem file_sound (key : Text → Settings → Key) (cut : Text → Settings → Cut)
    (cache : Cache Key Cut) (t : Text) (s : Settings)
    (h : Sound key cut cache) : Sound key cut (file key cut cache t s) := by
  -- The new entry was made from t and s; the others were sound already.
  intro entry hmem
  simp only [file, List.mem_cons] at hmem
  rcases hmem with rfl | hold
  · exact ⟨t, s, rfl, rfl⟩
  · exact h entry hold

-- Evicting any entries (keeping a sublist) keeps a sound cache sound.
theorem evict_sound (key : Text → Settings → Key) (cut : Text → Settings → Cut)
    (cache kept : Cache Key Cut) (hsub : kept.Sublist cache)
    (h : Sound key cut cache) : Sound key cut kept := by
  -- Every kept entry was an entry of the sound cache.
  intro entry hmem
  exact h entry (hsub.subset hmem)

-- A read from a sound cache returns exactly the cut of the text it read.
theorem read_is_cut [DecidableEq Key] (key : Text → Settings → Key)
    (cut : Text → Settings → Cut)
    (inj : ∀ t s t' s', key t s = key t' s' → t = t' ∧ s = s')
    (cache : Cache Key Cut) (h : Sound key cut cache) (t : Text) (s : Settings) :
    read key cut cache t s = cut t s := by
  -- On a miss the read cuts the text itself; on a hit the entry's key names
  -- this text and these settings, so its cut is theirs.
  unfold read lookup
  cases hfind : cache.find? (fun entry => decide (entry.1 = key t s)) with
  | none => simp
  | some entry =>
    have hmem : entry ∈ cache := List.mem_of_find?_eq_some hfind
    have hkey : entry.1 = key t s := by
      simpa using List.find?_some hfind
    obtain ⟨t', s', hk, hc⟩ := h entry hmem
    obtain ⟨rfl, rfl⟩ := inj t s t' s' (hkey.symm.trans hk)
    simp [hc]

end ChunkCutCache
