/-!
# BackupSeekTable: a seek table reads back as the frames it was written from

The story, in plain words. A backup file is a run of independent zstd frames,
one after another, and then one small extra frame that says where each one
starts: the seek table. The table is not compressed data. It is a list of pairs
of numbers — how many bytes a frame takes on disk, and how many bytes it
becomes once decompressed — followed by how many pairs there are, a byte of
options, and a fixed four-byte mark that says "this is a seek table".

A reader that wants to start part way through the file (after a crash, say)
does not have to walk every frame. It reads the pairs, adds up the disk sizes of
the frames before the one it wants, and starts there. It also adds up the
decompressed sizes of those frames, which tells it how far into the uncompressed
CAR stream that frame begins.

What is promised here:
- writing a number below 2^32 as four little-endian bytes and reading those
  four bytes back gives the number again (`fromLe_toLe`), and every byte written
  is below 256 (`toLe_lt`);
- writing a whole table and reading it back gives the same pairs, in order
  (`decodeTable_encode`);
- the count in the table's footer is the number of pairs, since reading the
  table back gives exactly the pairs that were written (`decoded_count`);
- the offset of frame k — the decompressed sizes of the frames before it added
  up — is the same whether it is computed from the table as written or from the
  table as read (`decoded_offsets`), so a resume lands on the writer's own byte;
- the offset of a frame is the sizes of the frames before it added up
  (`offsets_cons`, `offsets_total`), so a reader that counts frames and one that
  counts bytes agree;
- a list's total is the total of the frames before k plus the total of the frames
  from k on, on disk (`frame_start_is_prefix`) and in the stream
  (`frame_start_in_stream`): the offsets add up, frame by frame. That cutting
  the first offset(k) bytes off a file leaves exactly frames k onward is
  `BackupFrames.file_drop_at_offset`, where the file's bytes are modelled;
- a damaged table is refused, as the Rust reader refuses it: one shorter than
  its footer (`decodeTable_too_short`), one whose mark is not the Zstandard
  one (`decodeTable_wrong_magic`), one whose descriptor byte is not zero
  (`decodeTable_wrong_descriptor`), and one whose count does not name exactly
  the bytes before its footer (`decodeTable_wrong_length`).

What is not modelled: the skipping of the table's own frame header (the reader
finds the table by its mark and its length), the compressed sizes of frames
being right about the files (zstd writes them; this model checks only that they
round-trip), and the choice of which frames to write. Those belong to the
framing, proved in `BackupFrames`.

Rust anchors: `SeekTable::encode` and `SeekTable::decode` in
`crates/building-blocks/car/src/frames/seek_table.rs` write and read this table
after the eight-byte skippable frame header (its mark and payload length), which
this model leaves out; what it models is the payload's pairs, count, descriptor
byte zero and mark, and `decodeTable` refuses what the Rust reader refuses—
a table shorter than its footer, a mark that is not ours, a nonzero descriptor,
and a count whose pairs do not fill the payload. `SeekTable::offsets` in the same
file is the running sum of the pairs' compressed and uncompressed sizes.
-/

namespace BackupSeekTable

/-- A byte is a number below 256: everything this table holds is bytes. -/
abbrev Byte := Nat

/-- A frame's two sizes: on disk, and once decompressed. -/
structure Entry where
  /-- How many bytes the frame takes in the file. -/
  compressed : Nat
  /-- How many bytes the frame becomes. -/
  uncompressed : Nat
deriving DecidableEq, Repr

/-- A frame's compressed size fits four bytes. -/
def Entry.CompressedFits (e : Entry) : Prop := e.compressed < 4294967296

/-- A frame's uncompressed size fits four bytes. -/
def Entry.UncompressedFits (e : Entry) : Prop := e.uncompressed < 4294967296

/-- Both of a frame's sizes fit four bytes, which every real frame's do. -/
def Entry.Fits (e : Entry) : Prop :=
  e.compressed < 4294967296 ∧ e.uncompressed < 4294967296

/-- Every frame of a table fits four bytes. -/
def EntriesFit (es : List Entry) : Prop := ∀ e ∈ es, e.Fits

/-- A table's frame count fits four bytes, as the format's frame limit requires. -/
def CountFits (es : List Entry) : Prop := es.length < 4294967296

/-! ## 1. Four little-endian bytes hold a number below 2^32 -/

/-- Write a number as four bytes, least significant first. The three divisions
throw away the low bytes one at a time, and the leftover is the top byte. -/
def toLe (n : Nat) : List Byte :=
  [n % 256, n / 256 % 256, n / 65536 % 256, n / 16777216 % 256]

