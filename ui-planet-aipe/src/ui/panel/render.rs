//! Panel HTML generation and Blitz render sync.

use askama::Template;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::ui::blitz_render;
use crate::ui::command_bar::{BAR_DEFAULT_WIDTH, BAR_HEIGHT};
use crate::world::space::{AipeCell, AipeStatus, InSpace, Space};

use super::state::*;

// ── Render state (separate to avoid change-detection loops) ─────────────────

#[derive(Resource, Default)]
pub(super) struct PanelRenderState {
    handle: Option<Handle<Image>>,
}

// ── UI marker components ────────────────────────────────────────────────────

#[derive(Component)]
pub(super) struct PanelRoot;

#[derive(Component)]
pub(super) struct PanelImage;

// ── Spawn UI ────────────────────────────────────────────────────────────────

pub(super) fn spawn_panel_ui(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(-(PANEL_WIDTH as f32)),
                top: Val::Px(0.0),
                width: Val::Px(PANEL_WIDTH as f32),
                height: Val::Percent(100.0),
                ..default()
            },
            GlobalZIndex(800),
            Visibility::Visible,
            PanelRoot,
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::default(),
                Node {
                    width: Val::Px(PANEL_WIDTH as f32),
                    height: Val::Px(PANEL_HEIGHT as f32),
                    ..default()
                },
                PanelImage,
            ));
        });
}

// ── Slide animation ─────────────────────────────────────────────────────────

pub(super) fn panel_slide_animation(
    time: Res<Time>,
    mut panel: ResMut<PanelState>,
    mut root_q: Query<&mut Node, With<PanelRoot>>,
) {
    let dt = time.delta_secs();
    let diff = panel.slide_target - panel.slide_t;
    if diff.abs() < 0.001 {
        panel.slide_t = panel.slide_target;
    } else {
        panel.slide_t += diff * SLIDE_SPEED * dt;
        panel.slide_t = panel.slide_t.clamp(0.0, 1.0);
    }

    let eased = ease_out_cubic(panel.slide_t);
    let right_px = -(PANEL_WIDTH as f32) * (1.0 - eased);

    for mut node in root_q.iter_mut() {
        node.right = Val::Px(right_px);
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t1 = 1.0 - t;
    1.0 - t1 * t1 * t1
}

// ── HTML generation (Askama template) ───────────────────────────────────────

struct TabView {
    label: &'static str,
    active: bool,
}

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

/// Enum mirrored for Askama template matching.
#[allow(dead_code)]
enum ActiveTab {
    Conversation,
    Skills,
    Tasks,
    Machine,
}

#[derive(Template)]
#[template(path = "aipe_panel.html")]
struct AipePanelTemplate<'a> {
    width: u32,
    height: u32,
    spacer_height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    tabs: Vec<TabView>,
    active_tab: ActiveTab,
    log_entries: Vec<LogEntryView<'a>>,
    input_text: &'a str,
    input_focused: bool,
    input_hint: &'a str,
    skills: Vec<SkillView<'a>>,
    tasks: Vec<TaskView<'a>>,
}

