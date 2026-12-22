use super::*;

#[test]
fn concat_list_line_escapes_single_quotes() {
    let line = concat_list_line(FsPath::new("/tmp/o'reilly/seg_00000.m4a"));
    assert_eq!(
        line.ok().as_deref(),
        Some("file '/tmp/o'\\''reilly/seg_00000.m4a'\n")
    );
}

#[test]
fn chunk_filename_pads_sequence_to_five_digits() {
    assert_eq!(chunk_filename(0, "m4a"), "seg_00000.m4a");
    assert_eq!(chunk_filename(42, "m4a"), "seg_00042.m4a");
    assert_eq!(chunk_filename(123456, "m4a"), "seg_123456.m4a");
}

#[test]
fn summarize_chunks_aggregates_seqs_duration_and_bytes() {
    let rows = vec![
        ChunkRow {
            seq: 0,
            bytes: 1000,
            duration_ms: 30_000,
            filename: "seg_00000.m4a".into(),
        },
        ChunkRow {
            seq: 2,
            bytes: 2500,
            duration_ms: 15_000,
            filename: "seg_00002.m4a".into(),
        },
    ];
    let summary = summarize_chunks(&rows);
    assert_eq!(summary.received_seqs, vec![0, 2]);
    assert_eq!(summary.total_duration_ms, 45_000);
    assert_eq!(summary.total_bytes, 3500);
}
