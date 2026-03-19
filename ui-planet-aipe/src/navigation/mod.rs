mod camera;
pub mod input;
mod transition;
mod visuals;

pub mod state;

pub use state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

use bevy::prelude::*;

use crate::world::space::{AipeCell, Placement, PlacementKind, Space};

pub struct NavigationPlugin;

impl Plugin for NavigationPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(NavState::default())
            .insert_resource(CameraTarget::default())
            .insert_resource(PlanetTransition::default())
            .add_systems(
                Update,
                (
                    resolve_pending_focus,
                    input::nav_input,
                    transition::planet_transition,
                    input::placement_input,
                    camera::update_camera_target,
                    camera::animate_camera,
                    visuals::draw_focus_ring,
                    visuals::draw_placement_cursor,
                    visuals::cell_focus_elevation,
                    visuals::space_focus_glow,
                    visuals::dim_inactive_spaces,
                    visuals::update_transition_fade,
                    visuals::update_level_hint,
                    visuals::patch_level_hint_fonts,
                )
                    .chain(),
            )
            .add_systems(
                Startup,
                (visuals::spawn_level_hint, visuals::spawn_transition_fade),
            );
    }
}

/// Resolve a pending auto-focus from placement.
///
/// After confirming a placement, `placement.pending_focus` holds the H3 cell
/// of the just-created entity.  The entity appears one frame later (deferred
/// `Commands`), so this system checks each frame whether it has arrived.
fn resolve_pending_focus(
    mut placement: ResMut<Placement>,
    mut nav: ResMut<NavState>,
    spaces: Query<(Entity, &Space)>,
    cells: Query<(Entity, &AipeCell)>,
) {
    let Some(target_cell) = placement.pending_focus else {
        return;
    };

    match &placement.kind {
        // After placement completes, kind is None — check both.
        None | Some(PlacementKind::Space) => {
            if let Some((entity, _)) = spaces.iter().find(|(_, s)| s.h3_cell == target_cell) {
                nav.focused_space = Some(entity);
                placement.pending_focus = None;
                info!("Auto-focused newly placed space");
            }
        }
        _ => {}
    }

    if placement.pending_focus.is_some() {
        if let Some((entity, _)) = cells.iter().find(|(_, c)| c.h3_cell == Some(target_cell)) {
            nav.focused_cell = Some(entity);
            placement.pending_focus = None;
            info!("Auto-focused newly placed aipe");
        }
    }
}
