//! Fit untrusted pages to the same input budget as the review. Page requests
//! share the review's search time, with a separate final turn for the plan.
use super::*;
const INPUT: usize = 512 * 1024;
const REVIEW: Duration = Duration::from_secs(300);
const FINISH: &str = "\nNo more pages are available. Use the pages already supplied, even if requested again. Finish the review now. Return a plan only.";
const CUT: &str = "\n[Pod cut the rest of this page to fit the review.]";

/// Account for JSON escaping, including the address. Never discard messages to fit a page.
fn include_page(
    input: &mut Value,
    address: &str,
    page: Option<web::Page>,
    room: usize,
) -> (bool, Option<String>) {
    let mut pages = input.get("pages").cloned().unwrap_or_else(|| json!({}));
    let (mut text, mut cut, site) = match page {
        Some(p) => (Some(p.text), p.cut, Some(p.site)),
        None => (None, false, None),
    };
    pages[address] = Value::Null;
    if pages.to_string().len() > room {
        return (true, None);
    }
    if let Some(content) = &mut text {
        let free = room.saturating_sub(pages.to_string().len() - 2);
        // Count the exact encoding of each character up to the remaining space.
        let mut encoded = 0usize;
        let mut last_fit = 0;
        let suffix = json!(CUT).to_string().len() - 2;
        for (i, c) in content.char_indices() {
            encoded += match c {
                '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
                c if c < ' ' => 6,
                _ => c.len_utf8(),
            };
            if encoded + suffix <= free {
                last_fit = i + c.len_utf8();
            }
            if encoded > free {
                cut = true;
                break;
            }
        }
        if cut {
            if free < suffix {
                return (true, None);
            }
            content.truncate(last_fit);
            content.push_str(CUT);
        }
        pages[address] = Value::String(std::mem::take(content));
    }
    input["pages"] = pages;
    (cut, site)
}

struct Research {
    started: std::time::Instant,
    spent: usize,
    room: usize,
    asking: bool,
    sites: BTreeSet<String>,
}
impl Research {
    fn new(reading: &mut clarp_backend::Reading, input: &Value, pages: bool) -> Result<Self> {
        let base = reading.instructions.len() + input.to_string().len();
        if base > INPUT {
            return Err(bad(
                "Review input is too large. Export and shorten the notebook.",
            ));
        }
        let room = INPUT.saturating_sub(
            base + include_str!("../pages.txt").len()
                + FINISH.len()
                + r#","pages":,"pages_closed":true"#.len(),
        );
        let asking = pages && room > 0;
        if asking {
            reading.instructions.push_str(include_str!("../pages.txt"));
            let mut schema: Value = serde_json::from_str(SCHEMA).map_err(store::disk)?;
            schema["properties"]["read_page"] = json!({"type":["string","null"]});
            schema["required"]
                .as_array_mut()
                .ok_or_else(|| bad("Invalid reader schema"))?
                .push(json!("read_page"));
            reading.schema = schema.to_string();
        }
        Ok(Self {
            started: std::time::Instant::now(),
            spent: 0,
            room,
            asking,
            sites: BTreeSet::new(),
        })
    }
    fn finish(&mut self, input: &mut Value, reading: &mut clarp_backend::Reading) {
        self.asking = false;
        reading.schema = SCHEMA.into();
        reading.instructions.push_str(FINISH);
        input["pages_closed"] = json!(true);
    }
    async fn add(&mut self, input: &mut Value, reading: &mut clarp_backend::Reading, url: &str) {
        // Reuse a prior result, including an unavailable one. A cycle always
        // ends with that same evidence in a final, plan-only request.
        if input["pages"].get(url).is_some() {
            self.finish(input, reading);
            return;
        }
        self.spent = self
            .spent
            .saturating_add(reading.asked.len() + reading.instructions.len());
        let left = REVIEW.saturating_sub(self.started.elapsed());
        let page = tokio::time::timeout(left, web::read(url.to_owned()))
            .await
            .ok()
            .flatten();
        let (cut, site) = include_page(input, url, page, self.room);
        if let Some(site) = site {
            self.sites.insert(site);
        }
        if cut || self.started.elapsed() >= REVIEW || self.spent >= INPUT {
            self.finish(input, reading);
        }
    }
}

