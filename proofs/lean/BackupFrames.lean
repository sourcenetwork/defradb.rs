/-!
# BackupFrames: cutting a stream into frames loses nothing and resumes exactly

The story, in plain words. An export writes one long CAR byte stream, then cuts
it at section boundaries into independent compressed frames of about 4 MiB of
uncompressed bytes. A final skippable frame holds a seek table listing, for each
frame, its compressed size and its uncompressed size. A reader that starts at
the beginning decompresses every frame in turn and concatenates them, getting
the CAR stream back byte for byte. A reader that has the seek table can instead
start at frame k and decompress from there, getting exactly the suffix of the
CAR stream whose first byte is at the offset that the sum of the first k
uncompressed sizes names.

The frames are not one zstd stream: each is a whole zstd frame. A zstd frame
header does not state the frame's compressed size (its optional content size is
the uncompressed one), so a reader finds the next boundary from the seek table's
compressed sizes, or by parsing the frame's blocks up to the last one and its
optional checksum (RFC 8878). This model starts from the frames already separated at those
boundaries: it proves what the reader does with the frames, not how it finds
where one ends.

Who acts: the writer, which cuts and compresses; the reader, which either reads
the whole stream or jumps to a frame. What can happen: the cut points are
wherever a section boundary falls, so frames differ in size and the last one is
short. What must never happen: a byte lost or duplicated at a cut, a frame read
out of order, or a resume that starts a byte before or after where the frame it
names really starts.

What is promised:
- reading a stream cut into frames gives the stream's bytes back, in order, for
  any cut sizes at all (`concatFrames_reads_original`), and the whole stream when
  the sizes add up to its length (`frames_reads_original`);
- compressing the frames and reading them back gives the same stream
  (`decompress_compressed_stream`), and so does reading the frames from frame k
  on (`readFrom_disk`);
- a frame cut from a stream has exactly the size it was cut with, when the sizes
  fit the stream (`cut_lengths`), so counting frames counts bytes;
- the finest cut, one frame of one byte per byte, is exactly the stream's bytes
  each in its own frame (`cut_boundaries_singletons`), and reading it gives the
  stream back (`cut_boundaries_flatten`);
- the first r frames are the stream's first `prefixOffset sizes r` bytes
  (`prefix_reads_prefix`), and dropping k frames drops exactly their bytes
  (`flatten_drop`), so a reader that counts frames lands where one that counts
  bytes does;
- a reader that starts at frame k reads exactly the suffix from that offset
  (`readFrom_disk`), so a resume after a crash re-reads the frame it stopped
  in and never skips a byte;
- the seek table's sizes are the frames' own sizes (`seekTable_uncompressed`,
  `seekTable_compressed`), so the offsets a resume computes are the writer's
  (`seekTable_offsets`), and a resume through the table reads the rest
  (`resume_reads_the_rest`);
- the file is the compressed frames one after the other, and dropping the
  table's compressed offset for frame k from it leaves exactly the compressed
  frames from k on (`file_drop_at_offset`), so decoding what a seek lands on
  gives the stream's suffix at the table's uncompressed offset
  (`seek_offset_reads_rest`).

Modelled as bytes when the jump matters: the file is the compressed frames
joined, and the frame boundaries after a seek are the seek table's compressed
sizes. Code that walks frames without seeking works on the frame list itself,
where jumping to frame k is dropping the first k frames. `seekTable_compressed`
is what ties that jump to a byte offset in the file: the table's compressed
sizes are the frames' own, so their sum over the first k frames is where frame k
starts.

Assumed, not modelled: compression is any pair of functions (compress,
decompress) with `decompress (compress s) = s` for every frame. Nothing about
zstd's internals is modelled — no frame header's fields, no checksum, no
skippable-frame marker — and finding frame boundaries is assumed done: the model
takes the frames as already separated, by parsing each frame's blocks or by
the seek table's compressed sizes, and proves only what the reader does from
there. The real collector cuts at section boundaries, so "any cut sizes" is the
stronger statement. The seek table's own frame is skipped by the reader and is
not one of these frames.

