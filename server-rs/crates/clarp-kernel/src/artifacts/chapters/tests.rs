use super::*;

/// A book in one file, as it is kept.
fn kept(chapters: Value) -> Result<Map<String, Value>, String> {
    let mut payload = Map::new();
    payload.insert("url".into(), json!("/media/book"));
    payload.insert("chapters".into(), chapters);
    again(payload)
}

fn again(mut payload: Map<String, Value>) -> Result<Map<String, Value>, String> {
    normalize(
        "audio",
        &mut payload,
        Files::Published(&MediaBook::default()),
    )
    .map_err(|why| {
        assert_eq!(why.why, Why::BadRequest);
        why.message
    })?;
    Ok(payload)
}

#[test]
fn a_tree_and_a_levelled_list_are_kept_as_the_same_list() {
    let tree = kept(json!([
        {"title": "Part II", "start_ms": 0, "duration_ms": 3_000, "children": [
            {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "children": [
                {"title": "1.1", "start_ms": 128_000}, {"title": "1.2", "start_ms": 320_000}
            ]},
            {"title": "2.", "start_ms": 358_000}
        ]},
        {"title": "Part III", "start_ms": 400_000}
    ]))
    .unwrap();
    let shape: Vec<_> = tree["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["index"].clone(),
                c["level"].clone(),
                c.get("parent_index").cloned(),
            )
        })
        .collect();
    assert_eq!(
        json!(shape),
        json!([
            [0, 0, null],
            [1, 1, 0],
            [2, 2, 1],
            [3, 2, 1],
            [4, 1, 0],
            [5, 0, null]
        ])
    );
    assert!(tree["chapters"][0].get("children").is_none());
    assert!(!tree.contains_key(AUDIO_SECTIONS));
    let flat = kept(json!([
        {"title": "Part II", "start_ms": 0, "duration_ms": 3_000},
        {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "level": 1},
        {"title": "1.1", "start_ms": 128_000, "level": 2, "parent_index": 1},
        {"title": "1.2", "start_ms": 320_000, "level": 2},
        {"title": "2.", "start_ms": 358_000, "level": 1, "parent_index": 0},
        {"title": "Part III", "start_ms": 400_000, "level": 0, "parent_index": null}
    ]))
    .unwrap();
    assert_eq!(flat, tree);
    assert_eq!(again(tree.clone()).unwrap(), tree);
    // A book without layers says nothing of them.
    let plain = kept(json!([{"title": "One", "start_ms": 0, "level": 0}])).unwrap();
    assert_eq!(
        plain["chapters"],
        json!([{"index": 0, "title": "One", "start_ms": 0}])
    );
}

#[test]
fn headings_stand_beside_the_chapters_and_come_back_as_sent() {
    let play = json!([
        {"title": "Act I", "children": [
            {"title": "Scene 1", "is_section": true, "children": [
                {"title": "Part 1", "start_ms": 0, "duration_ms": 1_000},
                {"title": "Part 2", "start_ms": 1_000, "duration_ms": 500}
            ]},
            {"title": "Scene 2", "start_ms": 1_500, "duration_ms": 700}
        ]},
        {"title": "Act II", "start_ms": 2_200, "end_ms": 9_000, "children": [
            {"title": "Scene 1", "start_ms": 2_200}
        ]}
    ]);
    let play = kept(play).unwrap();
    assert_eq!(
        play[AUDIO_SECTIONS],
        json!([
            {"index": 0, "title": "Act I", "level": 0, "first_chapter_index": 0,
             "chapter_count": 3, "duration_ms": 2_200},
            {"index": 1, "title": "Scene 1", "level": 1, "parent_section_index": 0,
             "first_chapter_index": 0, "chapter_count": 2, "duration_ms": 1_500},
            {"index": 2, "title": "Act II", "level": 0, "first_chapter_index": 3, "chapter_count": 1}
        ])
    );
    assert_eq!(play["chapters"].as_array().unwrap().len(), 4);
    assert_eq!(
        play["chapters"][2],
        json!({"index": 2, "title": "Scene 2", "level": 1, "parent_section_index": 0,
            "start_ms": 1_500, "duration_ms": 700})
    );
    assert_eq!(again(play.clone()).unwrap(), play);
    let flat = kept(json!([
        {"title": "Act I", "is_section": true},
        {"title": "Scene 1", "level": 1, "is_section": true, "parent_index": 0},
        {"title": "Part 1", "level": 2, "start_ms": 0, "duration_ms": 1_000, "parent_index": 1},
        {"title": "Part 2", "level": 2, "start_ms": 1_000, "duration_ms": 500},
        {"title": "Scene 2", "level": 1, "start_ms": 1_500, "duration_ms": 700},
        {"title": "Act II", "start_ms": 0, "duration_ms": 0},
        {"title": "Scene 1", "level": 1, "start_ms": 2_200}
    ]))
    .unwrap();
    assert_eq!(flat, play);
}

