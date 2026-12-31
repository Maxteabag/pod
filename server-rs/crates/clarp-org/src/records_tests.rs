//! What an organization's contract has written down, against what this computer makes of it: what
//! two versions of an artifact come to, for its server and for every computer (`merge-v1`), and how
//! its server answers with one (`artifact-refs-v1`). The records are kept with the contract, and
//! nothing is compared in a tree that does not have them yet.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::merge;
use crate::said::Said;

fn folder(name: &str) -> PathBuf {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../contract/org/fixtures");
    fixtures.join(name)
}

fn read(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|why| panic!("{}: {why}", path.display()))
}

/// The cases of one file of `merge-v1`.
fn cases(file: &str) -> Vec<Value> {
    let folder = folder("merge-v1");
    if !folder.exists() {
        return Vec::new();
    }
    let Value::Array(cases) = read(&folder.join(file)) else {
        panic!("{file} is a list of cases");
    };
    assert!(!cases.is_empty(), "{file}");
    cases
}

#[test]
fn two_texts_come_to_what_the_contract_says() {
    for case in cases("texts.json") {
        let text = |name: &str| case[name].as_str().unwrap();
        for (mine, theirs) in [("mine", "theirs"), ("theirs", "mine")] {
            let merged = merge::lines(text("base"), text(mine), text(theirs));
            assert_eq!(
                merged.as_deref(),
                case["merged"].as_str(),
                "{}",
                case["name"]
            );
        }
    }
}

/// A version that a case names, which says only what is another than in its `base`, as this
/// computer reads it. `None`: its text lies in a file. Here that is opened first, and is a text.
fn version(case: &Value, name: &str) -> Option<Said> {
    let mut there = json!({ "content": "", "media_id": null, "payload": null });
    let there = there.as_object_mut().unwrap();
    for part in ["base", name] {
        there.extend(case[part].as_object().unwrap().clone());
    }
    if there["artifact_kind"] == "html" {
        there.insert("artifact_kind".to_owned(), json!("html_form"));
    }
    let read = Said::from_wire(&Value::Object(there.clone())).unwrap();
    read.text_in.is_none().then_some(read.said)
}

#[test]
fn two_versions_come_to_what_the_contract_says() {
    let mut compared = 0;
    let cases = cases("versions.json");
    for case in &cases {
        let name = &case["name"];
        // This computer has one kind of text for both.
        let of_another_type = |name: &str| case[name]["content_type"] == "text/plain";
        if of_another_type("base") && case["mine"]["content_type"] == "text/markdown" {
            continue;
        }
        let [Some(base), Some(mine), Some(theirs)] =
            ["base", "mine", "theirs"].map(|name| version(case, name))
        else {
            continue;
        };
        compared += 1;
        let merged = Said::merged(&base, &mine, &theirs);
        let other_way = Said::merged(&base, &theirs, &mine);
        if let Some(conflicts) = case["conflicts"].as_array() {
            let conflicts: Vec<_> = conflicts.iter().filter_map(Value::as_str).collect();
            assert_eq!(
                (merged, other_way),
                (Err(conflicts.clone()), Err(conflicts)),
                "{name}"
            );
            continue;
        }
        let expected = version(case, "merged").unwrap();
        assert_eq!(merged.as_ref(), Ok(&expected), "{name}");
        // Of two files the one that is given last stands. Otherwise nobody is before the other.
        assert_eq!(merged == other_way, case["replaced"] != true, "{name}");
    }
    assert!(compared + 2 >= cases.len(), "{compared} of {}", cases.len());
}

/// Every artifact that is answered with is read here, and would go back as it came.
#[test]
fn an_artifact_as_the_contract_has_it_is_read_and_goes_back_the_same() {
    let folder = folder("artifact-refs-v1");
    if !folder.exists() {
        return;
    }
    let mut whole = 0;
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "json") {
            continue;
        }
        let answered = &read(&path)["response"]["body"];
        if !answered["title"].is_string() || !answered["content"].is_string() {
            continue;
        }
        let came = Said::from_wire(answered).unwrap_or_else(|| panic!("{}", path.display()));
        let mut back = came.said.to_wire();
        // What stands beside the fields there is among them here: that there is a file, and of
        // which type.
        let fields = answered["payload"].as_object();
        if fields.is_none() {
            back.insert("payload".to_owned(), Value::Null);
        } else if fields.is_some_and(|fields| !fields.contains_key("mime_type")) {
            back["payload"].as_object_mut().unwrap().remove("mime_type");
        }
        // What nobody named a kind for is read as what it is.
        if answered["artifact_kind"].is_null() {
            back.insert("artifact_kind".to_owned(), Value::Null);
        }
        let same: Map<String, Value> = back
            .keys()
            .map(|name| (name.clone(), answered[name].clone()))
            .collect();
        assert_eq!(back, same, "{}", path.display());
        whole += 1;
    }
    assert!(whole > 5, "{whole}");
}
