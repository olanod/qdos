//! Command execution — dispatches [`CommandAction`]s to the backend or
//! local ECS operations.

use bevy::prelude::*;

use crate::backend::{Backend, Cmd};
use crate::core::hex;
use crate::navigation::{NavLevel, NavState};
use crate::rendering::canvas::MainCamera;
use crate::rendering::theme;
use crate::world::space::{AipeCell, ApiAipeId, Space, SpaceIndex, SpacePlacement};
use crate::world::wire::{self, WireConnection};

use super::{CommandAction, RunCommandEvent};

// ── System ─────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_commands(
    mut events: MessageReader<RunCommandEvent>,
    mut commands: Commands,
    backend: Option<Res<Backend>>,
    mut nav: ResMut<NavState>,
    mut placement: ResMut<SpacePlacement>,
    mut panel: ResMut<crate::ui::panel::PanelState>,
    camera_q: Query<&Transform, With<MainCamera>>,
    spaces: Query<(&SpaceIndex, &Transform), With<Space>>,
    space_data: Query<&Space>,
    cell_query: Query<(Entity, &AipeCell)>,
    aipe_ids: Query<&ApiAipeId>,
    wire_query: Query<(Entity, &WireConnection)>,
) {
    for RunCommandEvent(action) in events.read() {
        match action {
            // ── Space operations ────────────────────────────────────────
            CommandAction::CreateSpace { name } => {
                start_placement(name, &mut nav, &mut placement, &camera_q, &spaces);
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
                if let Some(ref backend) = backend {
                    if let Some(space_e) = nav.focused_space {
                        if let Ok(space) = space_data.get(space_e) {
                            let cell = qdos_system_api::H3Cell(u64::from(space.h3_cell));
                            backend.send(Cmd::CreateAipe(qdos_system_api::msg::aipe::CreateAipe {
                                username: name.clone(),
                                bio: String::new(),
                                space: cell,
                                skills: vec![],
                                spawned_by: None,
                            }));
                            info!(
                                "Creating aipe \"{name}\" in space \"{}\" (cell {:#x})",
                                space.name,
                                u64::from(space.h3_cell)
                            );
                        } else {
                            warn!("CreateAipe: focused space entity has no Space component");
                        }
                    } else {
                        warn!("CreateAipe: no focused space");
                    }
                } else {
                    warn!("CreateAipe: no backend");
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

            // ── Wire operations (local ECS) ────────────────────────────
            CommandAction::ConnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);
                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        wire::create_wire(&mut commands, s, t);
                        info!("Connected \"{source}\" → \"{target}\"");
                    }
                    (None, _) => warn!("Could not find aipe named \"{source}\""),
                    (_, None) => warn!("Could not find aipe named \"{target}\""),
                }
            }
            CommandAction::DisconnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);
                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        if wire::remove_wire(&mut commands, &wire_query, s, t) {
                            info!("Disconnected \"{source}\" ✕ \"{target}\"");
                        } else {
                            warn!("No wire found from \"{source}\" to \"{target}\"");
                        }
                    }
                    (None, _) => warn!("Could not find aipe named \"{source}\""),
                    (_, None) => warn!("Could not find aipe named \"{target}\""),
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
                nav.level = NavLevel::Cell;
                info!("Navigating to aipe");
            }
        }
    }
}

// ── Placement ──────────────────────────────────────────────────────────────

pub(super) fn start_placement(
    name: &str,
    nav: &mut NavState,
    placement: &mut SpacePlacement,
    camera_q: &Query<&Transform, With<MainCamera>>,
    spaces: &Query<(&SpaceIndex, &Transform), With<Space>>,
) {
    let cam_tf = camera_q.single().copied().unwrap_or(Transform::IDENTITY);

    let fwd = *cam_tf.forward();
    let board_center = if fwd.z.abs() > 1e-6 {
        let hit = cam_tf.translation + fwd * (-cam_tf.translation.z / fwd.z);
        hit.truncate()
    } else {
        cam_tf.translation.truncate()
    };

    let (qf, rf) = hex::pixel_to_axial(board_center, theme::GRID_HEX_RADIUS);
    let (start_q, start_r) = hex::axial_round(qf, rf);

    let occupied: Vec<(i32, i32)> = spaces
        .iter()
        .map(|(_, tf)| {
            let p = tf.translation.truncate();
            let (qf, rf) = hex::pixel_to_axial(p, theme::GRID_HEX_RADIUS);
            hex::axial_round(qf, rf)
        })
        .collect();

    let (cq, cr) = if occupied.contains(&(start_q, start_r)) {
        (1..=10)
            .flat_map(|ring| hex::hex_ring(start_q, start_r, ring))
            .find(|cell| !occupied.contains(cell))
            .unwrap_or((start_q, start_r))
    } else {
        (start_q, start_r)
    };

    placement.active = true;
    placement.confirmed = false;
    placement.name = name.to_string();
    placement.cursor_q = cq;
    placement.cursor_r = cr;

    nav.level = NavLevel::Home;
    info!("Placement mode for space \"{name}\"");
}
