//! The generation record's encoding and the paging of a build's output.

use views::generation::{pages, Generation, GenerationRecord, PAGE_MAX_BYTES, PAGE_MAX_ROWS};

fn generation(id: u64, version_id: &str) -> Generation {
    Generation {
        id,
        version_id: version_id.to_string(),
    }
}

#[test]
fn every_record_reads_back_as_written() {
    let records = [
        GenerationRecord::default(),
        GenerationRecord {
            serving: Some(generation(0, "bafy-a")),
            ..Default::default()
        },
        GenerationRecord {
            serving: Some(generation(47, "bafy-a")),
            building: Some(generation(2288, "bafy-b")),
            truncated: true,
            truncated_on_demand: false,
        },
        GenerationRecord {
            serving: None,
            building: Some(generation(u64::MAX, "")),
            truncated: true,
            truncated_on_demand: true,
        },
    ];
    for record in records {
        assert_eq!(GenerationRecord::decode(&record.encode()).unwrap(), record);
    }
}

#[test]
fn a_record_cut_short_or_with_trailing_bytes_is_refused() {
    let record = GenerationRecord {
        serving: Some(generation(5, "bafy-a")),
        ..Default::default()
    };
    let bytes = record.encode();
    assert!(GenerationRecord::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(GenerationRecord::decode(&longer).is_err());
    assert!(GenerationRecord::decode(&[]).is_err());
    assert!(GenerationRecord::decode(&[0xf0]).is_err());
}

#[test]
fn pages_cover_every_row_once_within_their_bounds() {
    let rows: Vec<Vec<u8>> = (0..PAGE_MAX_ROWS * 2 + 3).map(|i| vec![0; i % 7]).collect();
    let pages = pages(&rows);
    assert_eq!(pages.len(), 3);
    assert_eq!(pages.first().unwrap().start, 0);
    assert_eq!(pages.last().unwrap().end, rows.len());
    for pair in pages.windows(2) {
        assert_eq!(pair[0].end, pair[1].start);
    }
    assert!(pages.iter().all(|page| page.len() <= PAGE_MAX_ROWS));

    let wide: Vec<Vec<u8>> = (0..3).map(|_| vec![0; PAGE_MAX_BYTES]).collect();
    assert_eq!(pages_of(&wide), vec![0..1, 1..2, 2..3]);
    assert!(pages_of(&[]).is_empty());
}

fn pages_of(rows: &[Vec<u8>]) -> Vec<std::ops::Range<usize>> {
    pages(rows)
}
