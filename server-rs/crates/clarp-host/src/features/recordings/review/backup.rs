//! Keep the origin of each provisional hearing beside its words.
//! A retry never treats another backup as confirmation.
use super::*;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Waiting,
    Comparing,
    Checked,
    Missing,
    Unsupported,
    Overdue,
    Interrupted,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Backup {
    pub(super) phase: Phase,
    #[serde(default)]
    pub(super) local_ranges_ms: Vec<(u64, u64, String)>,
    pub(super) chosen: String,
    pub(super) engine: String,
    pub(super) raw: String,
    pub(super) speaker_segments: Vec<(usize, String)>,
    #[serde(default)]
    pub(super) timed_segments: Vec<(f64, f64, String)>,
    pub(super) mended: Option<String>,
    pub(super) requests: Vec<Request>,
}

impl Backup {
    pub(super) fn text_view(&self) -> Value {
        json!({"phase":self.phase,"local_ranges_ms":self.local_ranges_ms, "engine":self.engine, "chosen":self.chosen,
               "raw":self.raw, "speaker_segments":self.speaker_segments,"timed_segments":self.timed_segments,"mended":self.mended})
    }
}

/// Give a failed primary an hour to recover. After that, the owner can
/// judge each provisional request without waiting for a service to recover.
const VERIFICATION_MS: i64 = 60 * 60 * 1000;

impl Review {
    pub(super) fn verification_deadline(&self) -> Option<i64> {
        if self.needs_recheck()
            && self.mended.is_some()
            && self.requests.iter().any(|r| r.status == Delivery::Verify)
        {
            self.verification_deadline_ms
        } else {
            None
        }
    }

    pub(super) fn start_verification(&mut self, now: i64) {
        if self.needs_recheck() && self.mended.is_some() {
            self.verification_deadline_ms
                .get_or_insert(now.saturating_add(VERIFICATION_MS));
        }
    }

    pub(super) fn needs_recheck(&self) -> bool {
        self.backup
            .as_ref()
            .is_some_and(|b| matches!(b.phase, Phase::Waiting | Phase::Overdue))
    }

