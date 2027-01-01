use clarp_engine::Hydration;
use clarp_presenter::artifact_panel::{PanelRoute, artifact_summary, overview_facts, panel_route_for_artifact};
use clarp_presenter::artifacts::{has_artifact_detail, project_artifact_detail};
use serde_json::{Value, json};

#[test]
fn routing_uses_the_same_shapes_as_the_detail_viewer() {
    use PanelRoute::{ImageFile, Pdf, Report, Summary};

    for (row, expected_detail, route) in [
        (json!(null), false, Summary),
        (json!({"type": 12}), false, Summary),
        (json!({"type":"plan", "plan":[]}), false, Summary),
        (json!({"type":"plan", "plan":{}}), true, Report),
        (json!({"type":"plan", "has_plan":true}), false, Report),
        (json!({"type":"data", "columns":"name"}), false, Summary),
        (json!({"type":"data", "columns":[]}), false, Summary),
        (json!({"type":"data", "columns":[null]}), true, Report),
        (json!({"type":"code_change"}), true, Report),
        (json!({"type":"release"}), true, Report),
        (json!({"type":"research"}), true, Summary),
        (json!({"type":"research", "content":"notes"}), true, Report),
        (json!({"type":"document", "content":"  "}), false, Summary),
        (json!({"type":"document", "content":"<svg/>"}), false, Report),
        (json!({"type":"html_form", "content_omitted":{"reason":"summary"}}), false, Report),
        (json!({"type":"file", "url":"/media/a.pdf?rev=1"}), false, Pdf),
        (json!({"type":"file", "file_name":"img.WEBP"}), false, ImageFile),
    ] {
        let available = has_artifact_detail(&row);
        assert_eq!(available, expected_detail, "{row}");
        for state in [Hydration::Ready, Hydration::Omitted, Hydration::Failed("offline".into())] {
            let detail = project_artifact_detail(&row, "id", state, None, |_| false);
            assert_eq!(available, detail.is_some(), "{row}");
        }
        assert_eq!(panel_route_for_artifact(&row, available), route, "{row}");
    }
}

#[test]
fn canvas_routes_media_documents_and_binary_attachments() {
    use clarp_presenter::artifact_panel::MediaKind::{Audio, Html, Image, Markdown, Text, Video};
    use PanelRoute::{Form, ImageFile, Media, Pdf, Report, Summary};

    for (row, route) in [
        (json!({"type":"file","mime_type":"video/mp4","title":"Rimfrostskraft-kort-v33.mp4"}), Media(Video)),
        (json!({"type":"file","mime_type":"VIDEO/QUICKTIME; codecs=avc1"}), Media(Video)),
        (json!({"type":"file","mime_type":"application/octet-stream","url":"/media/a.MKV?v=1#t=2"}), Media(Video)),
        (json!({"type":"story","file_name":"excerpt.m4v"}), Media(Video)),
        (json!({"type":"video"}), Media(Video)),
        (json!({"type":"audio"}), Media(Audio)),
        (json!({"type":"podcast"}), Media(Audio)),
        (json!({"type":"file","mime_type":"audio/mpeg"}), Media(Audio)),
        (json!({"type":"file","file_name":"voice.opus"}), Media(Audio)),
        (json!({"type":"pdf"}), Pdf),
        (json!({"type":"file","mime_type":"application/pdf"}), Pdf),
        (json!({"type":"file","mime_type":"image/png"}), ImageFile),
        (json!({"type":"image","mime_type":"image/webp"}), ImageFile),
        (json!({"type":"file","mime_type":"image/svg+xml"}), Media(Image)),
        (json!({"type":"file","mime_type":"image/gif"}), Media(Image)),
        (json!({"type":"file","mime_type":"text/html"}), Media(Html)),
        (json!({"type":"html_form","content":"<form>hello</form>"}), Report),
        (json!({"type":"html_report","content":"<html><h1>Report</h1></html>"}), Report),
        (json!({"type":"report","content":"# Report"}), Report),
        (json!({"type":"render_spec","catalog":"clarp.form"}), Form),
        (json!({"type":"document","content":"# Report"}), Report),
        (json!({"type":"file","file_name":"readme.md"}), Media(Markdown)),
        (json!({"type":"file","mime_type":"text/plain"}), Media(Text)),
        (json!({"type":"file","mime_type":"application/json"}), Media(Text)),
        (json!({"type":"file","file_name":"metrics.csv"}), Media(Text)),
        (json!({"type":"file","file_name":"change.diff"}), Media(Text)),
        (json!({"type":"file","file_name":"archive.zip"}), Summary),
    ] {
        assert_eq!(panel_route_for_artifact(&row, has_artifact_detail(&row)), route, "{row}");
    }
}

