//! Source uses the current (possibly unsaved) buffer. A version diff uses
//! exactly the projected rows, including hunk headers and removed lines.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_core::text::ReportFind;
use slint::{Model, SharedString};

use super::{Contents, Results, Target};
use crate::artifact_panel::differences::DiffRows;
use crate::{ArtifactPanelBridge, PanelDiffLine};

#[derive(Clone)]
pub(super) enum Displayed {
    Source(SharedString),
    Diff(Arc<Vec<PanelDiffLine>>),
}

struct Hit {
    row: i32,
    start: i32,
    end: i32,
}

pub(super) struct Matches {
    view: Displayed,
    hits: Vec<Hit>,
}

impl Displayed {
    pub(super) fn diff(bridge: &ArtifactPanelBridge<'_>) -> Option<Self> {
        let model = bridge.get_version_diff_lines();
        let rows = model.as_any().downcast_ref::<DiffRows>()?;
        Some(Self::Diff(rows.0.clone()))
    }

    pub(super) fn current(&self, bridge: &ArtifactPanelBridge<'_>, kind: &str) -> bool {
        // The snapshot keeps the allocation alive. Compare identities without
        // reading the document again on each UI update.
        match self {
            Self::Source(body) => {
                kind == "source" && std::ptr::eq(body.as_str(), bridge.get_edit_text().as_str())
            }
            Self::Diff(rows) => {
                kind == "diff"
                    && bridge
                        .get_version_diff_lines()
                        .as_any()
                        .downcast_ref::<DiffRows>()
                        .is_some_and(|model| Arc::ptr_eq(rows, &model.0))
            }
        }
    }

    pub(super) fn find(&self, text: &str, cancelled: &AtomicBool) -> Option<Results> {
        let mut results = Results::default();
        let text = text.trim();
        if text.is_empty() {
            return Some(results);
        }
        let query = ReportFind::new(text)?;
        let scalars = text.chars().count();
        let retired = || cancelled.load(Ordering::Relaxed);
        let mut hits = Vec::new();
        let mut scan = |body: &str, row: Option<i32>| {
            // Slint selection offsets are signed UTF-8 byte indexes.
            i32::try_from(body.len()).ok()?;
            query.visit_lines(body, false, retired, |line, at| {
                // Literal matching uses Unicode simple case folding. The
                // scalar count is preserved, the byte count may differ (K/k).
                let bytes = body[at..]
                    .chars()
                    .take(scalars)
                    .map(char::len_utf8)
                    .sum::<usize>();
                hits.push(Hit {
                    row: row.unwrap_or(line as i32),
                    start: at as i32,
                    end: (at + bytes) as i32,
                });
            })
        };
        match self {
            Self::Source(body) => {
                scan(body, None)?;
            }
            Self::Diff(rows) => {
                for (index, row) in rows.iter().enumerate() {
                    scan(&row.text, Some(i32::try_from(index).ok()?))?;
                }
            }
        }
        if !hits.is_empty() {
            results.push(
                0,
                Contents::Text(Matches {
                    view: self.clone(),
                    hits,
                }),
            );
        }
        Some(results)
    }
}

impl Matches {
    pub(super) fn len(&self) -> usize {
        self.hits.len()
    }

    pub(super) fn target(&self, index: usize) -> Option<Target> {
        let hit = self.hits.get(index)?;
        Some(Target {
            block: match self.view {
                Displayed::Source(_) => 0,
                Displayed::Diff(_) => hit.row,
            },
            line: hit.row,
            lines: 0,
            start: hit.start,
            end: hit.end,
        })
    }