Rust anchors: `FrameWriter` and `FrameReader` in
`crates/building-blocks/car/src/frames.rs` cut the stream at section boundaries,
compress each frame on its own with its content checksum on, and read the frames
back one at a time, refusing a frame that ends inside a section
(`FrameSplitsSection`). Its `SeekTable`, `SeekTable::encode`,
`SeekTable::decode` and `SeekTable::offsets` write and read the standard seek
table, `offsets` being the running sum this model's `prefixOffset` is, and
`SeekTable::verify` compares the table against the frames a reader saw, by their
count and a digest.
`ArchiveWriter` in `crates/building-blocks/car/src/writer.rs` and
`ArchiveReader` in `crates/building-blocks/car/src/reader.rs` are the two ends
those frames join. The export (#4113) writes its file through that writer,
in `export` in `crates/database/db/src/backup/car_export/run.rs`. The JSON
import, which the planned restore replaces, is
`crates/database/db/src/backup/import.rs`. The resume rule, that a frame whose blocks are all merged is skipped,
is the restore side of the same design.
-/

namespace BackupFrames

/-- A byte is a number below 256; frame contents are bytes. -/
abbrev Byte := Nat

/-! ## 1. Compression, abstractly -/

/-- A compressor and its decompressor, with the one law a reader needs: a frame
decompresses to exactly what was compressed into it. -/
structure Codec where
  /-- Compress one frame's bytes. -/
  compress : List Byte → List Byte
  /-- Decompress one frame's bytes. -/
  decompress : List Byte → List Byte
  /-- Compressing a frame loses nothing: the decompressor gives it back. -/
  decompress_compress : ∀ s : List Byte, decompress (compress s) = s

/-- A stream as a list of independent frames of uncompressed bytes. -/
abbrev Frames := List (List Byte)

/-- Reading a list of frames from the start: decompress each frame, then join
them in order. -/
def readAll (c : Codec) (frames : Frames) : List Byte :=
  -- Each frame's bytes, decompressed, in order.
  (frames.map c.decompress).flatten

/-- Reading a written stream, whose frames are already compressed, gives the
frames' bytes back. -/
theorem readAll_compressed (c : Codec) (frames : Frames) :
    readAll c (frames.map c.compress) = frames.flatten := by
  -- One frame at a time: each decompresses to itself, and the join is over the
  -- same frames in the same order.
  unfold readAll
  induction frames with
  | nil =>
    -- No frames: no bytes.
    rfl
  | cons f fs ih =>
    -- The first frame comes back whole; the rest by induction.
    simp only [List.map_cons, List.flatten_cons, c.decompress_compress, ih]

/-- Reading a list of already-separated compressed frames, one frame at a time,
gives the original stream: each frame decompresses on its own, and the reader
joins them in order. The frames are not one concatenated parcel here: the file
holds each as a whole zstd frame, and the reader separates them at the seek
table's compressed sizes (or by parsing each frame's blocks to its end) before
this step. -/
theorem decompress_compressed_stream (c : Codec) (frames : Frames) :
    readAll c (frames.map c.compress) = frames.flatten :=
  -- Exactly the law of the codec, frame by frame.
  readAll_compressed c frames

/-! ## 2. Cutting a stream into frames -/

/-- Cut a stream into frames of the given sizes, one frame per size. A size
bigger than what is left takes what is left, so the last frame may be short. -/
def cut (sizes : List Nat) (stream : List Byte) : Frames :=
  match sizes with
  -- No sizes left: no frames.
  | [] => []
  -- One frame of this size, then the rest of the stream cut by the rest.
  | n :: ns => stream.take n :: cut ns (stream.drop n)

/-- The byte offset a frame starts at: the sum of the sizes of the frames
before it. -/
def prefixOffset (sizes : List Nat) (r : Nat) : Nat :=
  -- The first r sizes, added up.
  (sizes.take r).sum

/-- Reading a stream cut into frames gives the stream's first `sizes.sum` bytes
back: a byte is never lost and never doubled at a cut. -/
theorem concatFrames_reads_original (sizes : List Nat) (stream : List Byte) :
    (cut sizes stream).flatten = stream.take sizes.sum := by
  -- One cut at a time: taking n then dropping n is a split of the stream.
  induction sizes generalizing stream with
  | nil =>
    -- No cuts: no frames, and no bytes taken.
    rfl
  | cons n ns ih =>
    -- The first frame is the first n bytes; the rest follows the same way.
    rw [show cut (n :: ns) stream = stream.take n :: cut ns (stream.drop n) from rfl]
    rw [List.flatten_cons, ih, List.sum_cons]
    -- Taking n, then the rest of them of what follows, is taking the sum at
    -- once, in the other direction.
    rw [List.take_add]