/-- The writer's four bytes, spelled out so a proof can look at them one at a
time. -/
theorem toLe_expand (n : Nat) :
    toLe n = [n % 256, n / 256 % 256, n / 65536 % 256, n / 16777216 % 256] := rfl

/-- Read four little-endian bytes back into a number: each byte is worth 256
times as much as the one before it. -/
def fromLe : List Byte → Nat
  -- Four bytes, least significant first.
  | [b0, b1, b2, b3] => b0 + 256 * b1 + 65536 * b2 + 16777216 * b3
  -- Anything else is not one of our numbers.
  | _ => 0

/-- Every byte the writer emits is a real byte, below 256: a remainder and a
digit of a division by 256, four times over. -/
theorem toLe_lt (n : Nat) : ∀ b ∈ toLe n, b < 256 := by
  -- Walk the four bytes the writer put in the list.
  intro b hb
  simp only [toLe, List.mem_cons, List.not_mem_nil, or_false] at hb
  rcases hb with rfl | rfl | rfl | rfl
  · exact Nat.mod_lt _ (by decide)
  · exact Nat.mod_lt _ (by decide)
  · exact Nat.mod_lt _ (by decide)
  · exact Nat.mod_lt _ (by decide)

/-- The four written bytes, read back as their number. -/
theorem fromLe_expand {n : Nat} (h : n < 4294967296) :
    fromLe [n % 256, n / 256 % 256, n / 65536 % 256, n / 16777216 % 256] = n := by
  -- The reader's sum over the writer's four bytes.
  simp only [fromLe]
  -- Modular arithmetic: each byte is the matching digit, and the digits add up
  -- to the number because it fits in 32 bits.
  omega

/-- A number below 2^32 written as four bytes reads back as itself: 256 times a
byte undoes a division by 256, and nothing was lost above the top byte because
there was nothing there. -/
theorem fromLe_toLe {n : Nat} (h : n < 4294967296) : fromLe (toLe n) = n :=
  -- The writer's four bytes, read back.
  fromLe_expand h

/-- Writing a number and then reading four bytes that follow it leaves those
bytes alone: the number takes exactly four bytes. -/
theorem toLe_length (n : Nat) : (toLe n).length = 4 := by
  -- The writer always writes four bytes.
  simp [toLe]

/-! ## 2. A table is pairs of numbers, then a count, a descriptor and a mark -/

/-- The four bytes that mark the end of a seek table. -/
def magic : List Byte := [177, 234, 146, 143]

/-- One pair's eight bytes: its compressed size, then its uncompressed size. -/
def encodeEntry (e : Entry) : List Byte :=
  toLe e.compressed ++ toLe e.uncompressed

/-- Every pair's bytes, one pair after another. -/
def encodeEntries : List Entry → List Byte
  -- No pairs: no bytes.
  | [] => []
  -- One pair's eight bytes, then the rest of them.
  | e :: es => encodeEntry e ++ encodeEntries es

/-- The table a writer writes: every pair's bytes, the number of pairs, a
descriptor byte of zero (the pairs carry no checksums of their own), and the
mark. -/
def encodeTable (es : List Entry) : List Byte :=
  encodeEntries es ++ toLe es.length ++ [0] ++ magic

/-- The bytes of the pairs hold eight bytes each: two four-byte numbers. -/
theorem encodeEntries_length (es : List Entry) : (encodeEntries es).length = 8 * es.length := by
  -- One pair at a time; each pair is two four-byte numbers.
  induction es with
  | nil =>
    -- No pairs, no bytes.
    simp [encodeEntries]
  | cons e es ih =>
    -- This pair's eight bytes, then the rest's.
    simp [encodeEntries, encodeEntry, toLe_length, ih]
    omega

/-- Reading one pair off the front of the bytes, `n` of them in all, leaving
whatever follows them untouched. -/
def decodeEntries : Nat → List Byte → Option (List Entry)
  -- No pairs left to read: whatever follows them is not this reader's.
  | 0, _ => some []
  -- Pairs left but no bytes: the table is malformed.
  | _ + 1, [] => none
  -- Eight bytes are one pair: four compressed, four uncompressed, then the rest.
  | n + 1, b0 :: b1 :: b2 :: b3 :: c0 :: c1 :: c2 :: c3 :: rest =>
    (decodeEntries n rest).map fun es =>
      ⟨fromLe [b0, b1, b2, b3], fromLe [c0, c1, c2, c3]⟩ :: es
  -- Fewer than eight bytes and pairs still to read: the table is malformed.
  | _ + 1, _ => none

