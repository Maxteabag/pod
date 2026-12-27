use clarp_presenter::artifact_panel::read_cited_file;

#[test]
fn a_cited_file_is_read_only_when_it_is_a_regular_file_and_only_its_start() {
    let dir = std::env::temp_dir().join(format!("clarp-cited-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let small = read_cited_file(&write("a.rs", b"fn a() {}\n")).unwrap();
    assert_eq!(small.text, "fn a() {}\n");
    assert!(!small.misses(None) && !small.misses(Some((90, 90))), "all of it is there");
    assert_eq!(read_cited_file(&write("a.bin", b"\xff\xfe\x00")), None);
    assert_eq!(read_cited_file(&dir.join("gone.rs")), None);
    assert_eq!(read_cited_file(&dir), None, "a folder");
    #[cfg(unix)]
    assert_eq!(read_cited_file(std::path::Path::new("/dev/zero")), None, "a device has no end");
    // One byte, then two-byte letters: the limit falls inside a letter.
    let long = format!("a{}", "ø".repeat(200 * 1024));
    let shown = read_cited_file(&write("long.md", long.as_bytes())).unwrap();
    assert_eq!(shown.text.len(), 256 * 1024 - 1);
    assert!(long.starts_with(&shown.text));
    assert!(shown.misses(None));
    let lines = "line\n".repeat(100 * 1024);
    let shown = read_cited_file(&write("long.txt", lines.as_bytes())).unwrap();
    assert!(shown.misses(None) && shown.misses(Some((90_000, 90_002))));
    assert!(!shown.misses(Some((3, 9))), "the cited lines are all shown");
    let exact = read_cited_file(&write("exact.txt", &vec![b'a'; 256 * 1024])).unwrap();
    assert!(!exact.cut && exact.text.len() == 256 * 1024, "nothing is left out");
    std::fs::remove_dir_all(dir).ok();
}
