use super::*;
use crate::{CapRow, MemberRow, UsageRow};
use clarp_core::i18n::{current, format};
use clarp_presenter::org_governance::Directory;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn role(role: &str) -> String {
    match role {
        // i18n: Organization, role for a regular member
        "member" => tr!("Member"),
        // i18n: Organization, role with administration rights in assigned groups
        "group_admin" => tr!("Group admin"),
        // i18n: Organization, administrator for the entire organization
        "org_admin" => tr!("Administrator"),
        // i18n: Organization, highest privilege role
        "org_owner" => tr!("Owner"),
        // i18n: Organization, invited outsider with limited access
        "external_guest" => tr!("External guest"),
        "" => String::new(),
        // i18n: Organization, server returned a role this app cannot assign
        _ => tr!("Unknown role"),
    }
}

pub(super) fn manageable(p: &Person, cfg: &OrgConnection) -> bool {
    p.id != cfg.user_id
        && cfg.has_session()
        && cfg.is_org_admin()
        && ROLES.contains(&p.role.as_str())
        && (p.role != "org_owner" || cfg.is_org_owner())
}

fn person(p: &Person, names: &Directory) -> MemberRow {
    let groups: Vec<String> = p.groups.iter().map(|slug| names.group(slug)).collect();
    MemberRow {
        id: p.id.clone().into(),
        name: p.name.clone().into(),
        email: p.email.clone().into(),
        role: role(&p.role).into(),
        role_index: ROLES
            .iter()
            .position(|r| *r == p.role)
            .map_or(-1, |i| i as i32),
        detail: groups.join(clarp_core::text::list_comma()).into(),
        ..Default::default()
    }
}

fn account(m: &Member, cfg: &OrgConnection, names: &Directory) -> MemberRow {
    let mut r = person(&m.person, names);
    r.active = m.active;
    r.manageable = manageable(&m.person, cfg);
    r.tone = if r.active { "good" } else { "danger" }.into();
    r.status = if r.active {
        // i18n: Members, badge for an enabled account
        tr!("Active")
    } else {
        // i18n: Members, badge for a disabled account
        tr!("Disabled")
    }
    .into();
    r
}

fn invitation(i: &Invitation, names: &Directory) -> MemberRow {
    let mut r = person(&i.person, names);
    r.invitation = true;
    r.revocable = i.status == "pending" && i.person.role != "org_owner";
    let (status, tone) = match i.status.as_str() {
        // i18n: Members, invitation awaiting redemption
        "pending" => (tr!("Pending"), "warn"),
        // i18n: Members, invitation has already been used
        "accepted" => (tr!("Accepted"), "good"),
        // i18n: Members, invitation past expiry
        "expired" => (tr!("Expired"), "muted"),
        // i18n: Members, invitation withdrawn by an administrator
        _ => (tr!("Revoked"), "danger"),
    };
    r.status = status.into();
    r.tone = tone.into();
    if r.revocable
        && let Some(at) = chrono::DateTime::from_timestamp_millis(i.expires_at)
    {
        let day = at.with_timezone(&chrono::Local).date_naive();
        // i18n: Members, expiry date of a pending invitation
        r.note = tr!("Expires {}", format::date(current(), day)).into();
    }
    r
}

// Project sample rows without a session or any directory requests.
#[cfg(feature = "e2e")]
pub(crate) fn gallery_members(w: &AppWindow, members: Vec<Member>, invites: Vec<Invitation>) {
    let c = w.global::<OrgConsole>();
    let labels: Vec<slint::SharedString> = ROLES.iter().map(|r| role(r).into()).collect();
    c.set_invite_roles(model(labels[..4].to_vec()));
    c.set_roles(model(labels));
    c.set_role_label(role("org_owner").into());
    let mut rows = Vec::new();
    for member in members {
        let mut row = account(&member, &OrgConnection::default(), &Directory::default());
        // Include both editable and read-only examples in the isolated gallery.
        row.manageable = member.person.role == "org_admin";
        rows.push(row);
    }
    rows.extend(invites.iter().map(|i| invitation(i, &Directory::default())));
    c.set_people(model(rows));
}

