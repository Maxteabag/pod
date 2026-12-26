//! The groups a member can see, by name, and the scopes they may set rules
//! for. Administrators read them from the directory; everyone else, and
//! servers without a directory, use the member's own profile.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use clarp_core::tr;
use clarp_net::org_console::GroupDirectory;
use clarp_presenter::org_governance::{Directory, readable_slug};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{console, current_client};
use crate::{
    AppWindow, NavEntry, OrgBridge, OrgDirectoryUserItem, OrgGovBridge, OrgGroupItem, OrgPick,
};

/// A search shows this many people; more typing narrows it.
const MATCHES: usize = 5;

#[derive(Default)]
struct Groups {
    directory: Option<BTreeMap<String, String>>,
    loading: bool,
    mine: BTreeSet<String>,
    managed: BTreeSet<String>,
}

thread_local! {
    static GROUPS: RefCell<Groups> = RefCell::new(Groups::default());
}

pub(super) fn clear(w: &AppWindow) {
    GROUPS.replace(Groups::default());
    sync(w);
}

pub(super) fn set_profile(w: &AppWindow, mine: &[String], managed: &[String]) {
    GROUPS.with_borrow_mut(|g| {
        g.mine = mine.iter().cloned().collect();
        g.managed = managed.iter().cloned().collect();
    });
    sync(w);
}

pub(super) fn set_directory(w: &AppWindow, directory: &GroupDirectory) {
    GROUPS.with_borrow_mut(|g| {
        g.loading = false;
        g.directory = Some(
            directory
                .slugs
                .iter()
                .map(|slug| (slug.clone(), directory.names.get(slug).cloned().unwrap_or_else(|| readable_slug(slug))))
                .collect(),
        );
    });
    sync(w);
}

/// The next visit reads the directory again, after a group was added.
pub(super) fn forget_directory() {
    GROUPS.with_borrow_mut(|g| g.directory = None);
}

/// Reads the directory once per session. Only administrators may.
pub(super) fn load(w: &AppWindow) {
    let known = GROUPS.with_borrow(|g| g.loading || g.directory.is_some());
    if known || !w.global::<OrgGovBridge>().get_is_org_admin() {
        return;
    }
    let Some((runtime, client, cfg)) = current_client(w) else { return };
    if !cfg.has_session() || cfg.org_id.is_empty() {
        return;
    }
    GROUPS.with_borrow_mut(|g| g.loading = true);
    let generation = console::epoch();
    runtime.spawn(async move {
        let directory = client.group_directory(&cfg.org_id).await;
        let _ = slint::invoke_from_event_loop(move || {
            if generation != console::epoch() {
                return;
            }
            let Some(w) = crate::window() else { return };
            match directory {
                Ok(directory) => {
                    set_directory(&w, &directory);
                    console::name_groups(&w);
                }
                // The profile's groups stay in use; the next visit tries again.
                Err(_) => GROUPS.with_borrow_mut(|g| g.loading = false),
            }
        });
    });
}

/// The names behind the slugs and member IDs in rows.
pub(super) fn directory(w: &AppWindow) -> Directory {
    Directory {
        groups: GROUPS.with_borrow(|g| g.directory.clone().unwrap_or_default()),
        people: w
            .global::<OrgBridge>()
            .get_directory_users()
            .iter()
            .filter(|user| !user.display_name.trim().is_empty())
            .map(|user| (user.id.to_string(), user.display_name.to_string()))
            .collect(),
    }
}

/// The scope a new rule or item starts with.
pub(super) fn first_scope(w: &AppWindow) -> SharedString {
    w.global::<OrgBridge>().get_scope_ids().row_data(0).unwrap_or_else(|| "org".into())
}

fn list(items: Vec<SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items))
}