/-- Reading back the pairs a writer wrote gives those pairs, in order, and
leaves every byte after them alone. -/
theorem decodeEntries_encode : ∀ (es : List Entry) (rest : List Byte),
    EntriesFit es → decodeEntries es.length (encodeEntries es ++ rest) = some es := by
  -- One pair at a time from the front.
  intro es
  induction es with
  | nil =>
    -- No pairs: nothing to read, and the rest is left alone.
    intro rest _
    simp [encodeEntries, decodeEntries]
  | cons e es ih =>
    -- This pair's eight bytes are the front of the stream.
    intro rest hfit
    have hlen : (e :: es).length = es.length + 1 := rfl
    rw [hlen]
    -- Open the eight bytes: two four-byte numbers, then the rest.
    simp only [encodeEntries, encodeEntry, toLe_expand, List.append_assoc, List.cons_append,
      List.nil_append, decodeEntries]
    -- The pair's numbers read back as themselves, and the rest by induction.
    have hhere := hfit e (by simp)
    have hcomp : e.compressed < 4294967296 := hhere.1
    have huncomp : e.uncompressed < 4294967296 := hhere.2
    have hrest : EntriesFit es := by
      intro x hx
      exact hfit x (by simp [hx])
    rw [fromLe_expand hcomp, fromLe_expand huncomp, ih rest hrest]
    -- A pair of the numbers written, then the rest's pairs.
    cases e
    rfl

/-- The nine footer bytes' meaning: a count, the descriptor byte and the mark. -/
def footer (c0 c1 c2 c3 d m0 m1 m2 m3 : Byte) : List Byte :=
  [c0, c1, c2, c3, d, m0, m1, m2, m3]

/-- Read a table's footer and the pairs before it: the mark, the descriptor byte
and the count are each a guard the Rust reader applies. -/
def decodeFooter (body footer : List Byte) : Option (List Entry) :=
  match footer with
  -- The footer: a count, a descriptor of zero, then the mark.
  | [c0, c1, c2, c3, 0, m0, m1, m2, m3] =>
    if [m0, m1, m2, m3] = magic then
      -- The count says how many pairs there are, and the pairs must use
      -- exactly the bytes before the footer: the Rust reader checks the count
      -- against the length before it reads a single pair.
      let count := fromLe [c0, c1, c2, c3]
      if body.length = 8 * count then decodeEntries count body else none
    else none
  -- A footer that is not ours: no table.
  | _ => none

/-- Read a whole table: its pairs are everything before the last nine bytes, and
those nine are the count, the descriptor and the mark. -/
def decodeTable (bytes : List Byte) : Option (List Entry) :=
  -- A table is at least its footer: a count, a byte and the mark.
  if bytes.length < 9 then none
  -- The pairs, and the nine footer bytes after them.
  else decodeFooter (bytes.take (bytes.length - 9)) (bytes.drop (bytes.length - 9))

/-- A number below 2^32 takes four bytes, so a table of pairs has room for its
footer after them. -/
theorem encodeTable_length (es : List Entry) :
    (encodeTable es).length = 8 * es.length + 9 := by
  -- The pairs, four count bytes, one descriptor byte and four mark bytes.
  simp [encodeTable, encodeEntries_length, toLe_length, magic]

/-- Reading a written table gives the pairs that were written: the count is the
number of pairs, the footer's bytes are the count, a zero and the mark, and the
pairs before it decode to themselves. -/
theorem decodeTable_encode (es : List Entry) (h : EntriesFit es) (hc : CountFits es) :
    decodeTable (encodeTable es) = some es := by
  -- Open the reader on the written bytes.
  unfold decodeTable
  -- The table is longer than its footer, so it is not refused outright.
  rw [if_neg (by rw [encodeTable_length]; exact Nat.not_lt.mpr (by omega))]
  -- The pairs are exactly the bytes before the footer, and the footer follows.
  have hsize : (encodeTable es).length - 9 = 8 * es.length := by
    rw [encodeTable_length]
    omega
  rw [hsize]
  -- Taking the pairs' length off the front leaves the pairs.
  have hbody : (encodeTable es).take (8 * es.length) = encodeEntries es := by
    simp [encodeTable, encodeEntries_length]
  -- Dropping it leaves the footer: the count, a zero and the mark.
  have hfooter : (encodeTable es).drop (8 * es.length) =
      toLe es.length ++ [0] ++ magic := by
    simp [encodeTable, encodeEntries_length]
  rw [hbody, hfooter]
  -- The footer's guards: the descriptor byte, then the mark.
  unfold decodeFooter
  -- The footer reads as its four count bytes, a zero and four mark bytes.
  simp only [toLe_expand, magic, List.cons_append, List.nil_append]
  -- The mark matches, so the count is read next.
  simp only [if_true]
  -- The count's four bytes read back as the number of pairs.
  rw [show fromLe [es.length % 256, es.length / 256 % 256, es.length / 65536 % 256,
        es.length / 16777216 % 256] = es.length from fromLe_expand hc]
  -- The pairs use exactly the bytes before the footer, so the length guard
  -- passes and the pairs are read.
  rw [if_pos (encodeEntries_length es)]
  -- The pairs decode to themselves from the bytes before the footer.
  have hpairs := decodeEntries_encode es [] h
  rw [List.append_nil] at hpairs
  rw [hpairs]