pub(super) fn people(w: &AppWindow) {
    let c = w.global::<OrgConsole>();
    let query = c.get_query().trim().to_lowercase();
    let cfg = STATE.with_borrow(|s| s.orgs.active.clone());
    let names = crate::org_view::groups::directory(w);
    let items = DATA.with_borrow(|d| {
        d.members
            .iter()
            .map(|m| account(m, &cfg, &names))
            .chain(d.invites.iter().map(|i| invitation(i, &names)))
            .filter(|row| {
                [
                    &row.name,
                    &row.email,
                    &row.id,
                    &row.status,
                    &row.role,
                    &row.detail,
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
            })
            .collect()
    });
    // A filtered row must never inherit another person's selected role.
    c.set_people(model(items));
}

fn service(service: &str) -> String {
    match service {
        // i18n: Usage, large language model service
        "llm" => tr!("Language models"),
        // i18n: Usage, real-time spoken conversation service
        "live_voice" => tr!("Live voice"),
        // i18n: Usage, speech synthesis service
        "tts" => tr!("Text to speech"),
        // i18n: Usage, transcription service
        "stt" => tr!("Speech to text"),
        other => other.into(),
    }
}

/// Money, always with two decimals. A cost too small to show is not nothing.
fn amount(n: f64) -> String {
    if n > 0. && n < 0.005 {
        return format!("<{}", format::decimal(current(), 0.01, 2));
    }
    format::decimal(current(), n, 2)
}

/// A large number as people say it: "1.2 billion".
fn spoken_count(n: i64) -> String {
    let tag = current();
    let of = |unit: f64| {
        let value = (n as f64 / unit * 10.).round() / 10.;
        format::decimal(tag, value, u8::from(value.fract() != 0.))
    };
    match n {
        // i18n: Usage, a rounded large number; {} is such as "1.2"
        999_950_000.. => tr!("{} billion", of(1e9)),
        // i18n: Usage, a rounded large number; {} is such as "3.4"
        1_000_000.. => tr!("{} million", of(1e6)),
        _ => format::number(tag, n),
    }
}

/// What one service counted. Only language models count in tokens.
fn units(service: &str, u: &Units) -> String {
    let (input, output) = (spoken_count(u.input), spoken_count(u.output));
    let mut text = if service == "llm" {
        // i18n: Usage, what a language model read and wrote; {0} and {1} are numbers such as "1.2 billion"
        tr!("{0} tokens in, {1} out", input, output)
    } else {
        // i18n: Usage, what a service took in and gave back; {0} and {1} are numbers such as "1.2 billion"
        tr!("{0} in, {1} out", input, output)
    };
    if u.cached > 0 {
        text.push_str(clarp_core::text::list_comma());
        // i18n: Usage, the part of the input that was read from the cache (lowercase, follows a comma)
        text.push_str(&tr!("{} cached", spoken_count(u.cached)));
    }
    text
}

#[derive(Default)]
struct Units {
    input: i64,
    output: i64,
    cached: i64,
    usd: f64,
    nok: f64,
}

fn cost(usd: f64, nok: f64) -> slint::SharedString {
    format!("{} USD, {} NOK", amount(usd), amount(nok)).into()
}

/// Everyone in the organization by ID. Members who share a name are told
/// apart by their address.
fn member_names(members: &[Member]) -> BTreeMap<&str, String> {
    let shared = |name: &str| members.iter().filter(|m| m.person.name == name).count() > 1;
    members
        .iter()
        .map(|m| {
            let p = &m.person;
            let name = match p.name.trim() {
                "" => p.email.clone(),
                _ if shared(&p.name) => format!("{} ({})", p.name, p.email),
                name => name.to_owned(),
            };
            (p.id.as_str(), name)
        })
        .collect()
}

fn known_name(id: &str, names: &BTreeMap<&str, String>) -> String {
    names
        .get(id)
        .cloned()
        // i18n: Usage and budgets, a cost or limit of someone who is no longer in the member list
        .unwrap_or_else(|| tr!("Unknown member"))
}

fn target_name(t: &Target, names: &BTreeMap<&str, String>, directory: &Directory) -> String {
    match t {
        Target::User(id) => known_name(id, names),
        Target::Group(slug) => directory.group(slug),
    }
}

/// The same name in the menu, where members and groups stand together.
fn target_choice(t: &Target, names: &BTreeMap<&str, String>, directory: &Directory) -> String {
    let name = target_name(t, names, directory);
    match t {
        // i18n: Usage and budgets, name of a specific member
        Target::User(_) => tr!("Member: {}", name),
        // i18n: Usage and budgets, name of a group
        Target::Group(_) => tr!("Group: {}", name),
    }
}

/// One line for each person and service, whichever groups the costs belong to.
fn usage_rows(usage: &[Usage], names: &BTreeMap<&str, String>) -> Vec<UsageRow> {
    let mut lines: Vec<((&str, &str), Units)> = Vec::new();
    for u in usage {
        let key = (u.service.as_str(), u.user_id.as_str());
        let at = lines.iter().position(|(known, _)| *known == key).unwrap_or_else(|| {
            lines.push((key, Units::default()));
            lines.len() - 1
        });
        let sum = &mut lines[at].1;
        sum.input += u.input;
        sum.output += u.output;
        sum.cached += u.cached;
        sum.usd += u.usd;
        sum.nok += u.nok;
    }
    lines
        .into_iter()
        .map(|((kind, user), sum)| UsageRow {
            user: known_name(user, names).into(),
            service: service(kind).into(),
            units: units(kind, &sum).into(),
            cost: cost(sum.usd, sum.nok),
        })
        .collect()
}

pub(super) fn spending(w: &AppWindow) {
    let c = w.global::<OrgConsole>();
    let directory = crate::org_view::groups::directory(w);
    let index = DATA.with_borrow_mut(|d| {
        let selected = d.targets.get(c.get_target_index() as usize).cloned();
        let names = member_names(&d.members);
        let mut targets = BTreeSet::new();
        targets.extend(d.groups.iter().cloned().map(Target::Group));
        for m in &d.members {
            targets.insert(Target::User(m.person.id.clone()));
            targets.extend(m.person.groups.iter().cloned().map(Target::Group));
        }
        targets.extend(d.budgets.iter().map(|b| b.target.clone()));
        // Each service row contributes exactly once, regardless of group memberships.
        let mut totals = (0., 0.);
        for u in &d.usage {
            totals.0 += u.usd;
            totals.1 += u.nok;
            targets.insert(Target::User(u.user_id.clone()));
            if let Some(group) = &u.group {
                targets.insert(Target::Group(group.clone()));
            }
        }
        c.set_total(cost(totals.0, totals.1));
        c.set_usage(model(usage_rows(&d.usage, &names)));
        d.targets = targets.into_iter().collect();
        let labels = d.targets.iter().map(|t| target_choice(t, &names, &directory).into()).collect();
        c.set_target_index(-1);
        c.set_targets(model(labels));
        c.set_caps(model(
            d.budgets
                .iter()
                .map(|b| CapRow {
                    target: target_name(&b.target, &names, &directory).into(),
                    setting_key: match &b.target {
                        Target::User(id) => format!("budgets.user.{id}.enforcement"),
                        Target::Group(slug) => format!("budgets.group.{slug}.enforcement"),
                    }
                    .into(),
                    // i18n: Usage and budgets, spent amount and monthly limit, both in US dollars
                    spend: tr!("Spent {0} of {1} USD", amount(b.spent), amount(b.monthly)).into(),
                    hard: b.mode == Enforcement::Hard,
                    exceeded: b.exceeded,
                    index: d.targets.binary_search(&b.target).unwrap() as i32,
                })
                .collect(),
        ));
        selected
            .and_then(|t| d.targets.binary_search(&t).ok())
            .map_or(-1, |i| i as i32)
    });
    choose(w, index);
}

pub(super) fn choose(w: &AppWindow, index: i32) {
    let c = w.global::<OrgConsole>();
    DATA.with_borrow(|d| {
        let t = d.targets.get(index as usize);
        let budget = d.budgets.iter().find(|b| Some(&b.target) == t);
        c.set_target_index(if t.is_some() { index } else { -1 });
        c.set_amount(
            budget
                .map(|b| b.monthly.to_string())
                .unwrap_or_default()
                .into(),
        );
        c.set_hard(budget.is_some_and(|b| b.mode == Enforcement::Hard));
    });
}