    pub(super) fn label(&self, index: usize) -> Option<SharedString> {
        let hit = self.hits.get(index)?;
        let at = hit.start as usize;
        match &self.view {
            Displayed::Source(body) => {
                let excerpt = ReportFind::line_excerpt(body, at)?;
                Some(format!("{}: {excerpt}", hit.row + 1).into())
            }
            Displayed::Diff(rows) => {
                let row = rows.get(hit.row as usize)?;
                let excerpt = ReportFind::line_excerpt(&row.text, at)?;
                if row.line_no.is_empty() {
                    return Some(excerpt.into());
                }
                // An addition and a deletion may share a gutter number.
                // Keep the sign even when the long prefix was elided.
                let sign = match (excerpt.starts_with('…'), row.kind.as_str()) {
                    (true, "add") => "+ ",
                    (true, "del") => "- ",
                    _ => "",
                };
                Some(format!("{}: {sign}{excerpt}", row.line_no).into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_belong_to_the_original_source_even_when_case_folding_changes_byte_length() {
        let body = "ignored\r\n\r\n🌔 e\u{301} KÅ.* KÅ.*\r\nKåxx\nλ Kå.*";
        let view = Displayed::Source(body.into());
        let results = view.find(" kå.* ", &AtomicBool::new(false)).unwrap();
        assert_eq!(results.row_count(), 2);
        for (i, (line, literal)) in [(2, "KÅ.*"), (4, "Kå.*")].into_iter().enumerate() {
            let hit = results.target(i).unwrap();
            assert_eq!((hit.block, hit.line), (0, line));
            assert_eq!(hit.start as usize, body.find(literal).unwrap());
            assert_eq!(&body[hit.start as usize..hit.end as usize], literal);
            assert!(results.row_data(i).unwrap().contains(literal));
        }
        assert!(results.target(2).is_none());
        assert!(results.row_data(usize::MAX).is_none());
    }

    #[test]
    fn diff_offsets_are_local_to_the_displayed_row_even_with_repeated_gutter_numbers() {
        let rows = Arc::new(
            [
                ("", "@@ -81 +81 @@"),
                ("81", "  same"),
                ("82", "- 旧 KÅ.*"),
                ("82", "+ 新 KÅ.*"),
            ]
            .map(|(number, text)| PanelDiffLine {
                line_no: number.into(),
                text: text.into(),
                ..Default::default()
            })
            .to_vec(),
        );
        let view = Displayed::Diff(rows.clone());
        let cancelled = AtomicBool::new(false);
        let results = view.find("kå.*", &cancelled).unwrap();
        assert_eq!(results.row_count(), 2);
        for (i, expected) in ["KÅ.*", "KÅ.*"].into_iter().enumerate() {
            let hit = results.target(i).unwrap();
            assert_eq!(hit.block, i as i32 + 2);
            let row = &rows[hit.block as usize].text;
            assert_eq!(
                &row.as_str()[hit.start as usize..hit.end as usize],
                expected
            );
            assert_eq!(results.row_data(i).unwrap(), format!("82: {row}"));
        }
        assert_eq!(view.find("82", &cancelled).unwrap().row_count(), 0);
        assert_eq!(
            view.find("@@", &cancelled)
                .unwrap()
                .target(0)
                .unwrap()
                .block,
            0
        );
        assert_eq!(
            view.find("same", &cancelled)
                .unwrap()
                .target(0)
                .unwrap()
                .block,
            1
        );
        cancelled.store(true, Ordering::Release);
        assert!(view.find("k", &cancelled).is_none());
    }

    #[test]
    fn large_source_keeps_one_hit_per_line_and_builds_short_labels_on_demand() {
        let body = format!(
            "{}{} hit final",
            "hit hit\n".repeat(100_000),
            "界".repeat(80_000)
        );
        let view = Displayed::Source(body.into());
        let cancelled = AtomicBool::new(false);
        assert_eq!(view.find("  ", &cancelled).unwrap().row_count(), 0);
        let results = view.find("hit", &cancelled).unwrap();
        assert_eq!(results.row_count(), 100_001);
        assert_eq!(results.groups.len(), 1);
        assert_eq!(results.target(100_000).unwrap().line, 100_000);
        let last = results.row_data(100_000).unwrap();
        assert!(last.starts_with("100001: …") && last.ends_with("hit final") && last.len() < 128);
        cancelled.store(true, Ordering::Release);
        assert!(view.find("missing", &cancelled).is_none());
    }
}
