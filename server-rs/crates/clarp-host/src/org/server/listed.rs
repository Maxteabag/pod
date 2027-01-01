//! The list of what an organization has, however long it is.
//!
//! What stands in an artifact is asked for one at a time, so the list comes without that, and in
//! parts. A server from before takes no notice of either and answers with all of it at once.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use serde_json::{Value, json};

use super::{MOST, OrgRefusal, Server, TOO_LONG};

/// So many rows are asked for at once: as many as a server gives.
const ROWS: usize = 200;

/// The rows of a list as they come, each artifact once.
#[derive(Default)]
struct Rows {
    all: Vec<Value>,
    at: HashMap<String, usize>,
}

impl Rows {
    /// Answers whether anything was new. One that somebody changes meanwhile may come twice, and
    /// then the later row counts.
    fn take(&mut self, page: &Value) -> Option<bool> {
        let before = self.all.len();
        for row in page["artifacts"].as_array()? {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            match self.at.entry(id.to_owned()) {
                Entry::Occupied(at) => self.all[*at.get()] = row.clone(),
                Entry::Vacant(at) => {
                    at.insert(self.all.len());
                    self.all.push(row.clone());
                }
            }
        }
        Some(self.all.len() > before)
    }
}

impl Server {
    /// The artifacts there that this member finds, without their fields: `asked` narrows them, as
    /// it stands in an address (`scope=org`), and is empty for all outside of the chats.
    pub(crate) fn artifacts(&self, asked: &str) -> Result<Value, OrgRefusal> {
        let mut query = url::form_urlencoded::Serializer::new(asked.to_owned());
        query.append_pair("payload", "none");
        query.append_pair("limit", &ROWS.to_string());
        let first = query.finish();
        let (mut rows, mut query) = (Rows::default(), first.clone());
        loop {
            let page = self.get(&format!("/v1/artifacts?{query}"));
            let page = page.map_err(|why| self.not_listed(why))?;
            let news = rows.take(&page).ok_or_else(|| self.not_read())?;
            if page["has_more"] != true {
                return Ok(json!({ "artifacts": rows.all }));
            }
            // One that says there is more and tells nothing new would be asked without an end.
            let next = page["next"].as_str().filter(|_| news);
            let next = next.ok_or_else(|| self.not_read())?;
            let mut more = url::form_urlencoded::Serializer::new(first.clone());
            query = more.append_pair("before", next).finish();
        }
    }

    /// It is the list that cannot be read, and not everything there.
    fn not_listed(&self, why: OrgRefusal) -> OrgRefusal {
        if why.code != TOO_LONG {
            return why;
        }
        let why = format!(
            "The list of what the organization's server at {} has is longer than this computer \
             reads at once ({} MiB), and that server does not give it in parts. It needs an update.",
            self.base,
            MOST / (1024 * 1024)
        );
        OrgRefusal::new(502, TOO_LONG, why)
    }
}
