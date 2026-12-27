use super::*;

#[test]
fn concat_list_line_escapes_single_quotes() {
    let line = concat_list_line(FsPath::new("/tmp/o'reilly/seg_00000.m4a"));
    assert_eq!(
        line.ok().as_deref(),
        Some("file '/tmp/o'\\''reilly/seg_00000.m4a'\n")
    );
}
