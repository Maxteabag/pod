//! What the artifacts of an agent that moves were: every revision the Host it is on still has.

use clarp_kernel::artifacts::history::keeps_history;
use serde_json::Value;

use crate::admin::{get, request};
use crate::ids;

/// What the histories of one move weigh together. They travel in the one request that brings the
/// agent, which has a largest size: what they were must not keep it from arriving with what they
/// are.
const MOST: u64 = 256 * 1024 * 1024;

/// Finds what an artifact says itself among its rows, from the newest on. Where others in an
/// organization had a part in what is shown of it, that is its newest row without them: no
/// history, but the artifact, which comes whatever it weighs.
#[derive(Default)]
struct Itself {
    /// Whether it is still to come. Not known before the first row.
    missing: Option<bool>,
}

impl Itself {
    fn is(&mut self, row: &Value) -> bool {
        let others = row["others"] == true;
        let missing = self.missing.get_or_insert(others);
        let is = *missing && !others;
        *missing &= others;
        is
    }
}

#[derive(Default)]
pub(super) struct Histories {
    carried: u64,
    /// Revisions that stay behind because the others weigh so much.
    left: usize,
    /// Revisions the other Host knows of and does not have the bytes of.
    lost: usize,
}

impl Histories {
    /// The revisions of an artifact as its Host gives them one by one, the newest first.
    pub(super) fn of(
        &mut self,
        from: &str,
        token: &str,
        artifact: &Value,
    ) -> Result<Vec<Value>, String> {
        let kind = artifact["type"].as_str().unwrap_or("");
        // A Host that keeps no histories but those of its reports numbers nothing.
        let shown = artifact["history_revision"].as_u64();
        let kept = match shown {
            Some(_) => keeps_history(kind),
            None => kind == "html_form" && artifact["read_only"] == true,
        };
        if !kept {
            return Ok(Vec::new());
        }
        let id = ids::in_a_link(artifact["artifact_id"].as_str().unwrap_or(""));
        let path = format!("/artifacts/{id}/revisions");
        let mut revisions = Vec::new();
        let mut itself = Itself::default();
        let mut offset = 0;
        loop {
            let page = get(from, &format!("{path}?limit=100&offset={offset}"), token)?;
            let rows = page["revisions"].as_array().cloned().unwrap_or_default();
            offset += rows.len();
            for row in &rows {
                let size = row["size"].as_u64().unwrap_or(0);
                if !itself.is(row) && self.carried.saturating_add(size) > MOST {
                    self.left += 1;
                    continue;
                }
                let which = match row["revision"].as_u64() {
                    Some(number) => format!("revision={number}"),
                    None => {
                        let version = row["version"].as_str().unwrap_or("");
                        format!("version={}", ids::in_a_link(version))
                    }
                };
                match request("GET", from, &format!("{path}?{which}"), token, None)? {
                    (200, answer) => {
                        self.carried += size;
                        revisions.push(answer["revision"].clone());
                    }
                    (410, _) => self.lost += 1,
                    (status, answer) => {
                        let why = answer["error"].as_str().unwrap_or("no reason given");
                        return Err(format!(
                            "the Host at {from} answered {status} for what {id} was: {why}"
                        ));
                    }
                }
            }
            // A Host that says nothing of more has told all there is.
            if rows.is_empty() || page["has_more"] != true {
                return Ok(revisions);
            }
        }
    }

    /// What of it did not come along, a line for each reason; nothing where all of it did.
    pub(super) fn told(&self, from: &str) -> String {
        let versions = |count: usize| match count {
            1 => "One version".to_owned(),
            many => format!("{many} versions"),
        };
        let mut told = String::new();
        if self.left > 0 {
            told.push_str(&format!(
                "{} of its artifacts stayed on the Host at {from}, the oldest: together with the \
                 others they are too much for one move.\n",
                versions(self.left)
            ));
        }
        if self.lost > 0 {
            told.push_str(&format!(
                "{} of its artifacts could not be brought: the Host at {from} does not have their \
                 content any more.\n",
                versions(self.lost)
            ));
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_an_artifact_says_itself_is_no_history() {
        let found = |rows: &[bool]| {
            let mut itself = Itself::default();
            let rows = rows.iter().map(|others| json!({ "others": others }));
            rows.map(|row| itself.is(&row)).collect::<Vec<bool>>()
        };
        // The newest is what is shown, and comes with the artifact.
        assert_eq!(found(&[false, true, false]), [false, false, false]);
        assert_eq!(
            found(&[true, true, false, false]),
            [false, false, true, false]
        );
        let mut itself = Itself::default();
        assert!(
            !itself.is(&json!({})) && !itself.is(&json!({})),
            "a Host from before"
        );
    }
}