/-- Cutting a stream into frames whose sizes add up to its length covers it
exactly: reading the frames gives the whole stream back. -/
theorem frames_reads_original (sizes : List Nat) (stream : List Byte)
    (h : sizes.sum = stream.length) :
    (cut sizes stream).flatten = stream := by
  -- Reading gives the stream cut at the total, which is its length.
  rw [concatFrames_reads_original, h, List.take_length]

/-- A frame cut from a stream has exactly the size it was cut with, as long as
the sizes still to come fit what is left of the stream. -/
theorem cut_lengths (sizes : List Nat) (stream : List Byte)
    (h : sizes.sum ≤ stream.length) :
    (cut sizes stream).map List.length = sizes := by
  -- One frame at a time.
  induction sizes generalizing stream with
  | nil =>
    -- No sizes, no frames.
    rfl
  | cons n ns ih =>
    -- This frame is the next n bytes; the rest follows the same way.
    rw [show cut (n :: ns) stream = stream.take n :: cut ns (stream.drop n) from rfl]
    rw [List.map_cons, List.length_take]
    -- This frame's size fits the stream, so it is cut whole.
    have hn : n ≤ stream.length := by
      simp only [List.sum_cons] at h; omega
    rw [Nat.min_eq_left hn]
    congr 1
    -- The rest of the sizes fits what follows this frame.
    exact ih (stream.drop n) (by
      rw [List.length_drop]
      simp only [List.sum_cons] at h
      omega)

/-- The finest cut points: one size of 1 for every byte, so every byte gets a
frame of its own. A stream of no bytes has no cut points. -/
def boundaries (s : List Byte) : List Nat :=
  -- One size of one, per byte of the stream.
  s.map (fun _ => 1)

/-- Cutting a list of frames by their own lengths gives the frames back: the
inverse of reading, so a reader that separates a file at exactly the frames'
sizes gets those frames and nothing else. -/
theorem cut_frame_sizes : ∀ frames : Frames,
    cut (frames.map List.length) frames.flatten = frames := by
  -- One frame at a time: its length takes exactly it, and the rest follows.
  intro frames
  induction frames with
  | nil =>
    -- No frames, no cuts.
    rfl
  | cons f fs ih =>
    -- This frame's bytes are the first `f.length` of the join, then the rest.
    simp only [List.map_cons, List.flatten_cons, cut, List.take_left, List.drop_left, ih]

/-- Cutting no bytes gives frames with no bytes in them, whatever the sizes. -/
theorem cut_nil : ∀ sizes : List Nat, (cut sizes []).flatten = [] := by
  -- No sizes left is no frames; a size takes and drops nothing from no bytes.
  intro sizes
  induction sizes with
  | nil => rfl
  | cons n ns ih =>
    simp only [cut, List.take_nil, List.drop_nil, List.flatten_cons, List.nil_append, ih]

/-- Cutting a stream at every boundary gives every byte its own frame: the
finest cut is exactly one frame per byte, each holding that one byte. -/
theorem cut_boundaries_singletons : ∀ s : List Byte,
    cut (boundaries s) s = s.map (fun b => [b]) := by
  -- One byte at a time from the front.
  intro s
  induction s with
  | nil =>
    -- No bytes, no frames.
    rfl
  | cons b bs ih =>
    -- The first size is 1, so the first frame is this byte, and the rest of the
    -- stream is cut one byte at a time the same way.
    rw [show boundaries (b :: bs) = 1 :: boundaries bs from rfl,
      show cut (1 :: boundaries bs) (b :: bs) =
        (b :: bs).take 1 :: cut (boundaries bs) ((b :: bs).drop 1) from rfl]
    -- Taking one byte and dropping one byte leave exactly this byte and the
    -- rest of them.
    simp only [List.take_one, List.head?_cons, List.drop_one, List.tail_cons, ih,
      List.map_cons]
    -- The head byte in a frame of its own, then the rest's frames.
    rfl

/-- Reading the finest cut gives the stream back byte for byte: a frame per
byte, read in order, is the stream. -/
theorem cut_boundaries_flatten : ∀ s : List Byte, (cut (boundaries s) s).flatten = s := by
  -- The frames are the bytes each in a list of one; joining those gives the
  -- bytes back.
  intro s
  rw [cut_boundaries_singletons]
  induction s with
  | nil =>
    -- No bytes, no frames.
    rfl
  | cons b bs ih =>
    -- One frame of one byte in front, then the rest joined the same way.
    simp only [List.map_cons, List.flatten_cons, List.singleton_append, ih]

