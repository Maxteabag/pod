//! Projection of the visible tree only. IDs survive insertion, sorting and
//! data refresh. Positional keys are a fallback for legacy, unkeyed specs.
use super::*;
use clarp_core::dashboards::{NativeDashboardAction, NativeDashboardHeader, NativeGroup};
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
    b.badge = h.badge.clone();
    b.badge_count = h.badge_count.map_or(-1, |c| c.min(i32::MAX as u32) as i32);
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

/// What a list row or an image runs. It has no button of its own to name or style.
fn unlabelled(action: &NativeDashboardAction) -> NativeActionItem {
    NativeActionItem { action: action.clone(), ..NativeActionItem::default() }
}

pub fn project_with_state(
    spec: &NativeDashboardSpec,
    state: &NativeState,
) -> (Vec<DashBlockVm>, Vec<NativeActionItem>) {
    let mut out = vec![];
    let mut actions = vec![];
    let mut filter = String::new();
    for (index, section) in spec.sections.iter().enumerate() {
        if !section.title.is_empty() || !section.subtitle.is_empty() {
            let mut b = DashBlockVm::empty("section-header");
            b.title = section.title.clone();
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
    actions: &'a mut Vec<NativeActionItem>,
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
                NativeDashboardBlock::Hero {
                    eyebrow,
                    title,
                    subtitle,
                    badge,
                    tone,
                    primary_action,
                    secondary_action,
                    ..
                } => {
                    let mut b = DashBlockVm::empty("hero");
                    b.eyebrow = eyebrow.clone();
                    b.title = title.clone();
                    b.subtitle = subtitle.clone();
                    b.badge = badge.clone();
                    b.tone = tone.as_str().to_owned();
                    for act in [primary_action.as_ref(), secondary_action.as_ref()]
                        .into_iter()
                        .flatten()
                    {
                        let idx = self.actions.len() as i32;
                        self.actions.push(act.clone());
                        b.actions.push(DashActionButtonVm {
                            label: act.label.clone(),
                            style: act.style.clone(),
                            action_index: idx,
                        });
                    }
                    out.push(b);
                }
                NativeDashboardBlock::Grid { columns, blocks } => {
                    let cols = (*columns).clamp(2, 3) as usize;
                    for (row_idx, chunk) in blocks.chunks(cols).enumerate() {
                        if self.in_column {
                            let mut child = Projection {
                                state: self.state,
                                actions: self.actions,
                                in_column: true,
                            };
                            child.blocks(
                                chunk,
                                &format!("{path}/g{row_idx}"),
                                &mut filter.clone(),
                                out,
                            );
                        } else {
                            let mut band = DashBlockVm::empty("columns");
                            band.columns = cols as i32;
                            for (col_idx, item) in chunk.iter().enumerate() {
                                let mut lane = vec![];
                                let mut child = Projection {
                                    state: self.state,
                                    actions: self.actions,
                                    in_column: true,
                                };
                                child.blocks(
                                    std::slice::from_ref(item),
                                    &format!("{path}/g{row_idx}/{col_idx}"),
                                    &mut filter.clone(),
                                    &mut lane,
                                );
                                band.lanes.push(lane);
                            }
                            if !band.lanes.is_empty() {
                                out.push(band);
                            }
                        }
                    }
                }
                NativeDashboardBlock::Disclosure {
                    id,
                    title,
                    subtitle,
                    badge,
                    tone,
                    expanded,
                    blocks,
                } => {
                    let key_id = key(&path, id);
                    let open = *self.state.expanded.get(&key_id).unwrap_or(expanded);
                    let mut b = DashBlockVm::empty("disclosure");
                    b.key = key_id.clone();
                    b.title = title.clone();
                    b.subtitle = subtitle.clone();
                    b.badge = badge.clone();
                    b.tone = tone.as_str().to_owned();
                    b.active = open.to_string();
                    out.push(b);
                    if open {
                        self.blocks(blocks, &key_id, &mut filter.clone(), out);
                    }
                }
                NativeDashboardBlock::Group {
                    kind,
                    group,
                    expanded,
                    selected: default_selected,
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
                                .map(|(i, item)| DashChoiceVm {
                                    key: key(&i.to_string(), &item.id),
                                    label: item.title.clone(),
                                    badge: item.badge.clone(),
                                })
                                .collect();
                            let selected = self
                                .state
                                .tabs
                                .get(&id)
                                .and_then(|k| b.choices.iter().position(|c| &c.key == k))
                                .or_else(|| {
                                    (!default_selected.is_empty()).then(|| {
                                        items
                                            .iter()
                                            .position(|item| item.id == *default_selected)
                                    })?
                                })
                                .unwrap_or(0);
                            if let Some(item) = items.get(selected) {
                                b.active = b.choices[selected].key.clone();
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
                NativeDashboardBlock::Code {
                    title,
                    language,
                    code,
                    max_lines,
                    copyable,
                } => {
                    let mut b = DashBlockVm::empty("code");
                    b.title = title.clone();
                    b.language = language.clone();
                    b.body = code.clone();
                    b.copyable = *copyable;
                    b.max_lines = max_lines.map_or(0, |n| n.min(i32::MAX as u32) as i32);
                    out.push(b);
                }
                NativeDashboardBlock::Kv { title, items } => {
                    let mut b = DashBlockVm::empty("kv");
                    b.title = title.clone();
                    b.rows = items
                        .iter()
                        .filter(|row| matches_filter([&row.title, &row.value], filter))
                        .map(|item| DashListRowVm {
                            title: item.title.clone(),
                            subtitle: String::new(),
                            time: String::new(),
                            value: item.value.clone(),
                            badge: String::new(),
                            tone: item.tone.as_str().to_owned(),
                            copyable: item.copyable,
                            action_index: -1,
                        })
                        .collect();
                    out.push(b);
                }
                NativeDashboardBlock::Input {
                    id,
                    label,
                    placeholder,
                    button_label,
                    action_id,
                    payload_key,
                } => {
                    let mut b = DashBlockVm::empty("input");
                    b.key = key(&path, id);
                    b.label = label.clone();
                    b.placeholder = placeholder.clone();
                    b.button_label = button_label.clone();
                    b.action_id = action_id.clone();
                    b.payload_key = payload_key.clone();
                    out.push(b);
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
                NativeDashboardBlock::Image {
                    src,
                    alt,
                    caption,
                    aspect_ratio,
                    height,
                    action,
                } => {
                    let mut b = DashBlockVm::empty("image");
                    b.key = path;
                    b.media_src = src.clone();
                    b.media_alt = alt.clone();
                    b.media_caption = caption.clone();
                    b.media_aspect = aspect_ratio.unwrap_or(0.0);
                    b.media_height = height.unwrap_or(0.0);
                    if let Some(act) = action {
                        b.action_index = self.actions.len() as i32;
                        self.actions.push(unlabelled(act));
                    }
                    out.push(b);
                }
                NativeDashboardBlock::Audio {
                    src,
                    title,
                    subtitle,
                    duration_sec,
                } => {
                    let mut b = DashBlockVm::empty("audio");
                    b.key = path;
                    b.media_src = src.clone();
                    b.title = title.clone();
                    b.subtitle = subtitle.clone();
                    if let Some(secs) = duration_sec {
                        b.media_duration_ms = (secs * 1000.0).round() as i64;
                        let total = secs.round() as u64;
                        let mins = total / 60;
                        let rem = total % 60;
                        b.media_duration_label = format!("{mins}:{rem:02}");
                    }
                    out.push(b);
                }
                NativeDashboardBlock::Video {
                    src,
                    poster,
                    title,
                    caption,
                    aspect_ratio,
                } => {
                    let mut b = DashBlockVm::empty("video");
                    b.key = path;
                    b.media_src = src.clone();
                    b.media_poster = poster.clone();
                    b.title = title.clone();
                    b.media_caption = caption.clone();
                    b.media_aspect = aspect_ratio.unwrap_or(0.0);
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
    actions: &mut Vec<NativeActionItem>,
    filter: &str,
) {
    match block {
        NativeDashboardBlock::Metrics { columns, items } => {
            let cols = (*columns).clamp(1, 4) as usize;
            // Avoid a 3+1 orphan row when 4 metrics are given with columns=3:
            // let MetricGrid render 4-up on wide viewports and 2x2 when narrower.
            let chunk_size = if items.len() == 4 && cols == 3 { 4 } else { cols };
            for chunk in items.chunks(chunk_size) {
                let mut b = DashBlockVm::empty("metrics");
                b.columns = chunk_size as i32;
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
            subtitle,
            unit,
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
            b.subtitle = subtitle.clone();
            b.unit = unit.clone();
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
                .map(|c| {
                    let formatted = format_number(c.value);
                    let value_label = if unit.is_empty() {
                        formatted
                    } else if unit.starts_with('%') {
                        format!("{formatted}{unit}")
                    } else {
                        format!("{formatted} {unit}")
                    };
                    DashChartBarVm {
                        label: c.label.clone(),
                        value_label,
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
                    }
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
                    matches_filter(
                        [&row.title, &row.subtitle, &row.time, &row.badge, &row.value],
                        filter,
                    )
                })
                .map(|item| {
                    let action_index = if let Some(act) = &item.action {
                        let idx = actions.len() as i32;
                        actions.push(unlabelled(act));
                        idx
                    } else {
                        -1
                    };
                    DashListRowVm {
                        title: item.title.clone(),
                        subtitle: item.subtitle.clone(),
                        time: item.time.clone(),
                        value: item.value.clone(),
                        badge: item.badge.clone(),
                        tone: item.tone.as_str().to_owned(),
                        copyable: item.copyable,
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
                    actions.push(a.clone());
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
#[path = "native_tests.rs"]
mod tests;
