//! Backend → ECS synchronisation.
//!
//! Systems that send commands to the backend and turn responses into
//! ECS entities (spaces, aipe cells) and panel data.

use bevy::prelude::*;

use qdos_system_api::AipeId;
use qdos_system_api::msg::aipe;
use qdos_system_api::msg::space::SpaceKind;

use crate::backend::{
    AipeDataReady, AipeDeletedEvt, AipeLogReady, AipeSkillsReady, AipeTasksReady, Backend,
    BackendError, Cmd, SpaceDataReady, SpaceDeletedEvt,
};
use crate::core::h3_grid;
use crate::navigation::NavState;
use crate::rendering::fonts::AppFonts;
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;
use crate::ui::panel::{LogEntry, LogKind, PanelState, SkillInfo, TaskInfo, TaskPriority};
use crate::world::space::{
    AIPE_MODEL_FILES, AipeModels, AipeStatus, ApiAipeId, CellConfig, InSpace, Space, SpaceConfig,
    SpaceIndex, WorldOrigin,
};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct SyncPlugin;

impl Plugin for SyncPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, request_initial_data).add_systems(
            Update,
            (
                // Entity sync (spawn/update), then deletion, then panel data flow.
                handle_space_data,
                handle_aipe_data,
                handle_space_deleted,
                handle_aipe_deleted,
                handle_errors,
                request_panel_data,
                handle_log_data,
                handle_skills_data,
                handle_tasks_data,
            )
                .chain(),
        );
    }
}

// ── Initial data request ────────────────────────────────────────────────────

fn request_initial_data(backend: Option<Res<Backend>>) {
    if let Some(backend) = backend {
        backend.send(Cmd::ListSpaces);
    }
}

// ── Space sync ──────────────────────────────────────────────────────────────

fn handle_space_data(
    mut events: MessageReader<SpaceDataReady>,
    backend: Option<Res<Backend>>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Option<Res<PaperTextures>>,
    fonts: Option<Res<AppFonts>>,
    mut aipe_models: Option<ResMut<AipeModels>>,
    mut world_origin: ResMut<WorldOrigin>,
    existing_spaces: Query<&Space>,
    space_indices: Query<&SpaceIndex>,
) {
    let Some(paper) = paper else { return };

    for SpaceDataReady(spaces) in events.read() {
        for info in spaces {
            let cell_index = match h3o::CellIndex::try_from(info.cell.0) {
                Ok(c) => c,
                Err(e) => {
                    warn!("Skipping space with invalid H3 cell {:#x}: {e}", info.cell.0);
                    continue;
                }
            };

            // Skip if a space with this cell already exists.
            if existing_spaces.iter().any(|s| s.h3_cell == cell_index) {
                continue;
            }

            // Set world origin from the first space we see.
            if world_origin.cell.is_none() {
                world_origin.cell = Some(cell_index);
            }

            let next_idx = space_indices
                .iter()
                .map(|si| si.0)
                .max()
                .map(|m| m + 1)
                .unwrap_or(0);

            let cell_u64 = info.cell.0;
            let tint_index = (cell_u64 % theme::SPACE_TINTS.len() as u64) as usize;
            let tilt_options = [-2.1_f32, 1.7, -1.4, 2.5, -1.9, 1.2, -2.3, 1.8];
            let rotation_deg = tilt_options[(cell_u64 % tilt_options.len() as u64) as usize];

            let name = space_kind_name(&info.kind);
            let color_override = info
                .meta
                .get("ui.space.color")
                .and_then(|s| parse_hex_color(s));

            let origin = world_origin.cell.unwrap();
            super::space::build_space_core(
                &mut commands,
                &mut meshes,
                &mut materials,
                &paper,
                &SpaceConfig {
                    name: &name,
                    tint_index,
                    rotation_deg,
                    h3_cell: cell_index,
                    origin,
                    scale: world_origin.scale,
                    index: next_idx,
                    cells: &[],
                    with_pop: true,
                    label_font: fonts.as_ref().map(|f| f.label.clone()),
                    color_override,
                },
                aipe_models.as_deref_mut(),
            );

            // Request aipes for this space.
            if let Some(ref backend) = backend {
                backend.send(Cmd::ListAipes { space: info.cell });
            }
        }
    }
}

fn space_kind_name(kind: &SpaceKind) -> String {
    match kind {
        SpaceKind::Home => "Home".into(),
        SpaceKind::Library => "Library".into(),
        SpaceKind::Workshop => "Workshop".into(),
        SpaceKind::Garden => "Garden".into(),
        SpaceKind::Store => "Store".into(),
        SpaceKind::ArtGallery => "Art Gallery".into(),
        SpaceKind::Shared => "Shared".into(),
        SpaceKind::Other(s) => s.clone(),
    }
}

// ── Aipe sync ───────────────────────────────────────────────────────────────

