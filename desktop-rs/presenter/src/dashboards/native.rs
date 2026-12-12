//! Projection of the visible tree only. IDs survive insertion, sorting and
//! data refresh. Positional keys are a fallback for legacy, unkeyed specs.
use super::*;
use clarp_core::dashboards::{NativeDashboardHeader, NativeGroup};
use std::collections::HashMap;

/// A safe default for Save as Type. The display name keeps its original script.
pub fn suggested_type_id(title: &str) -> String {
    let mut slug = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if slug.is_empty() {
        return "custom-view".into();
    }
    // A bare word like "report" or "data" can be a built-in type.
    // Hyphenated suggestions avoid reserving those names on the client.
    if !slug.contains('-') || !slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug = format!("view-{slug}");
    }
    slug.truncate(64);
    slug.trim_end_matches('-').to_owned()
}

#[derive(Default, Debug)]
pub struct NativeState {
    pub filters: HashMap<String, String>,
    pub sorted: HashMap<String, (usize, bool)>,
    pub tabs: HashMap<String, String>,
    pub expanded: HashMap<String, bool>,
    pub selections: HashMap<String, Vec<String>>,
}

impl NativeState {
    pub fn sort(&mut self, key: String, column: usize) {
        let descending = self.sorted.get(&key) == Some(&(column, false));
        self.sorted.insert(key, (column, descending));
    }
}

fn key(path: &str, id: &str) -> String {
    if id.is_empty() {
        path.to_owned()
    } else {
        format!("id:{}:{id}", id.len())
    }
}

fn heading(h: &NativeDashboardHeader) -> DashBlockVm {
    let mut b = DashBlockVm::empty("header");
    b.title = h.title.clone();
    b.subtitle = h.subtitle.clone();
    b.body = h.badge.clone();
    b.tone = h.badge_tone.as_str().to_owned();
    b
}

fn matches_filter<'a>(cells: impl IntoIterator<Item = &'a String>, filter: &str) -> bool {
    filter.is_empty() || cells.into_iter().any(|s| s.to_lowercase().contains(filter))
}

fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    let number = |s: &str| s.trim().parse::<f64>().ok().filter(|f| f.is_finite());
    match (number(a), number(b)) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        _ => natural_order(&a.to_lowercase(), &b.to_lowercase()),
    }
}

/// The numeric part of a telemetry label is a number even with a prefix
/// or unit. Compare decimal runs by length and then by digits so long IDs
/// remain exact and `worker 2` precedes `worker 10`.
fn natural_order(mut a: &str, mut b: &str) -> std::cmp::Ordering {
    fn digits(text: &str) -> (&str, &str) {
        text.split_at(text.bytes().take_while(u8::is_ascii_digit).count())
    }
    while let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (left, after_left) = digits(a);
            let (right, after_right) = digits(b);
            let left = left.trim_start_matches('0');
            let right = right.trim_start_matches('0');
            let order = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
            if !order.is_eq() {
                return order;
            }
            a = after_left;
            b = after_right;
        } else {
            let order = x.cmp(&y);
            if !order.is_eq() {
                return order;
            }
            a = &a[x.len_utf8()..];
            b = &b[y.len_utf8()..];
        }
    }
    a.len().cmp(&b.len())
}

pub fn project_with_state(
    spec: &NativeDashboardSpec,
    state: &NativeState,
) -> (Vec<DashBlockVm>, Vec<NativeDashboardAction>) {
    let mut out = vec![];
    let mut actions = vec![];
    let mut filter = String::new();
    for (index, section) in spec.sections.iter().enumerate() {
        if !section.title.is_empty() || !section.subtitle.is_empty() {
            let mut b = DashBlockVm::empty("section-header");
            b.title = section.title.to_uppercase();
            b.subtitle = section.subtitle.clone();
            out.push(b);
        }
        let mut projection = Projection {
            state,
            actions: &mut actions,
            in_column: false,
        };
        projection.blocks(&section.blocks, &index.to_string(), &mut filter, &mut out);
    }
    (out, actions)
}