fn sync(w: &AppWindow) {
    let admin = w.global::<OrgGovBridge>().get_is_org_admin();
    let rows: Vec<OrgGroupItem> = GROUPS.with_borrow(|g| {
        let mut all: BTreeMap<&String, String> =
            g.mine.iter().chain(&g.managed).map(|slug| (slug, readable_slug(slug))).collect();
        all.extend(g.directory.iter().flatten().map(|(slug, name)| (slug, name.clone())));
        all.into_iter()
            .map(|(slug, name)| OrgGroupItem {
                slug: slug.into(),
                name: name.into(),
                mine: g.mine.contains(slug),
                manageable: admin || g.managed.contains(slug),
            })
            .collect()
    });
    let picks: Vec<OrgPick> = rows
        .iter()
        .map(|group| OrgPick {
            id: group.slug.clone(),
            label: group.name.clone(),
        })
        .collect();
    let manageable = || rows.iter().filter(|group| group.manageable);
    let group_labels: Vec<SharedString> = manageable().map(|group| group.name.clone()).collect();
    let group_ids: Vec<SharedString> = manageable().map(|group| group.slug.clone()).collect();
    let mut labels = Vec::new();
    let mut ids: Vec<SharedString> = Vec::new();
    if admin {
        // i18n: Organization forms, choice: the rule or item applies to every member
        labels.push(tr!("Everyone").into());
        ids.push("org".into());
    }
    labels.extend(group_labels.iter().cloned());
    ids.extend(group_ids.iter().map(|slug| SharedString::from(format!("group:{slug}"))));
    let b = w.global::<OrgBridge>();
    b.set_scope_labels(list(labels));
    b.set_scope_ids(list(ids));
    b.set_group_labels(list(group_labels));
    b.set_group_ids(list(group_ids));
    b.set_group_picks(ModelRc::new(VecModel::from(picks)));
    b.set_groups(ModelRc::new(VecModel::from(rows)));
    // A group administrator cannot open the organization's own rules.
    if !admin && b.get_scope_ids().row_count() > 0 {
        let first = first_scope(w);
        if b.get_policy_target() == "org" {
            choose_policy(w, &first);
        }
        if w.global::<OrgGovBridge>().get_routing_scope() == "org" {
            choose_routing(w, &first);
        }
    }
    super::enterprise_gov::sync_names(w);
}

pub(super) fn choose_policy(w: &AppWindow, scope: &str) {
    let b = w.global::<OrgBridge>();
    let slug = scope.strip_prefix("group:");
    b.set_policy_target(if slug.is_some() { "group" } else { "org" }.into());
    b.set_policy_group_slug(slug.unwrap_or_default().into());
    super::policy_editor::forget(w);
}

pub(super) fn choose_routing(w: &AppWindow, scope: &str) {
    let g = w.global::<OrgGovBridge>();
    let slug = scope.strip_prefix("group:");
    g.set_routing_scope(if slug.is_some() { "group" } else { "org" }.into());
    g.set_routing_group_slug(slug.unwrap_or_default().into());
    // The form still shows the last scope's rules.
    g.set_routing_loaded(false);
}

fn people_matching(users: impl Iterator<Item = OrgDirectoryUserItem>, query: &str) -> Vec<OrgDirectoryUserItem> {
    let needle = query.trim().to_lowercase();
    users
        .filter(|user| {
            !needle.is_empty()
                && [&user.display_name, &user.email].iter().any(|field| field.to_lowercase().contains(&needle))
        })
        .take(MATCHES)
        .collect()
}

pub(super) fn wire(b: &OrgBridge<'_>) {
    b.on_index_of(|ids, id| ids.iter().position(|known| known == id).map_or(-1, |at| at as i32));
    let pages = |entries: ModelRc<NavEntry>| entries.iter().filter(|entry| !entry.heading && !entry.hidden).collect::<Vec<_>>();
    b.on_page_labels(move |entries| list(pages(entries).into_iter().map(|entry| entry.label).collect()));
    b.on_page_ids(move |entries| list(pages(entries).into_iter().map(|entry| entry.id).collect()));
    b.on_people_matching(|users, query| ModelRc::new(VecModel::from(people_matching(users.iter(), &query))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_found_by_name_or_email_and_never_all_listed() {
        let user = |id: &str, name: &str, email: &str| OrgDirectoryUserItem {
            id: id.into(), display_name: name.into(), email: email.into(), ..Default::default()
        };
        let mut users = vec![user("a", "Alice Morgan", "am@example.org"), user("b", "Bo", "bo@example.org")];
        let ids = |users: &[OrgDirectoryUserItem], query: &str| {
            people_matching(users.iter().cloned(), query).into_iter().map(|u| u.id.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(ids(&users, " MORGAN "), ["a"]);
        assert_eq!(ids(&users, "bo@"), ["b"]);
        assert!(ids(&users, "  ").is_empty() && ids(&users, "nobody").is_empty());
        users.extend((0..9).map(|n| user(&n.to_string(), "Chris", "")));
        assert_eq!(ids(&users, "chris").len(), MATCHES);
    }
}