    /// No independent hearing is available yet. Leave each deferred request
    /// with its owner, without granting the backup permission to act.
    pub(super) fn cannot_verify(&mut self, phase: Phase, status: &str) {
        if let Some(b) = self.backup.as_mut() {
            b.phase = phase;
        }
        for row in &mut self.requests {
            if row.status == Delivery::Verify {
                row.status = Delivery::Ask;
            }
        }
        self.announced = false;
        self.status = status.into();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settlement {
    id: String,
    correction: String,
}

const FIRST: &str = "This is a provisional local backup. A local engine can invent whole sentences during noise or pauses. Repeated or fluent words alone are not evidence of a request. Judge each request from the evidence, including changes of language, context and uncertainty. Set reliable true only when confident the request was really said. Keep doubtful requests in the plan with reliable false. They will wait for the chosen service, as will anything needing approval. The recording date is unknown. In requests and text keep relative dates exactly as spoken without adding a calendar date.";

const AGAIN: &str = "This is a second hearing by the chosen service. Compare raw with earlier, including the first transcript and every earlier request. Prefer the chosen service’s evidence. A longer backup can contain invented speech in noise. Keep its genuinely supported additions visibly uncertain and never initiate work based only on disputed words. Never forward work already sent or held for a delivery check. For each earlier verify row still warranted, include it once in requests with its previous_id. Use an empty previous_id only for genuinely new requests. Copy excerpts from the new raw. Account for every other earlier id exactly once in settled, including requests that disappeared. If a sent request proved wrong, put a concise factual correction for that same agent in correction. Otherwise leave correction empty. Never give a correction new work or include unrelated private material. The recording date is unknown. Keep dates relative in requests and corrections without adding a calendar date.";

pub(super) fn prepare(
    job: &Review,
    input: &mut Value,
    instructions: &mut String,
    schema: &mut String,
) -> Result<(), &'static str> {
    let Some(b) = &job.backup else { return Ok(()) };
    let mut shape: Value = serde_json::from_str(schema).map_err(|_| "invalid_schema")?;
    let item = &mut shape["properties"]["requests"]["items"];
    let (field, kind, guidance) = if b.phase == Phase::Waiting {
        input["backup"] = json!({"engine":b.engine,"chosen":b.chosen});
        ("reliable", "boolean", FIRST)
    } else if b.phase == Phase::Comparing {
        let mut earlier = b.text_view();
        earlier["requests"] = job.requests.iter().map(|r|json!({
            "id":r.id,"agent_id":r.agent_id,"status":r.status,"text":r.text,"excerpt":r.excerpt
        })).collect::<Vec<_>>().into();
        input["earlier"] = earlier;
        input["engine"] = json!(job.engine);
        ("previous_id", "string", AGAIN)
    } else {
        return Err("already_compared");
    };
    item["properties"][field] = json!({"type":kind});
    item["required"]
        .as_array_mut()
        .ok_or("invalid_schema")?
        .push(json!(field));
    if b.phase == Phase::Comparing {
        shape["required"]
            .as_array_mut()
            .ok_or("invalid_schema")?
            .push(json!("settled"));
        shape["properties"]["settled"] = json!({"type":"array","items":{
            "type":"object","additionalProperties":false,"required":["id","correction"],
            "properties":{"id":{"type":"string"},"correction":{"type":"string"}}}});
    }
    *schema = shape.to_string();
    instructions.push_str("\n\n");
    instructions.push_str(guidance);
    Ok(())
}

/// Consume each earlier id exactly once. Only deferred rows may become new
/// work. A correction is bound to the original recipient and its own key.
pub(super) fn reconcile(
    job: &Review,
    requests: &mut Vec<Request>,
    settled: Option<Vec<Settlement>>,
) -> Result<(), &'static str> {
    let mut previous = job
        .requests
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect::<std::collections::HashMap<_, _>>();
    let mut ids = std::collections::HashSet::new();
    for row in requests.iter() {
        if !ids.insert(row.id.as_str()) {
            return Err("repeated_previous_id");
        }
        if let Some(old) = previous.remove(row.id.as_str())
            && old.status != Delivery::Verify
        {
            return Err("already_dispatched");
        }
    }
    for outcome in settled.ok_or("missing_settlements")? {
        let old = previous
            .remove(outcome.id.as_str())
            .ok_or("unknown_previous_id")?;
        if outcome.correction.trim().is_empty() {
            continue;
        }
        if old.status != Delivery::Sent {
            return Err("correction_without_receipt");
        }
        let mut correction = old.clone();
        correction.corrects = Some(old.id.clone());
        correction.id = format!("{}-correction", old.id);
        correction.text = outcome.correction;
        correction.status = Delivery::Pending;
        correction.sent_at_ms = None;
        requests.push(correction);
    }
    if !previous.is_empty() {
        return Err("incomplete_comparison");
    }
    // An owner question and its answer belong to the same frozen handoff,
    // including when the service recovers before the owner responds.
    requests.extend(
        job.requests
            .iter()
            .filter(|r| r.status == Delivery::Ask)
            .cloned(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_plan_must_account_for_each_receipt_once_and_cannot_reuse_it_as_work() {
        let row = |id: &str, status: Delivery| Request {
            id: id.into(),
            agent_id: "original".into(),
            conversation_id: "original-chat".into(),
            session: "harbor".into(),
            text: "Find a map".into(),
            excerpt: "Find a map".into(),
            status,
            confirmed: false,
            owner_certain: true,
            requires_approval: false,
            sent_at_ms: None,
            decision_id: None,
            round: 0,
            follow_up: None,
            delivery_issue: None,
            deliver_after: None,
            corrects: None,
        };
        let plan = Review {
            requests: vec![row("a", Delivery::Sent), row("b", Delivery::Verify)],
            ..Review::default()
        };
        let settle = |id: &str, correction: &str| Settlement {
            id: id.into(),
            correction: correction.into(),
        };
        let check = |mut next: Vec<Request>, settled| {
            reconcile(&plan, &mut next, Some(settled)).map(|()| next.len())
        };
        assert_eq!(
            check(vec![row("a", Delivery::Pending)], vec![]),
            Err("already_dispatched")
        );
        assert_eq!(
            check(vec![], vec![settle("a", "")]),
            Err("incomplete_comparison")
        );
        assert_eq!(
            check(vec![], vec![settle("a", ""), settle("a", "")]),
            Err("unknown_previous_id")
        );
        assert_eq!(
            check(vec![], vec![settle("a", ""), settle("b", "Different map")]),
            Err("correction_without_receipt")
        );
        assert_eq!(
            check(
                vec![row("b", Delivery::Pending), row("b", Delivery::Pending)],
                vec![settle("a", "")]
            ),
            Err("repeated_previous_id")
        );
        let mut next = vec![row("b", Delivery::Ask)];
        assert!(
            reconcile(
                &plan,
                &mut next,
                Some(vec![settle("a", "A chart, not a map.")])
            )
            .is_ok()
        );
        let correction = &next[1];
        assert_eq!(correction.agent_id, "original");
        assert_eq!(correction.conversation_id, "original-chat");
        assert_eq!(correction.corrects.as_deref(), Some("a"));
        assert_eq!(correction.id, "a-correction");
    }
}