#[test]
fn switcher_is_scoped_and_skips_missing_ids_for_navigation() {
    use clarp_presenter::artifact_panel::{project_panel_artifacts, session_artifacts};
    let rows = [
        json!({"session":"s","artifact_id":"a","title":"local"}),
        json!({"session":"@peer/s","type":"document"}),
        json!({"session":"@peer/s","artifact_id":"a","title":"peer"}),
        json!({"session":"","artifact_id":"stray"}),
        json!({"session":"@peer/s","artifact_id":"b","type":"file","file_name":"øabc"}),
    ];
    let vm = project_panel_artifacts(session_artifacts(&rows, "@peer/s"), "a");
    assert_eq!(vm.ids, ["a", "b"]);
    assert_eq!(vm.items[0].title, "peer");
    assert_eq!(vm.items[1].kind, "File");
    assert_eq!(vm.current_index, 0);
    assert!(vm.items[vm.current_index as usize].active);
    assert_eq!(session_artifacts(&rows, "").count(), 0);
}

#[test]
fn switcher_invalidates_for_display_inputs_and_ignores_body_only_changes() {
    use clarp_presenter::artifact_panel::list_fingerprint;
    let key = |row| list_fingerprint("s", "id", &[row]);
    let file = json!({"artifact_id":"id", "type":"file", "url":"/media/a?private=123"});
    let first = key(file.clone());
    assert!(!first.contains("private"));
    for (field, value) in [
        ("mime_type", "image/jpeg"),
        ("url", "/media/a.pdf"),
        ("subtitle", "new"),
        ("description", "new"),
        ("status", "ready"),
    ] {
        let mut changed = file.clone();
        changed[field] = json!(value);
        assert_ne!(key(changed), first, "{field}");
    }

    let mut form = json!({"artifact_id":"id", "type":"html_form", "content":"A"});
    let original = key(form.clone());
    form["content"] = json!("B");
    assert_eq!(key(form.clone()), original);
    form["payload"] = json!({"mode":"report"});
    assert_ne!(key(form), original);
    assert_ne!(
        key(json!({"artifact_id":"x\u{1e}Y","type":"Z","title":"t"})),
        key(json!({"artifact_id":"x","type":"Y","title":"Z\u{1e}t"}))
    );
}

#[test]
fn broken_links_do_not_hide_bare_citations_or_change_fence_state() {
    use clarp_presenter::artifact_panel::extract_citations;
    let body = "~~~\nhttps://ignored.example/\n~~~\n\
                [[[unfinished https://first.example/\n\
                [no closer](file:///tmp/notes#L4\n\
                [title](https://last.example/)";
    let sources = extract_citations(body);
    let targets: Vec<_> = sources.iter().map(|c| c.target.as_str()).collect();
    assert_eq!(targets, ["https://first.example/", "file:///tmp/notes#L4", "https://last.example/"]);
    assert_eq!(sources[2].title, "title");
}

