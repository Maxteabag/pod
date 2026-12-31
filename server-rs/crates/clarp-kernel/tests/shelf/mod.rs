//! One agent's artifacts, driven the way the Host drives them: a change is decided on the book,
//! the revisions it makes are asked for, their bytes are kept under their names, and only then
//! are the rows written. Every row goes through its JSON, as it does in the log.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};

use clarp_kernel::artifacts::history::{self, Author, Blob, Change, Fresh, History, Wanted};
use clarp_kernel::artifacts::render_spec::{self as spec, Catalog, Publish, json::J};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{Linked, Side};
use clarp_kernel::artifacts::{Artifact, ArtifactBook, Ctx, Made, Maker, New, Refused, Why};
use clarp_kernel::media::{Asset, MediaBook};
use serde_json::{Map, Value, json};

pub const ADA: Maker<'static> = Maker {
    agent_id: "a1",
    session: "ada",
    persona: "Ada",
};

/// One agent's artifacts, with the files it published and the bytes that are kept beside them.
#[derive(Default)]
pub struct Shelf {
    pub book: ArtifactBook,
    pub media: MediaBook,
    pub pages: HashMap<String, String>,
    pub bodies: HashMap<String, Vec<u8>>,
    pub now: i64,
    pub ids: u64,
}

/// What one change wrote.
pub struct Wrote {
    pub artifact: Artifact,
    pub changed: bool,
    pub fresh: Vec<Fresh>,
}

impl Shelf {
    pub fn new() -> Self {
        let mut shelf = Self {
            now: 1_000,
            ..Self::default()
        };
        for (id, mime, name, bytes) in [
            ("asset_a1", "audio/mpeg", "one.mp3", 1_000),
            ("asset_a2", "audio/mp4", "two.m4a", 2_000),
            ("asset_a3", "audio/mpeg", "three.mp3", 3_000),
            ("asset_v1", "video/mp4", "one.mp4", 1_000),
            ("asset_v2", "video/quicktime", "two.mov", 2_000),
            ("asset_v3", "video/mp4", "three.mp4", 3_000),
            ("asset_f1", "application/pdf", "one.pdf", 1_000),
            ("asset_f2", "text/plain", "two.txt", 2_000),
            ("asset_f3", "image/png", "three.png", 3_000),
        ] {
            shelf.media.apply(&asset(id, mime, name, bytes));
        }
        shelf
    }

