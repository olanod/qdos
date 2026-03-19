//! HTML template generation for panel cards and tab pills.

use askama::Template;

use crate::world::space::AipeCell;

use super::state::*;

// ── View types ──────────────────────────────────────────────────────────────

struct LogEntryView<'a> {
    source: &'a str,
    text: &'a str,
    kind: LogKind,
}

struct SkillView<'a> {
    icon: &'a str,
    name: &'a str,
    desc: &'a str,
    active: bool,
}

struct TaskView<'a> {
    title: &'a str,
    meta: &'a str,
    priority: TaskPriority,
    priority_label: &'a str,
}

struct TabPillView {
    label: &'static str,
    active: bool,
}

// ── Askama templates ────────────────────────────────────────────────────────

#[derive(Template)]
#[template(path = "card_log.html")]
struct CardLogTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    log_entries: Vec<LogEntryView<'a>>,
}

#[derive(Template)]
#[template(path = "card_skills.html")]
struct CardSkillsTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    skills: Vec<SkillView<'a>>,
}

#[derive(Template)]
#[template(path = "card_tasks.html")]
struct CardTasksTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    tasks: Vec<TaskView<'a>>,
}

#[derive(Template)]
#[template(path = "card_machine.html")]
struct CardMachineTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
}

#[derive(Template)]
#[template(path = "tab_pills.html")]
struct TabPillsTemplate {
    width: u32,
    scroll_offset: i32,
    tabs: Vec<TabPillView>,
}

/// Approximate rendered width of a single pill in pixels.
/// Each character ~7px at 11px font + 28px horizontal padding + 2px border + 3px gap.
fn pill_width(label: &str) -> i32 {
    label.len() as i32 * 7 + 28 + 2 + 3
}

// ── Public API ──────────────────────────────────────────────────────────────

pub(super) fn card_html(
    panel: &PanelState,
    cell: &AipeCell,
    tab: PanelTab,
    card_w: u32,
    card_h: u32,
) -> String {
    let (status_label, status_color, status_bg) = cell.status.status_info();
    let glyph = &cell.glyph;
    let name = &cell.name;
    let width = card_w;
    let height = card_h;

    match tab {
        PanelTab::Conversation => {
            let log_entries: Vec<LogEntryView> = panel
                .log_entries
                .iter()
                .map(|e| LogEntryView {
                    source: &e.source,
                    text: &e.text,
                    kind: e.kind,
                })
                .collect();
            CardLogTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                log_entries,
            }
            .render()
            .expect("card_log template render failed")
        }
        PanelTab::Skills => {
            let skills: Vec<SkillView> = panel
                .skills
                .iter()
                .map(|s| SkillView {
                    icon: &s.icon,
                    name: &s.name,
                    desc: &s.desc,
                    active: s.active,
                })
                .collect();
            CardSkillsTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                skills,
            }
            .render()
            .expect("card_skills template render failed")
        }
        PanelTab::Tasks => {
            let tasks: Vec<TaskView> = panel
                .tasks
                .iter()
                .map(|t| TaskView {
                    title: &t.title,
                    meta: &t.meta,
                    priority: t.priority,
                    priority_label: t.priority.label(),
                })
                .collect();
            CardTasksTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                tasks,
            }
            .render()
            .expect("card_tasks template render failed")
        }
        PanelTab::Machine => CardMachineTemplate {
            width,
            height,
            glyph,
            name,
            status_label,
            status_color,
            status_bg,
        }
        .render()
        .expect("card_machine template render failed"),
    }
}

pub(super) fn pills_html(active: PanelTab, width: u32) -> String {
    let all = PanelTab::all();
    let tabs: Vec<TabPillView> = all
        .iter()
        .map(|&tab| TabPillView {
            label: tab.label(),
            active: tab == active,
        })
        .collect();

    // Compute total width of all pills and the offset to the active pill.
    let active_idx = active.index().unwrap_or(0);
    let mut offset_to_active: i32 = 0;
    let mut active_w: i32 = 0;
    let mut total_w: i32 = 0;
    for (i, tab) in all.iter().enumerate() {
        let w = pill_width(tab.label());
        if i < active_idx {
            offset_to_active += w;
        }
        if i == active_idx {
            active_w = w;
        }
        total_w += w;
    }

    // If everything fits, center the row; otherwise scroll to show the active pill.
    let scroll_offset = if total_w <= width as i32 {
        (width as i32 - total_w) / 2
    } else {
        // Center the active pill in the available width.
        let centered = (width as i32 / 2) - offset_to_active - (active_w / 2);
        // Clamp so we don't scroll past the edges.
        let min_offset = width as i32 - total_w;
        centered.clamp(min_offset, 0)
    };

    TabPillsTemplate {
        width,
        scroll_offset,
        tabs,
    }
    .render()
    .expect("tab_pills template render failed")
}