#[test]
fn canvas_diff_keeps_context_and_pairs_repeated_lines_in_walk_order() {
    use clarp_presenter::artifact_panel::compute_unified_diff;
    let old = "zero\none\ntwo\nthree\nk\nk";
    let new = "zero\none\ntwo\nthree\na\nk\nk\nk";
    let (lines, added, removed) = compute_unified_diff(old, new);
    let actual: Vec<_> = lines.iter().map(|l| (l.kind, l.line_no.as_str(), l.text.as_str())).collect();
    assert_eq!((added, removed), (2, 0));
    assert_eq!(actual, [
        ("hunk", "", "@@ -3 +3 @@"),
        ("ctx", "3", "  two"),
        ("ctx", "4", "  three"),
        ("add", "5", "+ a"),
        ("ctx", "6", "  k"),
        ("ctx", "7", "  k"),
        ("add", "8", "+ k"),
    ]);
    assert_eq!(compute_unified_diff("a\r\nb\n", "a\nb"), (vec![], 0, 0));
    let prefix = "shared\n".repeat(499);
    let original = format!("{prefix}old");
    let (at_limit, _, _) = compute_unified_diff(&original, &format!("{prefix}new"));
    assert_eq!(at_limit[0].text, "@@ -498 +498 @@");
    let (above_limit, _, _) = compute_unified_diff(&original, &format!("{prefix}new\nmore"));
    assert_eq!(above_limit[0].text, "@@ -500,1 +500,2 @@");
}

#[test]
fn table_card_counts_all_rows_and_detail_says_how_many_it_leaves_out() {
    use clarp_presenter::artifacts::{project_artifact_card, table};
    let rows: Vec<_> = (1..=501).map(|i| json!([format!("item | {i}"), i])).collect();
    let data = json!({"type":"data","columns":["name","value"],"rows":rows});
    let card = project_artifact_card(&data, |_| false);
    assert_eq!(card.first_row, ["item | 1", "1"]);
    assert!(card.rows_count.contains("501"));
    assert_eq!(table(&data).unwrap().1.len(), 501);
    let detail = project_artifact_detail(&data, "id", Hydration::Ready, None, |_| false).unwrap();
    assert!(detail["summary"].as_str().unwrap().contains(&card.rows_count));
    let body = detail["body"].as_str().unwrap();
    // The rows left out are counted, not dropped without a word.
    assert!(body.ends_with("| item \\| 500 | 500 |\n\n+1 more"), "{}", &body[body.len() - 60..]);
    assert_eq!(body.lines().count(), 504);
    let whole = json!({"type":"data","columns":["name"],"rows":vec![json!(["row"]); 500]});
    let whole = project_artifact_detail(&whole, "id", Hydration::Ready, None, |_| false).unwrap();
    assert!(whole["body"].as_str().unwrap().ends_with("| row |"));
}

#[test]
fn code_detail_preserves_diff_and_source_link_with_the_requested_id() {
    let row = json!({
        "type":"code_change", "artifact_id":"row", "diff":"-π\n+β\n\n",
        "source_url":"https://example.org/source", "title":"Changes"
    });
    let detail = project_artifact_detail(&row, "selected", Hydration::Ready, None, |_| false).unwrap();
    assert_eq!(detail["artifact_id"], "selected");
    assert_eq!(detail["title"], "Changes");
    assert_eq!(detail["type"], "code_change");
    assert_eq!(detail["isHtml"], false);
    assert_eq!(detail["converted"], true);
    let body = detail["body"].as_str().unwrap();
    assert!(body.starts_with("```diff\n-π\n+β\n```\n\n["));
    assert!(body.ends_with("](https://example.org/source)"));
}

