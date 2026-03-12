mod camera;
pub mod input;
mod transition;
mod visuals;

pub mod state;

pub use state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

use bevy::prelude::*;

pub struct NavigationPlugin;

impl Plugin for NavigationPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(NavState::default())
            .insert_resource(CameraTarget::default())
            .insert_resource(PlanetTransition::default())
            .add_systems(
                Update,
                (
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
