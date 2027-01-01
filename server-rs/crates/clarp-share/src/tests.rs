use std::io::{self, Cursor};

use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::*;

const MIB: usize = 1024 * 1024;
const ORIGIN: &str = "https://share.example";

fn bytes(len: usize) -> Vec<u8> {
    let mut state = 7u32;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            state.to_be_bytes()[1]
        })
        .collect()
}

fn artifact(files: &[Vec<u8>]) -> Manifest {
    Manifest {
        version: VERSION,
        kind: "document".into(),
        title: "A made-up plan".into(),
        summary: String::new(),
        version_label: "v2".into(),
        payload: json!({ "content": "# Ærlig talt" })
            .as_object()
            .cloned()
            .unwrap(),
        from_name: "Somebody".into(),
        sent_at: 1_798_761_600_000,
        files: files
            .iter()
            .enumerate()
            .map(|(at, bytes)| File {
                id: format!("file-{at}"),
                name: format!("{at}.bin"),
                content_type: "application/octet-stream".into(),
                bytes: bytes.len() as u64,
                sha256: format!("{:x}", Sha256::digest(bytes)),
            })
            .collect(),
    }
}

fn sealed(link: &Link, files: &[Vec<u8>]) -> Vec<u8> {
    let (manifest, mut out) = (artifact(files), Vec::new());
    seal(
        &link.secrets(),
        &manifest,
        |at| Ok(files[at].as_slice()),
        &mut out,
    )
    .unwrap();
    assert_eq!(Some(out.len() as u64), sealed_len(&manifest));
    out
}

/// The artifact and its files, all of it or none.
fn opened(link: &Link, sealed: &[u8]) -> Result<(Manifest, Vec<Vec<u8>>), Unopened> {
    let mut opened = Opened::new(&link.secrets(), Cursor::new(sealed), sealed.len() as u64)?;
    let manifest = opened.take_manifest();
    let files = files_of(&mut opened)?;
    let from = Cursor::new(sealed);
    let again = manifest.files.clone();
    let mut again = Opened::again(&link.secrets(), from, sealed.len() as u64, again)?;
    assert!(files_of(&mut again)? == files);
    Ok((manifest, files))
}

fn files_of(opened: &mut Opened<Cursor<&[u8]>>) -> Result<Vec<Vec<u8>>, Unopened> {
    let mut files = Vec::new();
    loop {
        let mut file = Vec::new();
        if opened.next_file(&mut file)?.is_none() {
            return Ok(files);
        }
        files.push(file);
    }
}

fn damaged(link: &Link, sealed: &[u8]) -> bool {
    matches!(opened(link, sealed), Err(Unopened::Damaged))
}

#[test]
fn what_was_sealed_comes_out_as_it_was_whatever_its_length() {
    let link = Link::new().unwrap();
    // No file, an empty one, and files that end around the edges of the segments.
    for lens in [
        vec![],
        vec![0],
        vec![1, 0, 3],
        vec![MIB],
        vec![2 * MIB - 1, 5],
        vec![3 * MIB + 17, MIB, 0],
    ] {
        let files: Vec<_> = lens.iter().map(|len| bytes(*len)).collect();
        let (manifest, got) = opened(&link, &sealed(&link, &files)).unwrap();
        assert_eq!(manifest, artifact(&files));
        assert!(got == files, "{lens:?}");
    }
}

#[test]
fn a_last_segment_that_is_exactly_full_is_the_last() {
    let link = Link::new().unwrap();
    let beside = sealed_len(&artifact(&[vec![0; 1_000_000]])).unwrap() - 1_000_000 - 32 - 16;
    // As many digits in the length, so the manifest is as long.
    let full = MIB - usize::try_from(beside).unwrap();
    let files = [bytes(full)];
    let sealed = sealed(&link, &files);
    assert_eq!(sealed.len(), 32 + MIB + 16);
    assert!(opened(&link, &sealed).unwrap().1 == files);
}