/-- The number of pairs a written table names is the number of pairs in it: a
reader that takes the footer's count trusts it for nothing but the loop. -/
theorem decoded_count (es : List Entry) (h : EntriesFit es) (hc : CountFits es) :
    (decodeTable (encodeTable es)).map List.length = some es.length := by
  -- The table reads back as the pairs that were written.
  simp [decodeTable_encode es h hc]

/-- The decoded pairs are exactly the written pairs. -/
theorem decoded_entries (es : List Entry) (h : EntriesFit es) (hc : CountFits es) (k : Nat) :
    (decodeTable (encodeTable es)).map (fun es' => es'.take k) = some (es.take k) := by
  -- The table reads back as the pairs that were written.
  simp [decodeTable_encode es h hc]

/-! ## 3. A damaged table is refused -/

/-- Promise: a table shorter than its footer — a count, a byte and the mark —
is refused, so a reader never reads past the bytes it was handed. -/
theorem decodeTable_too_short (bytes : List Byte) (short : bytes.length < 9) :
    decodeTable bytes = none := by
  -- The reader's first guard: no footer, no table.
  simp [decodeTable, short]

/-- Promise: a table whose mark is not the Zstandard one is refused, whatever
its pairs and count say: the mark is how a reader finds the table's end. -/
theorem decodeTable_wrong_magic (pre : List Byte) (c0 c1 c2 c3 m0 m1 m2 m3 : Byte)
    (wrong : [m0, m1, m2, m3] ≠ magic) :
    decodeTable (pre ++ footer c0 c1 c2 c3 0 m0 m1 m2 m3) = none := by
  -- The footer's mark is compared with the reader's, and it is not it.
  simp [decodeTable, decodeFooter, footer, wrong]

/-- Promise: a table whose descriptor byte is not zero is refused, so options
this reader does not implement (the per-frame checksums) never read as though
they were off. -/
theorem decodeTable_wrong_descriptor (pre : List Byte) (c0 c1 c2 c3 d m0 m1 m2 m3 : Byte)
    (nonzero : d ≠ 0) :
    decodeTable (pre ++ footer c0 c1 c2 c3 d m0 m1 m2 m3) = none := by
  -- The footer's fifth byte is the descriptor, and it is not the zero the
  -- reader's footer holds.
  simp [decodeTable, decodeFooter, footer, nonzero]

/-- Promise: a table whose count does not name exactly the bytes before its
footer is refused, so a count can never make a reader read pairs the table does
not hold or ignore pairs it does. -/
theorem decodeTable_wrong_length (pre : List Byte) (c0 c1 c2 c3 m0 m1 m2 m3 : Byte)
    (mark : [m0, m1, m2, m3] = magic)
    (mismatch : pre.length ≠ 8 * fromLe [c0, c1, c2, c3]) :
    decodeTable (pre ++ footer c0 c1 c2 c3 0 m0 m1 m2 m3) = none := by
  -- The footer is ours and the count is read, but the pairs it names are not
  -- exactly the body's bytes, which is where the length guard sits.
  unfold decodeTable
  rw [if_neg (by simp [footer])]
  -- The body is the bytes before the footer: they are `pre` itself.
  have hlen : (pre ++ footer c0 c1 c2 c3 0 m0 m1 m2 m3).length - 9 = pre.length := by
    simp [footer]
  rw [hlen]
  have hbody : (pre ++ footer c0 c1 c2 c3 0 m0 m1 m2 m3).take pre.length = pre := by
    simp
  have htail : (pre ++ footer c0 c1 c2 c3 0 m0 m1 m2 m3).drop pre.length =
      footer c0 c1 c2 c3 0 m0 m1 m2 m3 := by
    simp
  rw [hbody, htail]
  -- The footer's own bytes, mark and descriptor included, are the reader's: the
  -- match takes the reader's footer arm, its mark holds, and the count's pairs
  -- do not fill the body.
  simp only [decodeFooter, footer]
  rw [if_pos mark, if_neg mismatch]