struct Projection<'a> {
    state: &'a NativeState,
    actions: &'a mut Vec<NativeDashboardAction>,
    in_column: bool,
}

impl Projection<'_> {
    fn blocks(
        &mut self,
        blocks: &[NativeDashboardBlock],
        path: &str,
        filter: &mut String,
        out: &mut Vec<DashBlockVm>,
    ) {
        for (index, block) in blocks.iter().enumerate() {
            let path = format!("{path}/{index}");
            match block {
                NativeDashboardBlock::Group {
                    kind,
                    group,
                    expanded,
                    items,
                } => {
                    let id = key(&path, &group.id);
                    if !group.title.is_empty() && kind != "collapsible" {
                        let mut b = DashBlockVm::empty("section-header");
                        b.title = group.title.clone();
                        out.push(b);
                    }
                    match kind.as_str() {
                        "tabs" => {
                            let mut b = DashBlockVm::empty("tabs");
                            b.key = id.clone();
                            b.choices = items
                                .iter()
                                .enumerate()
                                .map(|(i, item)| {
                                    (key(&i.to_string(), &item.id), item.title.clone())
                                })
                                .collect();
                            let selected = self
                                .state
                                .tabs
                                .get(&id)
                                .and_then(|k| b.choices.iter().position(|(choice, _)| choice == k))
                                .unwrap_or(0);
                            if let Some(item) = items.get(selected) {
                                b.active = b.choices[selected].0.clone();
                                let child = format!("{id}/{}", b.active);
                                out.push(b);
                                self.blocks(&item.blocks, &child, &mut filter.clone(), out);
                            }
                        }
                        "collapsible" => {
                            let open = *self.state.expanded.get(&id).unwrap_or(expanded);
                            let mut b = DashBlockVm::empty("collapsible");
                            b.key = id.clone();
                            b.title = group.title.clone();
                            b.active = open.to_string();
                            out.push(b);
                            if open {
                                self.blocks(&group.blocks, &id, &mut filter.clone(), out);
                            }
                        }
                        "split" | "columns" => self.columns(items, &id, filter, out),
                        _ => self.blocks(&group.blocks, &id, filter, out),
                    }
                }
                NativeDashboardBlock::Filter { id, placeholder } => {
                    let mut b = DashBlockVm::empty("filter");
                    b.key = key(&path, id);
                    b.filter = self.state.filters.get(&b.key).cloned().unwrap_or_default();
                    *filter = b.filter.trim().to_lowercase();
                    b.body = placeholder.clone();
                    out.push(b);
                }
                NativeDashboardBlock::Table {
                    id,
                    dense,
                    sortable,
                    filterable,
                    headers,
                    rows,
                } => {
                    let mut b = DashBlockVm::empty("table");
                    b.key = key(&path, id);
                    b.dense = *dense;
                    b.sortable = *sortable;
                    b.filterable = *filterable;
                    if b.filterable {
                        b.filter = self.state.filters.get(&b.key).cloned().unwrap_or_default();
                    }
                    let local = b.filter.trim().to_lowercase();
                    b.total = rows.len();
                    b.table_headers = headers.clone();
                    let count = rows
                        .iter()
                        .map(Vec::len)
                        .max()
                        .unwrap_or(0)
                        .max(headers.len());
                    for i in headers.len()..count {
                        b.table_headers.push((i + 1).to_string());
                    }
                    let mut visible: Vec<_> = rows
                        .iter()
                        .filter(|r| matches_filter(*r, filter) && matches_filter(*r, &local))
                        .collect();
                    if b.sortable
                        && let Some(&(column, reverse)) = self.state.sorted.get(&b.key)
                        && column < count
                    {
                        b.sort_column = Some(column);
                        b.descending = reverse;
                        visible.sort_by(|a, b| {
                            let order = compare(
                                a.get(column).map_or("", String::as_str),
                                b.get(column).map_or("", String::as_str),
                            );
                            if reverse { order.reverse() } else { order }
                        });
                    }
                    b.selected_row = self.state.selections.get(&b.key).and_then(|row| {
                        if let Some(index) = visible.iter().position(|v| *v == row) {
                            return Some(index);
                        }
                        // Rows are arrays without an identity field. If a
                        // value changed, follow a unique leading label.
                        let name = row.first().filter(|s| !s.is_empty())?;
                        let mut matches = visible
                            .iter()
                            .enumerate()
                            .filter(|(_, v)| v.first() == Some(name));
                        let (index, _) = matches.next()?;
                        matches.next().is_none().then_some(index)
                    });
                    b.table_rows = visible.into_iter().cloned().collect();
                    out.push(b);
                }
                NativeDashboardBlock::Header(h) => out.push(heading(h)),
                NativeDashboardBlock::Text { kind, body } => {
                    let mut b = DashBlockVm::empty(kind);
                    b.body = body.clone();
                    out.push(b);
                }
                _ => leaf(block, out, self.actions, filter),
            }
        }
    }

    // Slint models cannot be recursive. Use independent vertical lanes
    // within a band. Deeper splits stack inside their parent lane.
    fn columns(
        &mut self,
        items: &[NativeGroup],
        path: &str,
        filter: &str,
        out: &mut Vec<DashBlockVm>,
    ) {
        let mut band = DashBlockVm::empty("columns");
        for (i, item) in items.iter().enumerate() {
            let mut lane = vec![];
            if !item.title.is_empty() {
                let mut b = DashBlockVm::empty("section-header");
                b.title = item.title.clone();
                lane.push(b);
            }
            let mut child = Projection {
                state: self.state,
                actions: self.actions,
                in_column: true,
            };
            child.blocks(
                &item.blocks,
                &format!("{path}/{}", key(&i.to_string(), &item.id)),
                &mut filter.to_owned(),
                &mut lane,
            );
            if self.in_column {
                out.extend(lane);
            } else {
                band.lanes.push(lane);
            }
        }
        if !band.lanes.is_empty() {
            out.push(band);
        }
    }
}