/// The list of sources is the viewer's. Whoever changes the text changes what
/// was written, which has no such list.
#[test]
fn research_keeps_its_own_words_apart_from_the_list_of_its_sources() {
    let detail_of = |content: &str, beside: Value| {
        let row = json!({
            "type":"research", "artifact_id":"herons", "content":content, "beside": beside,
            "sources":[{"title":"Lake book", "url":"https://example.test/lake"}]
        });
        let report = clarp_core::text::report_for_artifact(std::slice::from_ref(&row), "herons", "");
        project_artifact_detail(&row, "herons", Hydration::Ready, report, |_| false).unwrap()
    };
    let detail = |content: &str| detail_of(content, Value::Null);
    let words = "## Findings\n\nMostly fish.";
    let read = detail(words);
    assert_eq!(read["rawSource"], words);
    let body = read["body"].as_str().unwrap();
    assert!(body.starts_with(&format!("{words}\n\n## ")) && body.ends_with("- [Lake book](https://example.test/lake)"), "{body}");
    // Neither is the file that its organization keeps beside it part of it.
    let read = detail_of(words, json!({"url": "/v1/media/med_1", "link": "[counts.csv](/v1/media/med_1)"}));
    assert_eq!(read["rawSource"], words);
    let body = read["body"].as_str().unwrap();
    assert!(body.starts_with(&format!("{words}\n\n[counts.csv](/v1/media/med_1)\n\n## ")), "{body}");
    // A page is only looked at.
    let page = detail("<!doctype html><html><body><p>Mostly fish.</p></body></html>");
    assert_eq!((&page["isHtml"], page.get("rawSource")), (&json!(true), None));
}

#[test]
fn document_preview_clips_the_finished_markdown_and_separator_by_character() {
    use clarp_presenter::artifacts::{preview_text, project_artifact_card};
    for size in [0, 596, 597, 598, 599, 600, 601] {
        let body = format!("{}\n\n# [Link](https://example.org)\n\n```\nignored", "😀".repeat(size));
        let card = project_artifact_card(&json!({"type":"document","content":body}), |_| false);
        let expected = if size == 0 { "Link".into() } else { format!("{}, Link", "😀".repeat(size)) };
        assert_eq!(preview_text(&body), expected);
        assert_eq!(card.preview, expected.chars().take(600).collect::<String>());
    }
}

#[test]
fn one_replacement_matches_repeated_lines_before_the_addition() {
    use clarp_presenter::artifact_panel::compute_unified_diff;
    let (lines, added, removed) = compute_unified_diff("a\nx\nx\nz", "x\nx\nx\nz");
    assert_eq!((added, removed), (1, 1));
    let changes: Vec<_> = lines.iter().filter(|row| matches!(row.kind, "del" | "add"))
        .map(|row| (row.line_no.as_str(), row.text.as_str())).collect();
    assert_eq!(changes, [("1", "- a"), ("3", "+ x")]);
}

#[test]
fn duplicate_links_keep_the_first_title_and_exact_target() {
    use clarp_presenter::artifact_panel::extract_citations;
    let sources = extract_citations(
        "[First](https://example.org/S?q=1) [Again](https://example.org/S?q=1)\n\
         https://example.org/S?q=1. https://example.org/s?q=1 https://example.org/S?q=2.",
    );
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0].title, "First");
    assert_eq!(sources[0].target, "https://example.org/S?q=1");
    assert_eq!(sources[1].target, "https://example.org/s?q=1");
    assert_eq!(sources[2].target, "https://example.org/S?q=2");
}

#[test]
fn report_classification_keeps_interactive_forms_separate() {
    use clarp_presenter::artifacts::is_report;
    let schema = json!({"properties":{"reply":{"type":"string"}}, "additionalProperties":false});
    let form = json!({"type":"html_form","answer_schema":schema,"connect_origins":["https://example.org"]});
    assert!(!is_report(&form));
    assert!(!is_report(&json!({"answer_schema":[],"read_only":"yes"})));
    assert!(is_report(&json!({"answer_schema":{"properties":{}}})));
    assert!(is_report(&json!({"answer_schema":{"additionalProperties":false}})));
    assert!(is_report(&json!({"answer_schema":schema, "read_only":true})));
}

#[test]
fn file_badges_check_the_first_query_boundary_and_keep_pdf_priority() {
    use clarp_presenter::artifact_panel::{is_image_file_artifact, is_pdf_artifact, kind_badge};
    for n in [0, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 4096, 65536] {
        let row = json!({"type":"file","url":format!("/{}🎵.JpG?download=1?.pdf","a".repeat(n))});
        assert_eq!(kind_badge(&row), "Image");
        let other = json!({"type":"file","url":format!("/{}ø.PDF?token=x.jpg","a".repeat(n)),
                           "mime_type":"IMAGE/JPEG"});
        assert!(is_image_file_artifact(&other) && is_pdf_artifact(&other));
        assert_eq!(kind_badge(&other), "PDF");
    }
}