#[test]
fn a_chapter_given_the_length_of_all_below_it_keeps_its_own_part() {
    let book = kept(json!([
        {"title": "Part", "start_ms": 0, "end_ms": 60_000, "children": [
            {"title": "One", "start_ms": 5_000, "duration_ms": 55_000}
        ]}
    ]))
    .unwrap();
    assert_eq!(book["chapters"][0]["duration_ms"], 5_000);
    assert_eq!(book["chapters"][0]["end_ms"], 5_000);
    assert_eq!(again(book.clone()).unwrap(), book);
}

#[test]
fn layers_that_do_not_follow_are_refused() {
    let one = |level: Value| json!({"title": "A", "start_ms": 0, "level": level});
    let leaf = json!({"title": "A", "start_ms": 0});
    let under = |child: Value| json!({"title": "A", "start_ms": 0, "children": [child]});
    for (chapters, says) in [
        (json!([one(json!(3))]), "at most 3 layers"),
        (json!([one(json!(-1))]), "level must be 0, 1 or 2"),
        (json!([one(json!("1"))]), "level must be 0, 1 or 2"),
        (
            json!([one(json!(1))]),
            "chapters[0].level is 1, but no level 0",
        ),
        (
            json!([one(json!(0)), one(json!(2))]),
            "chapters[1].level is 2, but no level 1",
        ),
        (
            json!([under(under(under(leaf.clone())))]),
            "at most 3 layers",
        ),
        (
            json!([under(one(json!(0)))]),
            "chapters[0].children[0].level",
        ),
        (
            json!([under(json!({"title": "", "start_ms": 0}))]),
            "chapters[0].children[0].title",
        ),
        (
            json!([{"title": "A", "start_ms": 0, "children": {}}]),
            "children",
        ),
        (
            json!([{"title": "A", "is_section": true}]),
            "no chapter under it",
        ),
        (json!([{"title": "A", "is_section": 1}]), "is_section"),
        (
            json!([{"title": "A", "is_section": true, "url": "/media/a", "children": [leaf]}]),
            "cannot have a url",
        ),
        (
            json!([leaf, {"title": "B", "start_ms": 1, "level": 1, "parent_index": 1}]),
            "parent_index",
        ),
        (
            json!([leaf, {"title": "B", "start_ms": 1, "parent_index": 0}]),
            "parent_index",
        ),
    ] {
        let why = kept(chapters.clone()).expect_err(&chapters.to_string());
        assert!(why.contains(says), "{why:?} does not say {says:?}");
    }
    // As many as the book has, each under its whole title.
    let title = "é".repeat(1_000);
    let many = vec![json!({"title": title, "start_ms": 0}); 1_200];
    let whole = kept(json!(many)).unwrap();
    let rows = whole["chapters"].as_array().unwrap();
    assert_eq!((rows.len(), &rows[1_199]["title"]), (1_200, &json!(title)));
    for (sections, says) in [
        (json!({}), "must be an array"),
        (
            json!([{"title": "A", "first_chapter_index": 1}]),
            "first_chapter_index",
        ),
        (
            json!([{"title": "A", "first_chapter_index": 0}]),
            "no chapter under it",
        ),
    ] {
        let mut payload = Map::new();
        payload.insert("chapters".into(), json!([leaf]));
        payload.insert(AUDIO_SECTIONS.into(), sections);
        let why = again(payload).unwrap_err();
        assert!(why.contains(says), "{why:?} does not say {says:?}");
    }
}
