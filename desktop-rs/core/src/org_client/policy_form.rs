//! Saving a policy replaces the stored one, so its editor starts from what is
//! stored and sends back everything the administrator did not change.

use serde_json::Value;

use super::parse::{parse_policy_rule, string_vec};
use super::{OrgGroupPolicyInput, OrgPolicyInput, OrgPolicyRule, OrgSignedBundle};
use crate::json::{Object, string};

/// What an older server cannot show of the policy a save would replace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PolicyGap {
    #[default]
    None,
    /// The organization's limits, with those of the reader's own groups.
    OwnGroups,
    /// A group's rules, with limits from elsewhere and without its skills.
    OtherLimits,
    /// Nothing: the reader is not in the group.
    Everything,
}

/// The policy an editor was filled in from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredPolicy {
    pub rules: Vec<OrgPolicyRule>,
    pub skills: Vec<String>,
    pub denied_tools: Vec<String>,
    pub denied_domains: Vec<String>,
    pub data_classification: Option<String>,
    /// None when a group sets nothing, or the organization's choice is unknown.
    pub require_local_stt: Option<bool>,
    /// The classification in effect when the policy itself names none.
    pub inherited_classification: String,
    pub gap: PolicyGap,
    /// The revision a save must still find. None when read from a bundle.
    pub etag: Option<String>,
}

/// The editor's fields. Names are separated by commas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyDraft {
    pub rules: Vec<OrgPolicyRule>,
    pub new_rule: Option<OrgPolicyRule>,
    pub denied_tools: String,
    pub denied_domains: String,
    pub classification: String,
    pub require_local_stt: bool,
}

fn rules(value: &Value) -> Option<Vec<OrgPolicyRule>> {
    value
        .as_array()?
        .iter()
        .map(|rule| rule.as_object().map(parse_policy_rule))
        .collect()
}

fn joined(names: &[String]) -> String {
    names.join(", ")
}