#[test]
fn explicit_targets_keep_punctuation_but_bare_links_trim_prose() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;

    let body = "[Go]( https://example.org/a! ) [Again](https://example.org/a!) \
                [](http://example.org/b?,.:;) [File](file:///tmp/ø!) \
                https://example.org/a! file:///tmp/ø.";
    let sources = extract_citations(body);
    let targets: Vec<_> = sources.iter().map(|c| c.target.as_str()).collect();
    assert_eq!(
        targets,
        [
            "https://example.org/a!",
            "http://example.org/b?,.:;",
            "file:///tmp/ø!",
            "https://example.org/a",
            "file:///tmp/ø",
        ]
    );
    assert_eq!(sources[0].title, "Go");
    assert_eq!(extract_markdown_links(body).as_slice(), &targets[..2]);
}

#[test]
fn dense_links_keep_first_titles_scheme_order_and_unicode_snippets() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;
    use std::fmt::Write;

    let mut body = format!("# {} file:///tmp/a http://bare.org/ ", "🎵".repeat(131));
    let mut expected = Vec::new();
    for i in 0..256 {
        let scheme = if i % 2 == 0 { "http" } else { "https" };
        let url = format!("{scheme}://example.org/{i}?next=https://inner.org/{i}");
        write!(body, "[{i}]({url})[dup]({url}) ").unwrap();
        expected.push(url);
    }
    body.push_str("[repeat](http://example.org/0?next=https://inner.org/0) https://bare.org/.");
    assert_eq!(extract_markdown_links(&body), expected);
    expected.extend(["https://bare.org/", "http://bare.org/", "file:///tmp/a"].map(str::to_owned));
    let sources = extract_citations(&body);
    let snippet = format!("{}...", "🎵".repeat(127));
    assert_eq!(sources.len(), expected.len());
    for (i, (source, target)) in sources.iter().zip(expected).enumerate() {
        assert_eq!(source.target, target);
        assert_eq!(source.snippet, snippet);
        if i < 256 {
            assert_eq!(source.title, i.to_string());
        }
    }
}

#[test]
fn malformed_openers_preserve_fallback_and_shared_closing_delimiter() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;

    assert!(extract_markdown_links("[]() [x]ø ]").is_empty());
    let body = format!(
        "[bad](ftp://x [ok](https://example.org/good) {}https://bare.org/!",
        "[broken](".repeat(512)
    );
    assert_eq!(extract_markdown_links(&body), ["https://example.org/good"]);
    let sources = extract_citations(&body);
    let targets: Vec<_> = sources.iter().map(|c| c.target.as_str()).collect();
    assert_eq!(targets, ["https://example.org/good", "https://bare.org/"]);
}

#[test]
fn citation_snippets_keep_exactly_130_characters_and_reset_per_line() {
    use clarp_presenter::artifact_panel::extract_citations;
    let line = format!("{} file:///a", "ø".repeat(120));
    assert_eq!(line.chars().count(), 130);
    let body = format!("- {line}\n{line}b\nfile:///c");
    let sources = extract_citations(&body);
    assert_eq!(sources[0].snippet, line);
    let prefix: String = line.chars().take(127).collect();
    assert_eq!(sources[1].snippet, format!("{prefix}..."));
    assert_eq!(sources[2].snippet, "file:///c");
}

