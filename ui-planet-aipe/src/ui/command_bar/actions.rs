//! Command execution — dispatches [`CommandAction`]s to the backend or
//! local ECS operations.

use bevy::prelude::*;

use crate::backend::{Backend, Cmd};
use crate::core::h3_grid;
use crate::navigation::{NavLevel, NavState};
use crate::rendering::canvas::MainCamera;
use crate::world::space::{ApiAipeId, Placement, PlacementKind, Space, SpaceIndex, WorldOrigin};

use super::{CommandAction, RunCommandEvent};

// ── System ─────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_commands(
    mut events: MessageReader<RunCommandEvent>,
    backend: Option<Res<Backend>>,
    mut nav: ResMut<NavState>,
    mut placement: ResMut<Placement>,
    mut panel: ResMut<crate::ui::panel::PanelState>,
    camera_q: Query<&Transform, With<MainCamera>>,
    spaces: Query<(&SpaceIndex, &Transform), With<Space>>,
    space_data: Query<&Space>,
    aipe_ids: Query<&ApiAipeId>,
    world_origin: Res<WorldOrigin>,
) {
    for RunCommandEvent(action) in events.read() {
        match action {
            // ── Space operations ────────────────────────────────────────
            CommandAction::CreateSpace { name } => {
                start_space_placement(name, &mut nav, &mut placement, &camera_q, &spaces, &world_origin);
            }
            CommandAction::DeleteSpace { entity } => {
                if let Some(ref backend) = backend {
                    if let Ok(space) = space_data.get(*entity) {
                        let cell = qdos_system_api::H3Cell(u64::from(space.h3_cell));
                        backend.send(Cmd::DeleteSpace(cell));
                        info!("Deleting space \"{}\"", space.name);
                    }
                }
            }

            // ── Aipe operations ────────────────────────────────────────
            CommandAction::CreateAipe { name } => {
                if let Some(space_e) = nav.focused_space {
                    if let Ok(space) = space_data.get(space_e) {
                        start_aipe_placement(name, &mut nav, &mut placement, space.h3_cell);
                    } else {
                        warn!("CreateAipe: focused space entity has no Space component");
                    }
                } else {
                    warn!("CreateAipe: no focused space — must be inside a space");
                }
            }
            CommandAction::DeleteAipe { entity } => {
                if let Some(ref backend) = backend {
                    if let Ok(api_id) = aipe_ids.get(*entity) {
                        backend.send(Cmd::DeleteAipe(qdos_system_api::AipeId(api_id.0)));
                        info!("Deleting aipe");
                    }
                }
            }

            // ── Skill operations ───────────────────────────────────────
            CommandAction::InstallSkill { skill } => {
                if let Some(ref backend) = backend {
                    if let Some(cell_e) = nav.focused_cell {
                        if let Ok(api_id) = aipe_ids.get(cell_e) {
                            backend.send(Cmd::InstallSkill {
                                aipe: qdos_system_api::AipeId(api_id.0),
                                skill: skill.clone(),
                            });
                            info!("Installing skill \"{skill}\"");
                            panel.refresh_backend = true;
                        }
                    }
                }
            }
            CommandAction::UninstallSkill { skill } => {
                if let Some(ref backend) = backend {
                    if let Some(cell_e) = nav.focused_cell {
                        if let Ok(api_id) = aipe_ids.get(cell_e) {
                            backend.send(Cmd::UninstallSkill {
                                aipe: qdos_system_api::AipeId(api_id.0),
                                skill: skill.clone(),
                            });
                            info!("Uninstalling skill \"{skill}\"");
                            panel.refresh_backend = true;
                        }
                    }
                }
            }

            // ── Task operations ────────────────────────────────────────
            CommandAction::AssignTask { goal } => {
                if let Some(ref backend) = backend {
                    if let Some(cell_e) = nav.focused_cell {
                        if let Ok(api_id) = aipe_ids.get(cell_e) {
                            let aipe_id = qdos_system_api::AipeId(api_id.0);
                            backend.send(Cmd::AssignTask {
                                aipe: aipe_id,
                                task: qdos_system_api::msg::aipe::CreateTask {
                                    goal: goal.clone(),
                                    assigned_by: aipe_id,
                                },
                            });
                            info!("Assigning task \"{goal}\"");
                            panel.refresh_backend = true;
                        }
                    }
                }
            }

            // ── Execution ──────────────────────────────────────────────
            CommandAction::Exec { script } => {
                if let Some(ref backend) = backend {
                    if let Some(cell_e) = nav.focused_cell {
                        if let Ok(api_id) = aipe_ids.get(cell_e) {
                            backend.send(Cmd::Exec {
                                aipe: qdos_system_api::AipeId(api_id.0),
                                script: script.clone(),
                            });
                            info!("Executing script");
                            panel.refresh_backend = true;
                        }
                    }
                }
            }

            // ── Navigation (local) ─────────────────────────────────────
            CommandAction::FocusSpace { entity } => {
                nav.focused_space = Some(*entity);
                nav.level = NavLevel::Space;
                info!("Navigating to space");
            }
            CommandAction::FocusAipe { entity } => {
                nav.focused_cell = Some(*entity);
                nav.level = NavLevel::Space;
                info!("Navigating to aipe");
            }
        }
    }
}