/// The names as stored until the text is edited: a name may hold a comma.
fn names(text: &str, stored: &[String]) -> Vec<String> {
    if text == joined(stored) {
        return stored.to_vec();
    }
    text.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

impl StoredPolicy {
    /// Reads `GET /v1/policies/org` or `GET /v1/groups/{slug}/policy`. None
    /// for anything else, so an odd reply never passes for an empty policy.
    pub fn parse(response: &Object, etag: Option<String>) -> Option<Self> {
        let policy = response.get("policy")?.as_object()?;
        Some(Self {
            rules: rules(policy.get("rules")?)?,
            skills: string_vec(policy, "skills"),
            denied_tools: string_vec(policy, "denied_tools"),
            denied_domains: string_vec(policy, "denied_domains"),
            data_classification: policy
                .get("data_classification")
                .and_then(Value::as_str)
                .map(str::to_owned),
            require_local_stt: policy.get("require_local_stt").and_then(Value::as_bool),
            inherited_classification: string(response, "data_classification"),
            gap: PolicyGap::None,
            etag,
        })
    }

    /// The most an older server shows: the reader's own merged bundle.
    pub fn from_bundle(bundle: &OrgSignedBundle, group: Option<&str>) -> Self {
        let limits = Self {
            denied_tools: bundle.denied_tools.clone(),
            denied_domains: bundle.denied_domains.clone(),
            ..Self::default()
        };
        let Some(slug) = group else {
            return Self {
                rules: bundle.org_rules.clone(),
                data_classification: Some(bundle.effective_classification.clone()),
                gap: if bundle.groups.is_empty() {
                    PolicyGap::None
                } else {
                    PolicyGap::OwnGroups
                },
                ..limits
            };
        };
        if !bundle.groups.iter().any(|own| own == slug) {
            return Self {
                gap: PolicyGap::Everything,
                ..Self::default()
            };
        }
        Self {
            rules: bundle
                .group_rules
                .iter()
                .filter(|rule| rule.group_slug.as_deref() == Some(slug))
                .cloned()
                .collect(),
            require_local_stt: bundle.require_local_stt.then_some(true),
            gap: PolicyGap::OtherLimits,
            ..limits
        }
    }

    pub fn shown_classification(&self) -> &str {
        self.data_classification
            .as_deref()
            .unwrap_or(&self.inherited_classification)
    }

    /// The fields as they first appear in the editor.
    pub fn draft(&self) -> PolicyDraft {
        PolicyDraft {
            rules: self.rules.clone(),
            new_rule: None,
            denied_tools: joined(&self.denied_tools),
            denied_domains: joined(&self.denied_domains),
            classification: self.shown_classification().to_owned(),
            require_local_stt: self.require_local_stt.unwrap_or_default(),
        }
    }

    /// The whole group policy to store. An untouched field goes back exactly
    /// as it was read, unset ones included.
    pub fn group_input(&self, draft: &PolicyDraft) -> OrgGroupPolicyInput {
        let mut rules = draft.rules.clone();
        if let Some(rule) = &draft.new_rule {
            // An existing ID replaces that rule in place.
            match rules.iter_mut().find(|known| known.id == rule.id) {
                Some(known) => *known = rule.clone(),
                None => rules.push(rule.clone()),
            }
        }
        let untouched = self.draft();
        OrgGroupPolicyInput {
            rules,
            skills: self.skills.clone(),
            denied_tools: names(&draft.denied_tools, &self.denied_tools),
            denied_domains: names(&draft.denied_domains, &self.denied_domains),
            data_classification: if draft.classification == untouched.classification {
                self.data_classification.clone()
            } else {
                Some(draft.classification.clone())
            },
            require_local_stt: if draft.require_local_stt == untouched.require_local_stt {
                self.require_local_stt
            } else {
                Some(draft.require_local_stt)
            },
        }
    }

    /// The whole organization policy to store. The speech choice is always
    /// explicit here: the editor cannot save while it is unknown.
    pub fn org_input(&self, draft: &PolicyDraft) -> OrgPolicyInput {
        let input = self.group_input(draft);
        OrgPolicyInput {
            rules: input.rules,
            denied_tools: input.denied_tools,
            denied_domains: input.denied_domains,
            data_classification: draft.classification.clone(),
            require_local_stt: draft.require_local_stt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(id: &str, text: &str) -> OrgPolicyRule {
        OrgPolicyRule {
            id: id.into(),
            text: text.into(),
            enforcement: "deny".into(),
            group_slug: None,
        }
    }

    fn stored(value: Value) -> StoredPolicy {
        StoredPolicy::parse(value.as_object().unwrap(), Some("\"org-4\"".into())).unwrap()
    }

    fn group() -> StoredPolicy {
        stored(
            json!({"group_slug":"sales","data_classification":"internal","policy":{
            "rules":[{"id":"mail","text":"Ask","enforcement":"deny"},{"id":"tone","text":"Cite","enforcement":"instruction"}],
            "skills":["rfp"],"denied_tools":["shell","odd, name"],"denied_domains":["bad.example"],
            "data_classification":null,"require_local_stt":null}}),
        )
    }

    #[test]
    fn an_untouched_policy_goes_back_as_it_was_read() {
        let policy = group();
        let sent = policy.group_input(&policy.draft());
        assert_eq!(sent.rules, policy.rules);
        assert_eq!(sent.skills, ["rfp"]);
        assert_eq!(sent.denied_tools, ["shell", "odd, name"]);
        assert_eq!(sent.denied_domains, ["bad.example"]);
        assert_eq!(
            (sent.data_classification, sent.require_local_stt),
            (None, None)
        );
        assert_eq!(policy.draft().classification, "internal");
    }

    #[test]
    fn a_typed_rule_joins_the_stored_ones_or_replaces_its_own_id() {
        let policy = group();
        let mut draft = policy.draft();
        draft.new_rule = Some(rule("new", "Added"));
        let ids = |draft: &PolicyDraft| {
            policy
                .group_input(draft)
                .rules
                .into_iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&draft), ["mail", "tone", "new"]);
        draft.new_rule = Some(rule("mail", "Changed"));
        assert_eq!(ids(&draft), ["mail", "tone"]);
        assert_eq!(policy.group_input(&draft).rules[0].text, "Changed");
        draft.new_rule = None;
        draft.rules.remove(0);
        assert_eq!(ids(&draft), ["tone"]);
    }

    #[test]
    fn only_the_edited_fields_change() {
        let policy = group();
        let mut draft = policy.draft();
        draft.denied_domains = "bad.example, , worse.example ".into();
        draft.classification = "confidential_local".into();
        draft.require_local_stt = true;
        let sent = policy.group_input(&draft);
        assert_eq!(sent.denied_domains, ["bad.example", "worse.example"]);
        assert_eq!(sent.denied_tools, ["shell", "odd, name"]);
        assert_eq!(
            sent.data_classification.as_deref(),
            Some("confidential_local")
        );
        assert_eq!(sent.require_local_stt, Some(true));
        assert_eq!(sent.skills, ["rfp"]);

        let org = stored(
            json!({"policy":{"rules":[],"denied_tools":["shell"],"denied_domains":[],
            "data_classification":"public","require_local_stt":true}}),
        );
        let sent = org.org_input(&org.draft());
        assert_eq!(
            (sent.data_classification.as_str(), sent.require_local_stt),
            ("public", true)
        );
        assert_eq!(sent.denied_tools, ["shell"]);
    }

    #[test]
    fn an_unreadable_reply_is_not_an_empty_policy() {
        for reply in [
            json!({}),
            json!({"policy":[]}),
            json!({"policy":{}}),
            json!({"policy":{"rules":["x"]}}),
        ] {
            assert_eq!(
                StoredPolicy::parse(reply.as_object().unwrap(), None),
                None,
                "{reply}"
            );
        }
    }

    #[test]
    fn a_bundle_says_what_it_cannot_show() {
        let mut bundle = OrgSignedBundle {
            effective_classification: "internal".into(),
            org_rules: vec![rule("mail", "Ask")],
            group_rules: vec![
                OrgPolicyRule {
                    group_slug: Some("sales".into()),
                    ..rule("tone", "Cite")
                },
                OrgPolicyRule {
                    group_slug: Some("support".into()),
                    ..rule("refund", "Ask")
                },
            ],
            denied_tools: vec!["shell".into()],
            ..Default::default()
        };
        assert_eq!(
            StoredPolicy::from_bundle(&bundle, None).gap,
            PolicyGap::None
        );
        bundle.groups = vec!["sales".into(), "support".into()];
        let org = StoredPolicy::from_bundle(&bundle, None);
        assert_eq!((org.gap, org.rules.len()), (PolicyGap::OwnGroups, 1));
        assert_eq!(
            org.require_local_stt, None,
            "the merged speech rule is not the organization's"
        );

        let sales = StoredPolicy::from_bundle(&bundle, Some("sales"));
        assert_eq!(sales.gap, PolicyGap::OtherLimits);
        assert_eq!(
            sales
                .rules
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["tone"]
        );
        assert_eq!(sales.denied_tools, ["shell"]);
        let sent = sales.group_input(&sales.draft());
        assert_eq!(
            (sent.data_classification, sent.require_local_stt),
            (None, None),
            "the group's setting stays"
        );

        let other = StoredPolicy::from_bundle(&bundle, Some("legal"));
        assert_eq!((other.gap, other.rules.len()), (PolicyGap::Everything, 0));
        assert!(other.denied_tools.is_empty());
    }
}