    pub fn with<T>(&mut self, call: impl FnOnce(&ArtifactBook, &mut Ctx<'_>) -> T) -> T {
        self.now += 1_000;
        let (book, pages, bodies, ids) = (&self.book, &self.pages, &self.bodies, &mut self.ids);
        let mut ctx = Ctx {
            now_ms: self.now,
            token_hex: &mut |bytes| {
                *ids += 1;
                format!("{:0width$x}", *ids, width = bytes * 2)
            },
            taken: &|id| book.any(id).is_some(),
            published: &self.media,
            elsewhere: &|_| false,
            page: &|page| pages.get(&page.blob()).cloned(),
            body: &|blob| {
                bodies
                    .get(&blob.name())
                    .and_then(|b| history::payload_of(b))
            },
        };
        call(book, &mut ctx)
    }

    /// Writes what a change came to, with the revisions it makes.
    pub fn keep(&mut self, made: Made, by: &Author, published: bool, from: Option<u64>) -> Wrote {
        let (mut artifact, page) = (made.artifact, made.page);
        let mut fresh = Vec::new();
        if made.changed {
            let change = Change {
                by,
                restored_from: from,
                published,
                page: page.as_ref().map(|(_, content)| content.as_str()),
            };
            let pages = &self.pages;
            let read = |page: &Page| pages.get(&page.blob()).cloned();
            fresh = self
                .book
                .chronicle(&mut artifact, &change, &self.media, &read);
        }
        if let Some((page, content)) = page {
            assert_eq!(page, Page::of(&content));
            self.pages.insert(page.blob(), content);
        }
        for one in &fresh {
            assert_eq!(one.record.revision.body, Blob::of(&one.body));
            let name = one.record.revision.body.name();
            self.bodies.insert(name, one.body.clone());
        }
        if made.changed {
            self.put(&artifact);
        }
        for one in &fresh {
            let row = serde_json::to_vec(&one.record).unwrap();
            self.book
                .apply_revision(serde_json::from_slice(&row).unwrap());
        }
        Wrote {
            artifact,
            changed: made.changed,
            fresh,
        }
    }

    pub fn put(&mut self, artifact: &Artifact) {
        let record = ArtifactBook::record(artifact, artifact.updated_at);
        let read = serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(record, read, "a record is read as it was written");
        self.book.apply(&read);
    }

    pub fn create(&mut self, new: &New, by: &Author) -> Wrote {
        let made = self.with(|book, ctx| book.create(ADA, new, ctx)).unwrap();
        self.keep(made, by, false, None)
    }

    pub fn update(&mut self, id: &str, data: &Value, by: &Author) -> Result<Wrote, Refused> {
        let made = self.with(|book, ctx| book.update(id, data, ctx))?;
        Ok(self.keep(made, by, false, None))
    }

    pub fn restore(
        &mut self,
        id: &str,
        number: u64,
        expected: Option<u64>,
    ) -> Result<Wrote, Refused> {
        let (artifact, changed) =
            self.with(|book, ctx| book.restored(id, number, expected, ctx))?;
        let made = Made {
            artifact,
            page: None,
            changed,
        };
        Ok(self.keep(made, &Author::Human, false, Some(number)))
    }

    pub fn spec(
        &mut self,
        id: &str,
        payload: &Value,
        expected: Option<&str>,
        title: &str,
    ) -> Wrote {
        let catalog = Catalog::embedded().unwrap();
        let stored = spec::stored(&catalog, &J::of(payload)).unwrap();
        let asked = Publish {
            library_id: None,
            artifact_id: id.to_owned(),
            title: title.to_owned(),
            summary: "A form".to_owned(),
            version_label: Some(json!(format!("{title} label"))),
            status: "ready".to_owned(),
            reference_id: String::new(),
            stored,
            expected: expected.map(|version| J::of(&json!(version))),
            validate_only: false,
            elsewhere: false,
            source_trace_id: String::new(),
        };
        let artifact = self
            .with(|book, ctx| book.spec_published(ADA, &asked, ctx))
            .unwrap()
            .unwrap();
        let made = Made {
            artifact,
            page: None,
            changed: true,
        };
        self.keep(made, &Author::Agent("Ada".to_owned()), false, None)
    }

    /// Writes what became of an artifact in the organization it is shared with.
    pub fn linked(&mut self, id: &str, linked: &Linked) -> Result<Wrote, Refused> {
        self.now += 1_000;
        let pages = &self.pages;
        let read = |page: &Page| pages.get(&page.blob()).cloned();
        let written = self.book.linked(id, linked, self.now, &self.media, &read)?;
        for one in &written.fresh {
            assert_eq!(one.record.revision.body, Blob::of(&one.body));
            let name = one.record.revision.body.name();
            self.bodies.insert(name, one.body.clone());
        }
        self.put(&written.artifact);
        let rows = written.fresh.iter().map(|one| &one.record);
        for record in rows.chain(&written.marked) {
            let row = serde_json::to_vec(record).unwrap();
            self.book
                .apply_revision(serde_json::from_slice(&row).unwrap());
        }
        Ok(Wrote {
            artifact: written.artifact,
            changed: true,
            fresh: written.fresh,
        })
    }

    /// The history of an artifact, the newest first.
    pub fn rows(&self, id: &str) -> Vec<Value> {
        let page = Wanted::Page {
            limit: 100,
            offset: 0,
        };
        match self.book.history(id, page, Side::Owner).unwrap() {
            History::Listed { rows, .. } => rows,
            History::One(one) => panic!("one revision for a list: {one:?}"),
        }
    }

    /// One revision whole: its row, its payload, and its page.
    pub fn one(&self, id: &str, wanted: Wanted<'_>) -> (Value, Map<String, Value>, Option<String>) {
        let History::One(one) = self.book.history(id, wanted, Side::Owner).unwrap() else {
            panic!("a list for one revision");
        };
        let payload = one.here.clone().unwrap_or_else(|| {
            let bytes = &self.bodies[&one.body.name()];
            assert_eq!(
                Blob::of(bytes),
                one.body,
                "the bytes are what they are named"
            );
            history::payload_of(bytes).unwrap()
        });
        let page = one.page.map(|page| self.pages[&page.blob()].clone());
        (one.row, payload, page)
    }

    /// The artifact that names a file, now or in any revision.
    pub fn names(&self, file: &str) -> Option<String> {
        let page = |page: &Page| self.pages.get(&page.blob()).cloned();
        let named = self.book.naming(&BTreeSet::from([file.to_owned()]), &page);
        named.get(file).map(|artifact| artifact.artifact_id.clone())
    }

    pub fn numbers(&self, id: &str) -> Vec<u64> {
        let rows = self.rows(id);
        rows.iter()
            .map(|row| row["revision"].as_u64().unwrap())
            .collect()
    }
}

pub fn asset(id: &str, mime: &str, name: &str, bytes: u64) -> Asset {
    serde_json::from_value(json!({
        "asset_id": id, "session": "ada", "source_name": name, "sha256": format!("{bytes:064x}"),
        "extension": ".bin", "mime_type": mime, "bytes": bytes, "width": null, "height": null,
        "caption": "", "created_by": "", "created_at": 1
    }))
    .unwrap()
}

pub fn new(kind: &str, id: &str, title: &str, payload: Value) -> New {
    New {
        kind: kind.to_owned(),
        title: title.to_owned(),
        status: "ready".to_owned(),
        artifact_id: id.to_owned(),
        payload: Some(payload),
        ..New::default()
    }
}

pub fn code(refused: &Refused) -> (&'static str, Option<u64>) {
    match refused.why {
        Why::Revision { code, current } => (code, current),
        other => panic!("no refusal about a revision: {other:?}, {refused}"),
    }
}