fn leaf(
    block: &NativeDashboardBlock,
    out: &mut Vec<DashBlockVm>,
    actions: &mut Vec<NativeDashboardAction>,
    filter: &str,
) {
    match block {
        NativeDashboardBlock::Metrics { columns, items } => {
            let cols = (*columns).clamp(1, 3) as usize;
            for chunk in items.chunks(cols) {
                let mut b = DashBlockVm::empty("metrics");
                b.columns = cols as i32;
                b.metrics = chunk
                    .iter()
                    .map(|m| DashMetricTileVm {
                        label: m.label.clone(),
                        value: m.value.clone(),
                        delta: m.delta.clone(),
                        tone: m.tone.as_str().to_owned(),
                    })
                    .collect();
                out.push(b);
            }
        }
        NativeDashboardBlock::Progress { items } => {
            let mut b = DashBlockVm::empty("progress");
            b.progress = items
                .iter()
                .map(|p| {
                    let r = p.ratio();
                    DashProgressRowVm {
                        label: p.label.clone(),
                        detail: p.detail.clone(),
                        ratio: r as f32,
                        percent_label: format!("{}%", (r * 100.0).round() as i32),
                        tone: p.tone.as_str().to_owned(),
                    }
                })
                .collect();
            out.push(b);
        }
        NativeDashboardBlock::Chart {
            title,
            items,
            style,
        } => {
            let max_val = items
                .iter()
                .map(|c| c.value.abs())
                .fold(0.0_f64, f64::max)
                .max(1e-9);
            let mut b = DashBlockVm::empty("chart");
            b.title = title.clone();
            b.style = style.clone();
            let min = items
                .iter()
                .map(|c| c.value / max_val)
                .fold(f64::INFINITY, f64::min);
            let max = items
                .iter()
                .map(|c| c.value / max_val)
                .fold(f64::NEG_INFINITY, f64::max);
            b.bars = items
                .iter()
                .map(|c| DashChartBarVm {
                    label: c.label.clone(),
                    value_label: format_number(c.value),
                    ratio: if matches!(style.as_str(), "line" | "sparkline") {
                        if min == max {
                            0.5
                        } else {
                            ((c.value / max_val - min) / (max - min)) as f32
                        }
                    } else {
                        (c.value / max_val) as f32
                    },
                    tone: c.tone.as_str().to_owned(),
                })
                .collect();
            out.push(b);
        }
        NativeDashboardBlock::List { items } | NativeDashboardBlock::Timeline { items } => {
            let mut b =
                DashBlockVm::empty(if matches!(block, NativeDashboardBlock::Timeline { .. }) {
                    "timeline"
                } else {
                    "list"
                });
            b.rows = items
                .iter()
                .filter(|row| {
                    matches_filter([&row.title, &row.subtitle, &row.badge, &row.value], filter)
                })
                .map(|item| {
                    let action_index = if let Some(act) = &item.action {
                        let idx = actions.len() as i32;
                        actions.push(act.clone());
                        idx
                    } else {
                        -1
                    };
                    DashListRowVm {
                        title: item.title.clone(),
                        subtitle: item.subtitle.clone(),
                        value: item.value.clone(),
                        badge: item.badge.clone(),
                        tone: item.tone.as_str().to_owned(),
                        action_index,
                    }
                })
                .collect();
            out.push(b);
        }
        NativeDashboardBlock::Pills { items } => {
            let mut b = DashBlockVm::empty("pills");
            b.pills = items
                .iter()
                .map(|p| DashPillItemVm {
                    label: p.label.clone(),
                    tone: p.tone.as_str().to_owned(),
                })
                .collect();
            out.push(b);
        }
        NativeDashboardBlock::Actions { items } => {
            let mut b = DashBlockVm::empty("actions");
            b.actions = items
                .iter()
                .map(|a| {
                    let idx = actions.len() as i32;
                    actions.push(a.action.clone());
                    DashActionButtonVm {
                        label: a.label.clone(),
                        style: a.style.clone(),
                        action_index: idx,
                    }
                })
                .collect();
            out.push(b);
        }
        NativeDashboardBlock::Card {
            title, body, tone, ..
        } => {
            let mut b = DashBlockVm::empty("card");
            b.title = title.clone();
            b.body = body.clone();
            b.tone = tone.as_str().to_owned();
            out.push(b);
        }
        NativeDashboardBlock::Divider => {
            out.push(DashBlockVm::empty("divider"));
        }
        _ => unreachable!("layout handled before projecting leaves"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::{dashboards::native_artifact, update_feeds};
    use serde_json::json;

    #[test]
    fn native_ui_saves_avoid_builtin_ids_and_invalid_title_characters() {
        assert_eq!(suggested_type_id("Pod Labs Command"), "pod-labs-command");
        assert_eq!(suggested_type_id("Report"), "view-report");
        assert_eq!(suggested_type_id("Data!"), "view-data");
        assert_eq!(suggested_type_id("3 jobs"), "view-3-jobs");
        assert_eq!(suggested_type_id("重要な結果"), "custom-view");
        let long = "a".repeat(63);
        assert_eq!(suggested_type_id(&format!("{long} b")), long);
        assert_eq!(suggested_type_id(&"a".repeat(90)).len(), 64);
    }

    #[test]
    fn native_ui_tables_preserve_selection_on_value_changes_and_respect_opt_out() {
        let spec = dashboards::parse_native_spec(&json!({"blocks":[
            {"id":"status","type":"table","sortable":false,"filterable":false,
             "headers":["Zone","Load"],"rows":[["Beta",12],["Alpha",2]]}
        ]}))
        .unwrap();
        let key = project_native_blocks(&spec).0[0].key.clone();
        let mut state = NativeState::default();
        state.filters.insert(key.clone(), "missing".into());
        state.sort(key.clone(), 1);
        state
            .selections
            .insert(key, vec!["Alpha".into(), "4".into()]);
        let (blocks, _) = project_with_state(&spec, &state);
        let b = &blocks[0];
        assert_eq!(b.selected_row, Some(1));
        assert_eq!(b.table_rows.len(), 2);
        assert!(b.filter.is_empty() && b.sort_column.is_none());
    }

    #[test]
    fn native_ui_numeric_order_survives_units_and_unicode_labels() {
        for (small, large) in [
            ("Worker 2", "worker 10"),
            ("Øst 7.9", "Øst 12.1"),
            ("12 ms", "101 ms"),
            ("-1.5", "-0.1"),
            ("Node 9007199254740992", "Node 9007199254740993"),
        ] {
            assert!(compare(small, large).is_lt());
            assert!(compare(large, small).is_gt());
        }
        assert!(compare("East 02", "east 2").is_eq());
    }

    #[test]
    fn native_ui_bound_layout_and_stable_controls() {
        let mut row: serde_json::Value = serde_json::from_str(r#"{
            "type":"native_ui", "artifact_id":"a", "title":"Hosts",
            "payload":{"schema":"pod_ui_v1","revision":5,
                "definition":{"spec":{"blocks":[{"body":"{{secret}}"}]}},
                "spec":{"blocks":[{"body":"mobile"}]},
                "desktop_layout":{"blocks":[
                    {"type":"filter_bar","id":"global"},
                    {"type":"tabs","id":"pages","items":[
                        {"id":"first","title":"Start","blocks":[{"body":"Overview"}]},
                        {"id":"next","title":"Hosts","blocks":[
                            {"type":"collapsible","id":"details","blocks":[
                                {"type":"split","items":[
                                    {"blocks":[{"type":"table","id":"hosts","headers":["Host","Load"],
                                        "rows":[["West","10"],["west","2"],["East","3"],["West","N/A"]]}]},
                                    {"blocks":[{"type":"timeline","items":[
                                        {"title":"West","action":{"id":"probe","payload":{"index":1}}},
                                        {"title":"East","action":{"id":"unused"}}
                                    ]}]}
                                ]}
                            ]}
                        ]}
                    ]}
                ]}
            }
        }"#).unwrap();
        let full = native_artifact(&row).unwrap();
        update_feeds::flatten(&mut row);
        assert_eq!(native_artifact(&row).unwrap(), full);
        assert!(row.get("definition").is_none());
        let mut state = NativeState::default();
        let (initial, actions) = project_with_state(&full.spec, &state);
        assert_eq!(initial[2].body, "Overview");
        assert!(actions.is_empty());
        state
            .tabs
            .insert(initial[1].key.clone(), initial[1].choices[1].0.clone());
        state.filters.insert(initial[0].key.clone(), "WEST".into());
        let (closed, actions) = project_with_state(&full.spec, &state);
        assert!(actions.is_empty());
        state.expanded.insert(closed[2].key.clone(), true);
        let (open, actions) = project_with_state(&full.spec, &state);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].payload, json!({"index":1}));
        let table = &open[3].lanes[0][0];
        assert_eq!(table.table_rows.len(), 3);
        state.sort(table.key.clone(), 1);
        state
            .selections
            .insert(table.key.clone(), table.table_rows[0].clone());
        row["desktop_layout"]["blocks"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"type":"divider"}));
        let (new, _) = project_with_state(&native_artifact(&row).unwrap().spec, &state);
        let sorted = &new[4].lanes[0][0];
        assert_eq!(sorted.table_rows[0][1], "2");
        assert_eq!(sorted.selected_row, Some(1));
        state.filters.insert(table.key.clone(), "10".into());
        let (filtered, _) = project_with_state(&full.spec, &state);
        assert_eq!(filtered[3].lanes[0][0].table_rows.len(), 1);
    }
}
