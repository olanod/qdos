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
    tabs: Vec<TabPillView>,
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
        PanelTab::Machine => {
            CardMachineTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
            }
            .render()
            .expect("card_machine template render failed")
        }
    }
}

pub(super) fn pills_html(active: PanelTab) -> String {
    let tabs: Vec<TabPillView> = PanelTab::all()
        .iter()
        .map(|&tab| TabPillView {
            label: tab.label(),
            active: tab == active,
        })
        .collect();
    TabPillsTemplate { tabs }
        .render()
        .expect("tab_pills template render failed")
}