#[test]
fn balanced_and_escaped_links_share_targets_and_keep_source_offsets() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;

    let body = concat!(
        r"🎵 [初]( https://例.example/å_(a(b))!? )",
        r"[同](https://例.example/å_\(a\(b\)\)!?)",
        r"[右](https://example.org/a\)尾?next=http://inside.example/)",
        r"[左](https://example.org/\(ø)",
        r"[even](http://example.org/end\\)",
        r"[odd](http://example.org/a\\\)b)",
        r"[fil](file:///tmp/合同(例).rs#L12-L20) https://bare.example/.",
    );
    let web = [
        "https://例.example/å_(a(b))!?",
        "https://example.org/a)尾?next=http://inside.example/",
        "https://example.org/(ø",
        "http://example.org/end\\",
        r"http://example.org/a\)b",
    ];
    assert_eq!(extract_markdown_links(body), web);
    let sources = extract_citations(body);
    let targets: Vec<_> = sources.iter().map(|c| c.target.as_str()).collect();
    assert_eq!(targets[..web.len()], web);
    assert_eq!(
        &targets[web.len()..],
        ["file:///tmp/合同(例).rs#L12-L20", "https://bare.example/"]
    );
    assert_eq!(sources[0].title, "初");
    assert_eq!(sources[1].title, "右");
    assert_eq!(sources[5].label, "合同(例).rs:L12-L20");
}

#[test]
fn converted_hrefs_cannot_close_or_start_another_destination() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::{extract_markdown_links, html_markdown};

    let href = r"https://example.org/a)尾[x](https://inner.example/\(q";
    let body = html_markdown(&format!(
        r#"<a href="{href}">読</a> <a href="http://b.org/(x)">B</a>"#
    ));
    let expected = [href, "http://b.org/(x)"];
    assert_eq!(extract_markdown_links(&body), expected);
    let citations = extract_citations(&body);
    assert_eq!(
        citations
            .iter()
            .map(|c| c.target.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(citations[0].title, "読");
    assert_eq!(citations[1].title, "B");
}

#[test]
fn reports_promote_decoded_targets_and_keep_their_permissive_grammar() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;
    use std::fmt::Write;

    let mut body = "~~~\n]( \nhttps://example.org/\\(ø\\) )\n~~~\n".to_owned();
    let mut expected = vec!["https://example.org/(ø)".to_owned()];
    for i in 1..=32 {
        let url = format!("https://example.org/{i}");
        write!(body, "[{i}]({url})").unwrap();
        expected.push(url);
    }
    body.push_str(r"[dup](https://example.org/(ø))[again](https://example.org/\(ø\))");
    assert_eq!(extract_markdown_links(&body), expected);
    let citations = extract_citations(&body);
    assert_eq!(citations.len(), 33);
    assert_eq!(citations[0].title, "1");
    assert_eq!(citations[32].title, "dup");
    assert_eq!(citations[32].target, expected[0]);
}

#[test]
fn overlapping_openers_leave_one_owner_for_each_close() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;

    for n in [1, 64, 10_000] {
        let mut body = "[x](https://a/".repeat(n);
        assert!(extract_markdown_links(&body).is_empty());
        // No close still permits the bare URL fallback on the citation path.
        assert!(
            extract_citations(&body)
                .iter()
                .any(|c| c.target == "https://a/")
        );
        let single_close = format!("{body})");
        assert_eq!(extract_markdown_links(&single_close), ["https://a/"]);
        let single = extract_citations(&single_close);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].target, "https://a/");
        assert_eq!(single[0].title, "x");

        body.push_str("[内](https://a/終_(β)!)[next](http://b/)");
        let links = extract_markdown_links(&body);
        assert_eq!(links, ["https://a/終_(β)!", "http://b/"]);
        let citations = extract_citations(&body);
        assert_eq!(citations.len(), 2);
        assert_eq!(citations[0].target, links[0]);
        assert_eq!(citations[0].title, "内");
        assert_eq!(citations[1].target, links[1]);
        assert_eq!(citations[1].title, "next");
        assert!(citations.iter().map(|c| c.target.len()).sum::<usize>() <= body.len());
    }
}

