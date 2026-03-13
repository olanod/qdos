mod camera;
pub mod input;
mod transition;
mod visuals;

pub mod state;

pub use state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

use bevy::prelude::*;

use crate::world::space::{Space, SpacePlacement};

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
/// When the user places a new space, `placement.pending_focus` is set to its
/// H3 cell.  The space entity is spawned via deferred `Commands`, so it only
/// appears in queries one frame later.  This system checks each frame whether
/// the pending space now exists and, if so, focuses it.
fn resolve_pending_focus(
    mut placement: ResMut<SpacePlacement>,
    mut nav: ResMut<NavState>,
    spaces: Query<(Entity, &Space)>,
) {
    let Some(target_cell) = placement.pending_focus else {
        return;
    };

    if let Some((entity, _)) = spaces.iter().find(|(_, s)| s.h3_cell == target_cell) {
        nav.focused_space = Some(entity);
        placement.pending_focus = None;
        info!("Auto-focused newly placed space");
    }
}