fn handle_aipe_data(
    mut events: MessageReader<AipeDataReady>,
    backend: Option<Res<Backend>>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Option<Res<PaperTextures>>,
    fonts: Option<Res<AppFonts>>,
    mut aipe_models: Option<ResMut<AipeModels>>,
    world_origin: Res<WorldOrigin>,
    spaces: Query<(Entity, &Space, &Transform)>,
    existing_aipes: Query<(&ApiAipeId, &InSpace)>,
) {
    let Some(paper) = paper else { return };
    let Some(origin) = world_origin.cell else {
        return;
    };

    for AipeDataReady(aipes) in events.read() {
        info!("AipeDataReady: {} aipe(s) in batch", aipes.len());
        for info in aipes {
            // Skip if this aipe already exists.
            if existing_aipes.iter().any(|(id, _)| id.0 == info.id.0) {
                info!(
                    "  Skipping aipe \"{}\" (id={}) — already exists",
                    info.username, info.id.0
                );
                continue;
            }

            let space_cell = match h3o::CellIndex::try_from(info.space.0) {
                Ok(c) => c,
                Err(_) => {
                    warn!(
                        "  Invalid H3 cell for aipe \"{}\": {:#x}",
                        info.username, info.space.0
                    );
                    continue;
                }
            };

            // Find the parent space entity.
            let Some((space_entity, _space, _space_tf)) =
                spaces.iter().find(|(_, s, _)| s.h3_cell == space_cell)
            else {
                warn!(
                    "  No space entity found for aipe \"{}\" (space cell {:#x})",
                    info.username, info.space.0
                );
                continue;
            };

            // Position aipe at its res14 cell if specified, otherwise pick next free child.
            let agent_h3 = info
                .cell
                .and_then(|c| h3o::CellIndex::try_from(c.0).ok())
                .or_else(|| {
                    let cell_index = existing_aipes
                        .iter()
                        .filter(|(_, in_space)| in_space.0 == space_entity)
                        .count();
                    let agent_h3_cells = h3_grid::children(space_cell, h3_grid::AGENT_RESOLUTION);
                    agent_h3_cells.get(cell_index).copied()
                });

            let cell_world = agent_h3
                .map(|c| h3_grid::cell_to_canvas_pos(c, origin, world_origin.scale))
                .unwrap_or_else(|| {
                    h3_grid::cell_to_canvas_pos(space_cell, origin, world_origin.scale)
                });

            let status = map_aipe_status(&info.status);
            let glyph = info
                .username
                .chars()
                .take(2)
                .collect::<String>()
                .to_uppercase();

            let tint = theme::space_tint((info.space.0 % theme::SPACE_TINTS.len() as u64) as usize);
            let tint_index = (info.space.0 % theme::SPACE_TINTS.len() as u64) as usize;

            let cell_cfg = CellConfig {
                name: &info.username,
                glyph: &glyph,
                status,
                queue_depth: 0,
            };

            // Determine model index from meta, or round-robin and persist.
            let model_index = if let Some(model_name) = info.meta.get("ui.model") {
                AIPE_MODEL_FILES.iter().position(|f| f == model_name)
            } else {
                // Pick via round-robin and persist the choice.
                let idx = aipe_models
                    .as_ref()
                    .map(|m| m.next % m.variants.len())
                    .unwrap_or(0);
                let chosen = AIPE_MODEL_FILES
                    .get(idx)
                    .copied()
                    .unwrap_or(AIPE_MODEL_FILES[0]);
                if let Some(ref backend) = backend {
                    backend.send(Cmd::SetMeta {
                        aipe: info.id,
                        key: "ui.model".into(),
                        value: chosen.into(),
                    });
                }
                Some(idx)
            };

            // Build a temporary SpaceConfig for the aipe cell builder.
            let space_cfg = SpaceConfig {
                name: "",
                tint_index,
                rotation_deg: 0.0,
                h3_cell: space_cell,
                origin,
                scale: world_origin.scale,
                index: 0,
                cells: &[],
                with_pop: false,
                label_font: fonts.as_ref().map(|f| f.label.clone()),
                color_override: None,
            };

            let cell_entity = super::space::spawn_aipe_cell(
                &mut commands,
                &mut meshes,
                &mut materials,
                &paper,
                &space_cfg,
                &cell_cfg,
                cell_world,
                tint,
                space_entity,
                true,
                agent_h3,
                aipe_models.as_deref_mut(),
                model_index,
            );

            commands.entity(cell_entity).insert(ApiAipeId(info.id.0));
            info!(
                "  Spawned aipe \"{}\" (id={}) at ({:.0},{:.0}), h3={:?}",
                info.username, info.id.0, cell_world.x, cell_world.y, agent_h3,
            );
        }
    }
}

fn map_aipe_status(api: &aipe::AipeStatus) -> AipeStatus {
    match api {
        aipe::AipeStatus::Idle => AipeStatus::Idle,
        aipe::AipeStatus::Working => AipeStatus::Active,
        aipe::AipeStatus::WaitingUser | aipe::AipeStatus::WaitingMachine => AipeStatus::Waiting,
        aipe::AipeStatus::Failure => AipeStatus::Error,
    }
}

// ── Panel data requests ─────────────────────────────────────────────────────