/-! ## 3. Resuming at a frame: the seek table -/

/-- The first r frames are exactly the stream's first `prefixOffset sizes r`
bytes: a reader that has read r frames is at that offset. -/
theorem prefix_reads_prefix (sizes : List Nat) (stream : List Byte) (r : Nat) :
    (cut (sizes.take r) stream).flatten = stream.take (prefixOffset sizes r) := by
  -- Cutting by the first r sizes, then reading, is the same statement.
  rw [concatFrames_reads_original]
  rfl

/-- Dropping the first k frames of a stream's frames drops exactly the bytes they
hold, so the rest starts at the offset the first k frame sizes add up to. -/
theorem flatten_drop : ∀ frames : Frames, ∀ k : Nat,
    frames.flatten.drop (prefixOffset (frames.map List.length) k) = (frames.drop k).flatten := by
  -- One frame at a time.
  intro frames
  induction frames with
  | nil =>
    -- No frames: nothing to drop.
    intro k
    simp [prefixOffset]
  | cons f fs ih =>
    intro k
    cases k with
    | zero =>
      -- Dropping no frames leaves everything.
      simp [prefixOffset]
    | succ k =>
      -- This frame's bytes are exactly `f.length`, then the rest's offset
      -- applies to what follows.
      simp only [List.drop_succ_cons, List.map_cons, List.length_cons,
        prefixOffset, List.take_succ_cons, List.sum_cons, List.flatten_cons]
      rw [List.drop_append]
      exact ih k

/-- Reading a written file from frame k on: drop the compressed frames before
it, then decompress and join the rest. -/
def readFrom (c : Codec) (frames : Frames) (k : Nat) : List Byte :=
  -- The frames from k on, in the order they were written.
  (((frames.map c.compress).drop k).map c.decompress).flatten

/-- Reading a written file from frame k gives the stream's suffix from that
offset: a resume skips no byte and repeats none before the offset. -/
theorem readFrom_disk (c : Codec) (frames : Frames) (k : Nat) :
    readFrom c frames k = frames.flatten.drop (prefixOffset (frames.map List.length) k) := by
  -- Dropping k written frames is writing the frames from k on.
  unfold readFrom
  rw [← List.map_drop, List.map_map]
  -- The composed decompressor after compressor is the frame-shaped one.
  rw [show (c.decompress ∘ c.compress) = (fun f => c.decompress (c.compress f)) from rfl]
  -- Each frame decompresses to itself, so the frames from k on come back.
  rw [show (frames.drop k).map (fun f => c.decompress (c.compress f)) = frames.drop k from by
    induction frames.drop k with
    | nil => rfl
    | cons f fs ih => rw [List.map_cons, c.decompress_compress, ih]]
  -- Their join is the stream's suffix at that offset.
  rw [flatten_drop]

/-- One row of the seek table: the size a frame takes compressed and the size it
has uncompressed. -/
structure Entry where
  /-- The frame's size on disk. -/
  compressed : Nat
  /-- The frame's size once decompressed. -/
  uncompressed : Nat
deriving DecidableEq, Repr

/-- The seek table the writer writes: one row per frame, with that frame's
compressed size and its uncompressed size. -/
def seekTable (c : Codec) (frames : Frames) : List Entry :=
  -- One row per frame, in order.
  frames.map fun f => ⟨(c.compress f).length, f.length⟩

/-- The seek table's uncompressed sizes are exactly the frames' sizes, so the
offsets a resume computes are the writer's own. -/
theorem seekTable_uncompressed (c : Codec) (frames : Frames) :
    (seekTable c frames).map Entry.uncompressed = frames.map List.length := by
  -- Each row holds its own frame's length, in order.
  unfold seekTable
  rw [List.map_map]
  rfl

/-- The seek table's compressed sizes are exactly the compressed frames' sizes,
so a reader can seek in the file itself. -/
theorem seekTable_compressed (c : Codec) (frames : Frames) :
    (seekTable c frames).map Entry.compressed = (frames.map c.compress).map List.length := by
  -- Each row holds its own compressed frame's length, in order.
  unfold seekTable
  rw [List.map_map, List.map_map]
  rfl