/-! ## 4. The offsets a resume starts at -/

/-- Where frame `k` starts in the decompressed stream: the uncompressed sizes of
the frames before it, added up. -/
def offsets (es : List Entry) (k : Nat) : Nat :=
  ((es.take k).map Entry.uncompressed).sum

/-- Where frame `k` starts in the file: the compressed sizes of the frames
before it, added up. -/
def diskOffsets (es : List Entry) (k : Nat) : Nat :=
  ((es.take k).map Entry.compressed).sum

/-- The offsets a reader computes from a decoded table are the writer's own: the
pairs are the pairs that were written, so their running sums agree. -/
theorem decoded_offsets (es : List Entry) (h : EntriesFit es) (hc : CountFits es) (k : Nat) :
    (decodeTable (encodeTable es)).map (fun es' => offsets es' k) = some (offsets es k) := by
  -- The decoded table is the written table.
  simp [decodeTable_encode es h hc]

/-- The same for the file's offsets. -/
theorem decoded_disk_offsets (es : List Entry) (h : EntriesFit es) (hc : CountFits es) (k : Nat) :
    (decodeTable (encodeTable es)).map (fun es' => diskOffsets es' k) = some (diskOffsets es k) := by
  -- The decoded table is the written table.
  simp [decodeTable_encode es h hc]

/-- Frame `k + 1` starts one pair further than frame `k`: the offset grows by
that frame's uncompressed size, so a reader that counts frames lands where one
that counts bytes lands. -/
theorem offsets_cons (e : Entry) (es : List Entry) (k : Nat) :
    offsets (e :: es) (k + 1) = e.uncompressed + offsets es k := by
  -- The first k+1 frames are this one, then k of the rest.
  simp [offsets, List.take_succ_cons, List.sum_cons]

/-- Frame 0 starts at the beginning. -/
theorem offsets_zero (es : List Entry) : offsets es 0 = 0 := by
  -- No frames before the first one.
  simp [offsets]

/-- Every frame added up is the whole stream: the offset past the last frame is
the decompressed size of the backup. -/
theorem offsets_total (es : List Entry) : offsets es es.length = (es.map Entry.uncompressed).sum := by
  -- Taking every frame leaves them all.
  simp [offsets, List.take_length]

/-- Every frame's disk size added up is the file's data: the offset past the
last frame is the compressed size of the frames. -/
theorem disk_offsets_total (es : List Entry) :
    diskOffsets es es.length = (es.map Entry.compressed).sum := by
  -- Taking every frame leaves them all.
  simp [diskOffsets, List.take_length]

/-- A frame's sizes are the sizes of the frames before it plus the sizes of the
frames from it on: splitting a list at a point splits its sum there. -/
theorem sum_take_drop (f : Entry → Nat) (es : List Entry) (k : Nat) :
    ((es.take k).map f).sum + ((es.drop k).map f).sum = (es.map f).sum := by
  -- Walk the frames: each step moves one frame from the second part to the
  -- first, which changes neither sum's total.
  induction es generalizing k with
  | nil => simp
  | cons e rest ih =>
    cases k with
    | zero => simp
    | succ k =>
      -- The first frame joins the first part; the rest is the induction step.
      simp only [List.take_succ_cons, List.drop_succ_cons, List.map_cons, List.sum_cons]
      -- The rest's two parts add up to the rest, and the first frame is on both
      -- sides.
      have h := ih k
      omega

/-- Adding up a list of disk sizes gives the same total whether it is split before
frame `k` or after it: where frame `k` starts in the file plus every frame from
`k` on is the whole file's data. (That the bytes after that offset are exactly
frames `k` onward is `BackupFrames.file_drop_at_offset`, which models the file's
bytes.) -/
theorem frame_start_is_prefix (es : List Entry) (k : Nat) :
    diskOffsets es es.length = diskOffsets es k + ((es.drop k).map Entry.compressed).sum := by
  -- The whole file is every frame's disk size added up, and so is the right
  -- side once the frames before k and from k on are added.
  rw [disk_offsets_total, diskOffsets]
  have := sum_take_drop Entry.compressed es k
  omega

/-- The same sum split in the decompressed stream: where frame `k` starts plus
every frame from `k` on is the whole stream's total. -/
theorem frame_start_in_stream (es : List Entry) (k : Nat) :
    offsets es es.length = offsets es k + ((es.drop k).map Entry.uncompressed).sum := by
  -- The whole stream is every frame's uncompressed size added up, and so is the
  -- right side once the frames before k and from k on are added.
  rw [offsets_total, offsets]
  have := sum_take_drop Entry.uncompressed es k
  omega

end BackupSeekTable