#[test]
fn nothing_can_be_changed_cut_added_or_moved() {
    let link = Link::new().unwrap();
    let whole = sealed(&link, &[bytes(3 * MIB)]);
    let segment = MIB + 16;
    for at in [0, 9, 20, 32, 40, 32 + segment, whole.len() - 1] {
        let mut changed = whole.clone();
        changed[at] ^= 1;
        assert!(opened(&link, &changed).is_err(), "byte {at}");
    }
    for len in [
        0,
        31,
        32,
        33,
        32 + segment,
        32 + 2 * segment,
        whole.len() - 1,
    ] {
        assert!(damaged(&link, &whole[..len]), "cut to {len}");
    }
    let mut longer = whole.clone();
    longer.push(0);
    assert!(damaged(&link, &longer));
    let mut moved = whole.clone();
    moved[32 + segment..32 + 3 * segment].rotate_left(segment);
    assert!(damaged(&link, &moved));
}

#[test]
fn another_link_does_not_open_it_also_not_one_with_the_same_key() {
    let link = Link::new().unwrap();
    let sealed = sealed(&link, &[bytes(10)]);
    assert!(damaged(&Link::new().unwrap(), &sealed));
    let said = link.expose(ORIGIN);
    let (_, key) = said.split_once('#').unwrap();
    let same_key = format!("{ORIGIN}/s/{}#{key}", "a".repeat(22));
    assert!(damaged(&Link::read(&same_key, &[ORIGIN]).unwrap(), &sealed));
}

#[test]
fn sealing_twice_shares_no_bytes() {
    let link = Link::new().unwrap();
    let (one, two) = (sealed(&link, &[bytes(64)]), sealed(&link, &[bytes(64)]));
    assert_ne!(one[16..32], two[16..32]);
    assert_ne!(one[32..64], two[32..64]);
}

#[test]
fn a_file_that_changed_since_is_not_sealed() {
    let (link, told) = (Link::new().unwrap(), artifact(&[bytes(5), bytes(9)]));
    for now in [bytes(8), bytes(10), vec![0; 9]] {
        let files = [bytes(5), now];
        let end = seal(
            &link.secrets(),
            &told,
            |at| Ok(files[at].as_slice()),
            io::sink(),
        );
        assert!(matches!(end, Err(Unsealed::Changed(1))), "{end:?}");
    }
}

#[test]
fn a_file_named_twice_is_not_sealed() {
    let mut told = artifact(&[bytes(5), bytes(9)]);
    told.files[1].id = told.files[0].id.clone();
    let end = seal(
        &Link::new().unwrap().secrets(),
        &told,
        |_| Ok(io::empty()),
        io::sink(),
    );
    assert!(matches!(end, Err(Unsealed::Manifest)));
    assert_eq!(sealed_len(&told), None);
}

/// Whoever sends their own is never refused for how much it is, and whoever gets it is asked first.
#[test]
fn a_very_large_manifest_is_sealed_and_weighed_before_it_is_opened() {
    let weight = |link: &Link, sealed: &[u8]| {
        weigh(&link.secrets(), Cursor::new(sealed), sealed.len() as u64).unwrap()
    };
    let mut many = artifact(&[]);
    many.payload
        .insert("rows".into(), vec![json!(0); 600_000].into());
    let mut long = artifact(&[]);
    long.payload
        .insert("content".into(), "x".repeat(33 * 1024 * 1024).into());
    for (told, large) in [(artifact(&[]), false), (many, true), (long, true)] {
        let (link, mut out) = (Link::new().unwrap(), Vec::new());
        let none = |_| Ok(io::empty());
        seal(&link.secrets(), &told, none, &mut out).unwrap();
        assert_eq!(Some(out.len() as u64), sealed_len(&told));
        let weight = weight(&link, &out);
        assert_eq!(weight.is_large(), large, "{weight:?}");
        let said = serde_json::to_vec(&told).unwrap();
        assert_eq!(weight.bytes, said.len() as u64);
        assert!(opened(&link, &out).unwrap().0 == told);
    }
    // Signs in a text are no values, also behind a quote in it.
    let mut text = artifact(&[]);
    let content = format!("\\\"{}", "[,:{".repeat(200_000));
    text.payload.insert("content".into(), content.into());
    let (link, mut out) = (Link::new().unwrap(), Vec::new());
    seal(&link.secrets(), &text, |_| Ok(io::empty()), &mut out).unwrap();
    assert!(!weight(&link, &out).is_large());
}