/-- A resume that uses the seek table's uncompressed sizes lands on the same byte
offset as one that uses the writer's frame sizes: the table is faithful. -/
theorem seekTable_offsets (c : Codec) (frames : Frames) (k : Nat) :
    prefixOffset ((seekTable c frames).map Entry.uncompressed) k
      = prefixOffset (frames.map List.length) k := by
  -- The two lists of sizes are the same list.
  rw [seekTable_uncompressed]

/-- A reader that names a frame by its offset reads the same suffix as one that
counts frames: the r-th frame's offset is the sum of the first r sizes. -/
theorem frame_starts_at_offset (sizes : List Nat) (r : Nat) :
    prefixOffset sizes r = (sizes.take r).sum := by
  -- The definition of the offset: the first r sizes added up.
  rfl

/-- A resume after a crash, reading from frame k through the seek table's
uncompressed sizes, gives the stream from that frame's offset on: nothing before
it is read twice and nothing after it is skipped. -/
theorem resume_reads_the_rest (c : Codec) (frames : Frames) (k : Nat) :
    readFrom c frames k
      = frames.flatten.drop (prefixOffset ((seekTable c frames).map Entry.uncompressed) k) := by
  -- The seek table's offsets are the frames' own, so this is the plain resume.
  rw [seekTable_offsets, readFrom_disk]

/-! ## 4. The file as bytes: a seek lands where the table says -/

/-- The file on disk: the compressed frames, one after another, with no bytes
between them. -/
def fileBytes (c : Codec) (frames : Frames) : List Byte :=
  -- Every compressed frame's bytes, joined in order.
  (frames.map c.compress).flatten

/-- The seek table's compressed sizes from frame k on are the lengths of the
compressed frames from k on: a reader that has seeked to frame k knows where
every frame after it starts. -/
theorem seekTable_compressed_drop (c : Codec) (frames : Frames) (k : Nat) :
    ((seekTable c frames).map Entry.compressed).drop k
      = ((frames.map c.compress).drop k).map List.length := by
  -- The table's sizes are the compressed frames' own, then drop the first k of
  -- each list the same way.
  rw [seekTable_compressed, ← List.map_drop]

/-- Dropping from the file the compressed offset the seek table gives for frame
k leaves exactly the compressed frames from k on: a seek to that offset lands
on the first byte of frame k, not a byte before or after it. -/
theorem file_drop_at_offset (c : Codec) (frames : Frames) (k : Nat) :
    (fileBytes c frames).drop
        (prefixOffset ((seekTable c frames).map Entry.compressed) k)
      = ((frames.map c.compress).drop k).flatten := by
  -- The file is the compressed frames joined, and the table's offset is where
  -- the frames from k on start in that join.
  rw [seekTable_compressed]
  unfold fileBytes
  exact flatten_drop (frames.map c.compress) k

/-- Decoding a run of bytes as frames of the given sizes: cut at those sizes,
decompress each frame, join them in order. This is what a reader does once it
has seeked to an offset and knows the compressed sizes of the frames from
there. -/
def readSeekedFile (c : Codec) (sizes : List Nat) (bytes : List Byte) : List Byte :=
  -- One frame per size, decompressed, then joined.
  ((cut sizes bytes).map c.decompress).flatten

/-- A resume that seeks to the seek table's compressed offset for frame k and
decodes the frames the table's sizes name from there gives exactly the CAR
stream's suffix at the table's uncompressed offset for frame k: the byte a seek
lands on is the byte the writer says frame k's data begins at. -/
theorem seek_offset_reads_rest (c : Codec) (frames : Frames) (k : Nat) :
    readSeekedFile c (((seekTable c frames).map Entry.compressed).drop k)
        ((fileBytes c frames).drop
          (prefixOffset ((seekTable c frames).map Entry.compressed) k))
      = frames.flatten.drop
          (prefixOffset ((seekTable c frames).map Entry.uncompressed) k) := by
  -- The bytes at that file offset are the compressed frames from k on.
  unfold readSeekedFile
  rw [file_drop_at_offset]
  -- The sizes the table gives from k on are those frames' own sizes.
  rw [seekTable_compressed_drop]
  -- Cutting joined frames by their own sizes gives the frames back, so decoding
  -- them is the frame-counting resume.
  rw [cut_frame_sizes]
  exact resume_reads_the_rest c frames k

end BackupFrames