fn request_panel_data(
    mut panel: ResMut<PanelState>,
    backend: Option<Res<Backend>>,
    aipe_ids: Query<&ApiAipeId>,
    mut last_showing: Local<Option<Entity>>,
) {
    let changed = panel.showing != *last_showing;
    let refresh = panel.refresh_backend;

    if !changed && !refresh {
        return;
    }

    *last_showing = panel.showing;
    panel.refresh_backend = false;

    let Some(entity) = panel.showing else { return };
    let Some(backend) = backend else { return };
    let Ok(api_id) = aipe_ids.get(entity) else {
        return;
    };

    let aipe = AipeId(api_id.0);
    backend.send(Cmd::ReadLog { aipe, after: None });
    backend.send(Cmd::ListSkills(aipe));
    backend.send(Cmd::ListTasks(aipe));
}

// ── Panel data handlers ─────────────────────────────────────────────────────

fn handle_log_data(mut panel: ResMut<PanelState>, mut events: MessageReader<AipeLogReady>) {
    for AipeLogReady(entries) in events.read() {
        panel.log_entries.clear();
        for entry in entries {
            panel.log_entries.push(LogEntry {
                source: entry.source.clone(),
                text: entry.content.clone(),
                kind: if entry.source == "sys" || entry.source == "system" {
                    LogKind::System
                } else {
                    LogKind::Normal
                },
            });
        }
        panel.set_dirty();
    }
}

fn handle_skills_data(mut panel: ResMut<PanelState>, mut events: MessageReader<AipeSkillsReady>) {
    for AipeSkillsReady(skills) in events.read() {
        panel.skills = skills
            .iter()
            .map(|s| SkillInfo {
                icon: "*".into(),
                name: s.name.clone(),
                desc: s.version.clone(),
                active: true,
            })
            .collect();
        panel.set_dirty();
    }
}

fn handle_tasks_data(mut panel: ResMut<PanelState>, mut events: MessageReader<AipeTasksReady>) {
    for AipeTasksReady(tasks) in events.read() {
        panel.tasks = tasks
            .iter()
            .map(|t| TaskInfo {
                title: t.goal.clone(),
                meta: format!("assigned by: aipe #{}", t.assigned_by.0),
                priority: match &t.status {
                    aipe::TaskStatus::Pending => TaskPriority::Normal,
                    aipe::TaskStatus::InProgress => TaskPriority::High,
                    aipe::TaskStatus::Done => TaskPriority::Low,
                    aipe::TaskStatus::Failed(_) => TaskPriority::High,
                },
            })
            .collect();
        panel.set_dirty();
    }
}

// ── Deletion sync ──────────────────────────────────────────────────────────

fn handle_space_deleted(
    mut events: MessageReader<SpaceDeletedEvt>,
    mut commands: Commands,
    mut nav: ResMut<NavState>,
    mut panel: ResMut<PanelState>,
    spaces: Query<(Entity, &Space)>,
    children_q: Query<(Entity, &InSpace)>,
) {
    for SpaceDeletedEvt(cell) in events.read() {
        let cell_index = match h3o::CellIndex::try_from(cell.0) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let Some((space_e, _)) = spaces.iter().find(|(_, s)| s.h3_cell == cell_index) else {
            continue;
        };

        // Despawn child aipe cells.
        for (child_e, in_space) in children_q.iter() {
            if in_space.0 == space_e {
                // If the panel is showing this aipe, close it.
                if panel.showing == Some(child_e) {
                    panel.showing = None;
                    panel.open_target = 0.0;
                }
                commands.entity(child_e).despawn();
            }
        }

        // Clear nav if focused on this space.
        if nav.focused_space == Some(space_e) {
            nav.focused_space = None;
            nav.focused_cell = None;
        }

        commands.entity(space_e).despawn();
        info!("Despawned space {:?}", cell);
    }
}

fn handle_aipe_deleted(
    mut events: MessageReader<AipeDeletedEvt>,
    mut commands: Commands,
    mut nav: ResMut<NavState>,
    mut panel: ResMut<PanelState>,
    aipes: Query<(Entity, &ApiAipeId)>,
) {
    for AipeDeletedEvt(id) in events.read() {
        let Some((entity, _)) = aipes.iter().find(|(_, api_id)| api_id.0 == id.0) else {
            continue;
        };

        // If the panel is showing this aipe, close it.
        if panel.showing == Some(entity) {
            panel.showing = None;
            panel.open_target = 0.0;
        }

        // Clear nav focus if needed.
        if nav.focused_cell == Some(entity) {
            nav.focused_cell = None;
        }

        commands.entity(entity).despawn();
        info!("Despawned aipe {:?}", id);
    }
}

// ── Error handling ─────────────────────────────────────────────────────────

fn handle_errors(mut events: MessageReader<BackendError>, mut panel: ResMut<PanelState>) {
    for BackendError(msg) in events.read() {
        panel.log_entries.push(LogEntry {
            source: "err".into(),
            text: msg.clone(),
            kind: LogKind::Error,
        });
        panel.set_dirty();
    }
}

/// Parse a hex color string like "#D4B896" or "D4B896" into a Bevy Color.
fn parse_hex_color(s: &str) -> Option<Color> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::srgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0))
}
