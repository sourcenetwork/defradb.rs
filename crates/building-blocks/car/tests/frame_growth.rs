//! How much a reader holds while it decompresses a frame much larger than a slice.

mod support;

/// Incompressible bytes, so a frame on the wire is close to its size in memory.
fn noise(len: usize) -> Vec<u8> {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect()
}

#[test]
fn a_four_mebibyte_frame_is_held_near_its_size() {
    // A default-written file, whose frames aim at 4 MiB, read in slices small
    // enough that a frame takes dozens of steps: the reader's peak hold is the
    // frame it is decompressing plus the input and section buffers around it,
    // not a buffer doubled at every step. Growing on every step reserves about
    // sixty-four mebibytes for a 4 MiB frame, and `buffered_len` counts the
    // buffer's capacity, so the peak shows it (it is 71 MiB then, 12 MiB now).
    // The slice each feed hands over: small enough that one 4 MiB frame is
    // decompressed over dozens of steps.
    const SLICE: usize = 4 << 10;
    // One continuous noise stream split into blocks: each call to `noise` restarts
    // its seed, so a block per call would make every payload the same and zstd
    // would compress the whole file to a few hundredths of its size, leaving far
    // too few slices to test the feed pattern.
    let stream = noise(64 << 10 << 6);
    let blocks: Vec<Vec<u8>> = stream.chunks(64 << 10).map(<[u8]>::to_vec).collect();
    let file = support::archive(&blocks, 4 << 20);
    let mut reader = car::ArchiveReader::new(car::ReaderOptions::default()).expect("reader");
    let mut rest = file.as_slice();
    while !rest.is_empty() {
        let room = reader.input_room().min(rest.len()).min(SLICE);
        reader.feed(&rest[..room]).expect("feed");
        rest = &rest[room..];
        while reader.next_event().expect("event").is_some() {}
    }
    reader.end();
    while reader.next_event().expect("event").is_some() {}

    let largest = reader
        .seek_table()
        .expect("table")
        .entries()
        .iter()
        .map(|entry| entry.uncompressed as usize)
        .max()
        .expect("a frame");
    assert!(largest > 1 << 20, "the test needs a frame over a mebibyte");
    // The large frame also has to arrive in many slices, or the fixture would
    // exercise one feed rather than the dozens the peak is about: the file's
    // compressed bytes are what the feeds walk, and a repeated payload would
    // compress them away. A regression that accumulates capacity per feed can
    // only pass a peak check the feeds actually reach.
    assert!(
        file.len().div_ceil(SLICE) >= 512,
        "the file is {} bytes, only {} feeds of {SLICE}",
        file.len(),
        file.len().div_ceil(SLICE)
    );
    // Three buffers of about the frame's size at once — the frame being
    // decompressed, its compressed input and the section it moves through — is
    // just over twelve mebibytes for a 4 MiB frame; the overflow case is over
    // seventy, so a thirteen-mebibyte ceiling separates them without pinning the
    // exact allocation.
    assert!(
        reader.peak_len() < 13 << 20,
        "a {largest} byte frame held {} bytes at peak",
        reader.peak_len()
    );
}