fn panel_html(panel: &PanelState, cell: &AipeCell, height: u32) -> String {
    let (status_label, status_color, status_bg) = match cell.status {
        AipeStatus::Idle => ("idle", "#6B6560", "rgba(107, 101, 96, 0.08)"),
        AipeStatus::Active => ("active", "#4A8", "rgba(68, 170, 136, 0.12)"),
        AipeStatus::Waiting => ("waiting", "#C87C2A", "rgba(200, 124, 42, 0.12)"),
        AipeStatus::Error => ("error", "#C44", "rgba(204, 68, 68, 0.12)"),
    };

    let tabs: Vec<TabView> = PanelTab::all()
        .iter()
        .map(|&tab| TabView {
            label: tab.label(),
            active: tab == panel.active_tab,
        })
        .collect();

    let active_tab = match panel.active_tab {
        PanelTab::Conversation => ActiveTab::Conversation,
        PanelTab::Skills => ActiveTab::Skills,
        PanelTab::Tasks => ActiveTab::Tasks,
        PanelTab::Machine => ActiveTab::Machine,
    };

    let log_entries: Vec<LogEntryView> = panel
        .log_entries
        .iter()
        .map(|e| LogEntryView {
            source: &e.source,
            text: &e.text,
            kind: e.kind,
        })
        .collect();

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

    // Estimate content height to compute spacer that pushes content to bottom.
    // Top chrome: header(40) + divider(1) + tabs(32) + divider(1) = 74
    let top_chrome = 74_u32;
    let content_height = match panel.active_tab {
        PanelTab::Conversation => {
            let log_count = panel.log_entries.len().max(1) as u32;
            let input_lines = panel.input.lines().count().max(1) as u32;
            // log area: padding(16) + entries(16 each)
            // divider(1)
            // input area: padding(18) + box padding(16) + lines(16 each) + hint(18)
            16 + log_count * 16 + 1 + 18 + 16 + input_lines * 16 + 18
        }
        PanelTab::Skills => {
            let count = panel.skills.len().max(1) as u32;
            16 + count * 36
        }
        PanelTab::Tasks => {
            let count = panel.tasks.len().max(1) as u32;
            16 + count * 36
        }
        PanelTab::Machine => 160,
    };
    let spacer_height = height.saturating_sub(top_chrome + content_height);

    let input_hint = if panel.input_focused {
        if has_open_quote(&panel.input) {
            "open quote: enter = newline / shift+enter = send / esc = unfocus"
        } else {
            "enter = send / shift+enter = force send / esc = unfocus"
        }
    } else {
        "enter = focus input / tab = switch tabs / 1-4 = jump tab"
    };

    let tmpl = AipePanelTemplate {
        width: PANEL_WIDTH,
        height,
        spacer_height,
        glyph: &cell.glyph,
        name: &cell.name,
        status_label,
        status_color,
        status_bg,
        tabs,
        active_tab,
        log_entries,
        input_text: &panel.input,
        input_focused: panel.input_focused,
        input_hint,
        skills,
        tasks,
    };

    tmpl.render().expect("aipe panel template render failed")
}

// ── Sync UI (Blitz render) ──────────────────────────────────────────────────

#[derive(SystemParam)]
pub(super) struct PanelRenderer<'w, 's> {
    render_state: ResMut<'w, PanelRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Visibility, With<PanelRoot>>,
    img_q: Query<'w, 's, (&'static mut ImageNode, &'static mut Node), With<PanelImage>>,
    windows: Query<'w, 's, &'static Window>,
}

pub(super) fn sync_panel_ui(
    mut panel: ResMut<PanelState>,
    cells: Query<(&AipeCell, &InSpace)>,
    _spaces: Query<&Space>,
    mut renderer: PanelRenderer,
    time: Res<Time>,
) {
    let is_showing = panel.showing.is_some() && panel.slide_t > 0.001;

    for mut vis in renderer.root_q.iter_mut() {
        *vis = if is_showing {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    let Some(cell_entity) = panel.showing else {
        return;
    };

    // Tick the debounce cooldown.
    if panel.render_cooldown > 0.0 {
        panel.render_cooldown -= time.delta_secs();
    }

    if !panel.dirty && !panel.is_changed() {
        return;
    }

    // Debounce: skip this frame if cooldown hasn't elapsed, keep dirty flag.
    if panel.render_cooldown > 0.0 {
        return;
    }
    panel.dirty = false;
    panel.render_cooldown = RENDER_DEBOUNCE_SECS;

    let Ok((cell, _in_space)) = cells.get(cell_entity) else {
        return;
    };

    // Use logical (CSS) dimensions — physical sizes are already HiDPI-scaled.
    let (window_width, window_height) = renderer
        .windows
        .single()
        .map(|w| (w.resolution.width() as u32, w.resolution.height() as u32))
        .unwrap_or((800, PANEL_HEIGHT));

    // When the window is narrow the command bar goes full-width at the bottom;
    // shrink the panel so it doesn't render behind the bar.
    let bar_full_width = window_width < BAR_DEFAULT_WIDTH + 16 + PANEL_WIDTH;
    let bar_inset = if bar_full_width { BAR_HEIGHT } else { 0 };
    let panel_height = (window_height - bar_inset).max(400);

    let html = panel_html(&panel, cell, panel_height);

    let scale = renderer
        .windows
        .single()
        .map(|w| w.scale_factor())
        .unwrap_or(1.0);

    let handle = renderer.blitz.request_render(
        html,
        PANEL_WIDTH,
        panel_height,
        scale,
        &mut renderer.images,
        renderer.render_state.handle.as_ref(),
    );

    renderer.render_state.handle = Some(handle.clone());
    for (mut img_node, mut node) in renderer.img_q.iter_mut() {
        img_node.image = handle.clone();
        node.height = Val::Px(panel_height as f32);
    }
}