#[test]
fn an_artifact_of_many_files_goes_and_comes() {
    let files = vec![vec![7]; 3_000];
    let link = Link::new().unwrap();
    assert!(opened(&link, &sealed(&link, &files)).unwrap().1 == files);
}

#[test]
fn what_is_no_manifest_is_damaged() {
    let link = Link::new().unwrap();
    let whole = serde_json::to_vec(&artifact(&[])).unwrap();
    for said in [
        &b"{}"[..],
        b"",
        &whole[..whole.len() - 1],
        &[&whole[..], b"{}"].concat(),
    ] {
        let mut out = Vec::new();
        crate::seal::seal_any(&link.secrets(), said, &mut out).unwrap();
        assert!(damaged(&link, &out));
    }
}

#[test]
fn a_newer_form_says_so() {
    let link = Link::new().unwrap();
    let mut newer = sealed(&link, &[]);
    newer[11] = 2;
    assert!(matches!(opened(&link, &newer), Err(Unopened::Newer)));
}

#[test]
fn a_link_is_read_as_it_was_written_from_the_page_and_from_a_sentence() {
    let link = Link::new().unwrap();
    let said = link.expose(&format!("{ORIGIN}/"));
    let (place, key) = said.split_once('#').unwrap();
    assert_eq!(place, format!("{ORIGIN}/s/{}", link.id()));
    assert_eq!((link.id().len(), key.len()), (22, 43));
    for text in [
        said.clone(),
        format!("  {said}.\n"),
        format!("pod://share/{}#{key}", link.id()),
    ] {
        assert_eq!(
            Link::read(&text, &["https://old.example", ORIGIN]),
            Ok(link.clone())
        );
    }
}

#[test]
fn what_is_no_link_says_why() {
    let said = Link::new().unwrap().expose(ORIGIN);
    let why = |text: &str| Link::read(text, &[ORIGIN]).unwrap_err();
    assert_eq!(why(&said[..said.len() - 1]), NotALink::Cut);
    assert_eq!(why(&format!("{said}a")), NotALink::Cut);
    assert_eq!(why(said.split_once('#').unwrap().0), NotALink::Cut);
    let elsewhere = said.replace("share.example", "share.example.other");
    assert_eq!(why(&elsewhere), NotALink::Elsewhere);
    for other in [
        "",
        "hello",
        "https://share.example/",
        "https://share.example/s/short#k",
    ] {
        assert_eq!(why(other), NotALink::Other, "{other}");
    }
}

#[test]
fn a_claim_is_the_same_each_time_and_says_nothing_of_the_key() {
    let link = Link::new().unwrap();
    let claim = link.secrets().claim().unwrap();
    assert_eq!(claim, link.secrets().claim().unwrap());
    assert_eq!(Token::kept(claim.expose()), Some(claim.clone()));
    assert!(!link.expose(ORIGIN).contains(claim.expose()));
    assert_ne!(claim, Link::new().unwrap().secrets().claim().unwrap());
    assert_eq!(claim.hash(), hash(claim.expose()));
}

/// What other Hosts sealed must open here for as long as links live, so the form is held to
/// bytes that were written once.
#[test]
fn the_keys_made_from_a_link_stay_the_same() {
    let link = Link::read(
        &format!("{ORIGIN}/s/{}#{}", "A".repeat(22), "b".repeat(43)),
        &[ORIGIN],
    )
    .unwrap();
    assert_eq!(
        link.secrets().claim().unwrap().expose(),
        "S47VMSmgYGsI3URT5WStO6ElNMGI32WwMNnKDimWssP"
    );
}

#[test]
fn printing_a_secret_shows_none() {
    let link = Link::new().unwrap();
    let said = link.expose(ORIGIN);
    let key = said.split_once('#').unwrap().1;
    assert!(!format!("{link:?}").contains(key));
    let token = Token::new().unwrap();
    assert!(!format!("{token:?}").contains(token.expose()));
}