pub(super) async fn complete(
    app: &App,
    s: &mut Installed,
    b: &Bundle,
    reader: &Reader,
    mut input: Value,
    mut reading: clarp_backend::Reading,
) -> Result<()> {
    let web = b.package.access.web;
    let pages = web && reader.host_reads_pages();
    let mut research = Research::new(&mut reading, &input, pages)?;
    let retrying =
        input["messages"].as_array().is_some_and(Vec::is_empty) && s.memory.retry_refusals;
    loop {
        reading.asked = input.to_string();
        let within = if research.asking {
            REVIEW.saturating_sub(research.started.elapsed())
        } else {
            REVIEW
        };
        let dashboard = !b.package.dashboards.is_empty();
        let answer = reader
            .ask_plugin(
                app,
                &reading,
                web && input.get("pages_closed").is_none(),
                dashboard,
                within,
            )
            .await
            .map(|(answer, usage)| {
                if dashboard {
                    let meter = &mut s.memory.review;
                    meter.model = reading
                        .model
                        .clone()
                        .unwrap_or_else(|| "Provider default".into());
                    meter.passes += 1;
                    meter.input_chars += reading.asked.chars().count();
                    meter.tokens = meter
                        .tokens
                        .zip(usage)
                        .map(|(sum, (a, b))| sum.saturating_add(a).saturating_add(b));
                }
                answer
            })
            .map_err(|_| bad("The configured reader could not finish this review"));
        let received = answer.is_ok();
        let answer = answer.and_then(|answer| {
            clarp_kernel::router::extract_json(&answer)
                .map_err(|_| bad("The model returned an unreadable plan"))
        });
        // If the provider cannot accept page content, finish from the original
        // chat input. Never send an overfull page again on the next interval.
        if answer.is_err() && input.get("pages").is_some() {
            input.as_object_mut().ok_or_else(conflict)?.remove("pages");
            if research.asking {
                research.finish(&mut input, &mut reading);
            }
            continue;
        }
        if received && answer.is_err() {
            s.memory.invalid_plan = true;
        }
        let mut object = answer?;
        if pages && let Some(page) = object.remove("read_page").filter(|v| !v.is_null()) {
            let mixed = ["schedule", "cancel"].iter().any(|k| {
                object
                    .get(*k)
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            });
            if mixed && research.asking {
                // Ask for a single complete plan. A partial plan can't authorize
                // a fetch and an action in the same step.
                research.finish(&mut input, &mut reading);
                continue;
            }
            if !research.asking {
                // Drop untrusted evidence before the final, chat-only retry.
                // Keep the plan-only schema and disable search throughout.
                if input
                    .as_object_mut()
                    .ok_or_else(conflict)?
                    .remove("pages")
                    .is_some()
                {
                    continue;
                }
                s.memory.invalid_plan = true;
                return Err(bad("Reader returned no plan"));
            }
            let id = b.package.id.clone();
            let current = access(app, move |_, db| load(db, &id)).await?;
            if !current.enabled || current.revision != s.revision || !allowed(app, s) {
                return Err(bad("Chat access changed"));
            }
            if let Some(url) = page.as_str() {
                research.add(&mut input, &mut reading, url).await;
            } else {
                research.finish(&mut input, &mut reading);
            }
            if !allowed(app, s) {
                return Err(bad("Chat access changed"));
            }
            continue;
        }
        let mut plan: Plan = match serde_json::from_value(Value::Object(object)) {
            Ok(plan) => plan,
            Err(_) if input.get("pages").is_some() => {
                input.as_object_mut().ok_or_else(conflict)?.remove("pages");
                if research.asking {
                    research.finish(&mut input, &mut reading);
                }
                continue;
            }
            Err(_) => {
                s.memory.invalid_plan = true;
                return Err(bad("The model returned an unreadable plan"));
            }
        };
        cite(&mut plan, research.sites);
        apply(app, s, b, plan)?;
        s.memory.retry_refusals = !retrying && !s.memory.refusals.is_empty();
        return Ok(());
    }
}

fn cite(plan: &mut Plan, sites: BTreeSet<String>) {
    if sites.is_empty() {
        return;
    }
    let sites = sites.into_iter().collect::<Vec<_>>().join(", ");
    for proposal in &mut plan.schedule {
        if let Some(note) = proposal["note"].as_str().filter(|n| !n.trim().is_empty()) {
            proposal["note"] = json!(format!(
                "{note}\nPod read public pages on {sites} during this review."
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reminders_identify_sites_without_disclosing_search_strings() {
        let mut plan = Plan {
            notebook: String::new(),
            cancel: Vec::new(),
            schedule: vec![json!({"note":"Booking opens."})],
        };
        cite(&mut plan, BTreeSet::new());
        assert_eq!(plan.schedule[0]["note"], "Booking opens.");
        cite(&mut plan, BTreeSet::from(["theatre.example".to_string()]));
        assert_eq!(
            plan.schedule[0]["note"],
            "Booking opens.\nPod read public pages on theatre.example during this review."
        );
    }

    #[test]
    fn only_the_page_is_shortened_and_the_serialized_review_still_fits() {
        let mut input = json!({"messages":["never cut this"]});
        let url = "https://example.org/doors";
        let page = web::Page {
            site: "example.org".into(),
            text: "ø\\\"\n".repeat(INPUT),
            cut: false,
        };
        let (stop, site) = include_page(&mut input, url, Some(page), INPUT);
        assert!(stop);
        assert_eq!(site.as_deref(), Some("example.org"));
        assert_eq!(input["messages"][0], "never cut this");
        assert!(
            input["pages"][url]
                .as_str()
                .is_some_and(|p| p.ends_with(CUT))
        );
        assert!(input["pages"].to_string().len() <= INPUT);
        assert!(input["pages"].to_string().len() > INPUT - 8);
    }
}