#[test]
fn unbalanced_destination_recovers_at_the_next_opener() {
    use clarp_presenter::artifact_panel::extract_citations;
    use clarp_presenter::updates::extract_markdown_links;

    let body = "[old](https://example.org/a(b) [bad](ftp://x [ok](https://example.org/c(d))";
    let expected = ["https://example.org/a(b", "https://example.org/c(d)"];
    assert_eq!(extract_markdown_links(body), expected);
    let citations = extract_citations(body);
    assert_eq!(
        citations
            .iter()
            .map(|c| c.target.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(citations[1].title, "ok");
}

#[test]
fn a_citation_shows_the_cited_lines_or_says_it_shows_the_file() {
    use clarp_presenter::artifact_panel::cited_lines;
    let path = std::path::Path::new("/work/main.rs");
    let text = "one\ntwo\nthree";
    let shown = |range| cited_lines(path, text, range);
    assert_eq!(shown(Some((2, 3))), ("   2 | two\n   3 | three".into(), "/work/main.rs, L2-L3".into()));
    assert_eq!(shown(Some((2, 2))).1, "/work/main.rs, L2");
    // Lines the file does not have are not claimed for the whole text.
    assert_eq!(shown(Some((9, 12))), (text.into(), "/work/main.rs".into()));
    assert_eq!(shown(None), (text.into(), "/work/main.rs".into()));
}

/// What has no page of its own stands on the panel with its title and what was
/// said about it. Two versions of it look the same there unless the panel also
/// says when, where or how far.
#[test]
fn an_overview_says_when_where_and_how_far() {
    clarp_core::i18n::set_current("en");
    for (row, facts) in [
        (json!({"type": "countdown", "title": "Low water", "target_at": "2036-05-14T08:00:00+02:00", "time_zone": "Europe/Oslo"}),
            "May 14, 2036 at 08:00, Europe/Oslo"),
        (json!({"type": "countdown", "target_at": "2036-05-14T08:00:00Z"}), "May 14, 2036 at 08:00, UTC"),
        (json!({"type": "countdown", "target_at": "soon"}), "Countdown unavailable"),
        (json!({"type": "countdown", "status": "cancelled", "target_at": "2036-05-14T08:00:00Z", "content": "Bring boots."}), "Cancelled"),
        (json!({"type": "directory", "root": "workspace", "relative_path": "counts/2026"}), "counts/2026"),
        (json!({"type": "workflow_run", "workflow_name": "Count", "run_id": "7", "total_steps": 4, "completed_steps": 1,
            "current_step": "Add them up", "status": "active"}), "Count, run 7, 1 / 4 completed, Add them up"),
        (json!({"type": "workflow_run", "run_id": "7", "status": "active"}), "run 7, In progress"),
        (json!({"type": "workflow_run", "workflow_name": "Count", "status": "completed", "conclusion": "failure", "summary": "Nightly."}),
            "Count, Failed"),
        // Where nothing else was said of it, the line below says how it ended.
        (json!({"type": "workflow_run", "workflow_name": "Count", "status": "failed"}), "Count"),
        (json!({"type": "countdown", "status": "cancelled"}), ""),
        (json!({"type": "file", "mime_type": "text/csv", "size_bytes": 2048}), "text/csv, 2.0 KB"),
        (json!({"type": "file", "mime_type": "text/csv"}), "text/csv"),
        (json!({"type": "file", "size_bytes": 2048.0}), "2.0 KB"),
        (json!({"type": "release", "status": "failed"}), ""),
        (json!(null), ""),
    ] {
        assert_eq!(overview_facts(&row), facts, "{row}");
    }
}

/// The note somebody wrote to a countdown stands on its card, so the panel
/// says it too where nothing else was said about it.
#[test]
fn an_overview_says_the_note_of_a_countdown() {
    clarp_core::i18n::set_current("en");
    let row = |summary: &str| json!({"type": "countdown", "target_at": "2036-05-14T08:00:00Z", "content": "Bring boots.\nAnd a lamp.", "summary": summary});
    assert_eq!(artifact_summary(&row("")), "Bring boots. And a lamp.");
    assert_eq!(artifact_summary(&row("From the jetty.")), "From the jetty.");
    assert_eq!(artifact_summary(&json!({"type": "document", "content": "# Field guide"})), "", "a text is not its own summary");
}