// ── Placement helpers ───────────────────────────────────────────────────────

fn start_space_placement(
    name: &str,
    nav: &mut NavState,
    placement: &mut Placement,
    camera_q: &Query<&Transform, With<MainCamera>>,
    spaces: &Query<(&SpaceIndex, &Transform), With<Space>>,
    world_origin: &WorldOrigin,
) {
    let cam_tf = camera_q.single().copied().unwrap_or(Transform::IDENTITY);

    let fwd = *cam_tf.forward();
    let board_center = if fwd.z.abs() > 1e-6 {
        let hit = cam_tf.translation + fwd * (-cam_tf.translation.z / fwd.z);
        hit.truncate()
    } else {
        cam_tf.translation.truncate()
    };

    let Some(origin) = world_origin.cell else {
        placement.kind = Some(PlacementKind::Space);
        placement.name = name.to_string();
        placement.cursor_cell = None;
        nav.level = NavLevel::Home;
        info!("Placement mode for space \"{name}\"");
        return;
    };

    let start_cell = h3_grid::canvas_pos_to_cell(
        board_center,
        origin,
        world_origin.scale,
        h3_grid::SPACE_RESOLUTION,
    );

    let occupied: Vec<h3o::CellIndex> = spaces
        .iter()
        .map(|(_, tf)| {
            h3_grid::canvas_pos_to_cell(
                tf.translation.truncate(),
                origin,
                world_origin.scale,
                h3_grid::SPACE_RESOLUTION,
            )
        })
        .collect();

    let cursor_cell = if !occupied.contains(&start_cell) {
        start_cell
    } else {
        start_cell
            .grid_disk::<Vec<_>>(10)
            .into_iter()
            .find(|c| !occupied.contains(c))
            .unwrap_or(start_cell)
    };

    placement.kind = Some(PlacementKind::Space);
    placement.name = name.to_string();
    placement.cursor_cell = Some(cursor_cell);

    nav.level = NavLevel::Home;
    info!("Placement mode for space \"{name}\"");
}

fn start_aipe_placement(
    name: &str,
    nav: &mut NavState,
    placement: &mut Placement,
    space_cell: h3o::CellIndex,
) {
    placement.kind = Some(PlacementKind::Aipe { space_cell });
    placement.name = name.to_string();
    // cursor_cell initialized by placement_input on first frame.
    placement.cursor_cell = None;

    nav.level = NavLevel::Space;
    info!(
        "Placement mode for aipe \"{}\" in space {:#x}",
        name,
        u64::from(space_cell),
    );
}
