use bevy::prelude::*;

use crate::rendering::theme;

// ── Navigation levels ───────────────────────────────────────────────────────

/// The five navigation levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavLevel {
    /// Level 0 — planet: slowly rotating globe showing H3 res1 cells.
    Planet,
    /// Level 1 — canvas: pan, Tab between zones, 1–9 jump.
    #[default]
    Canvas,
    /// Level 2 — inside a zone: arrow-keys between cells.
    Zone,
    /// Level 3 — cell focused: Enter opens panel, arrow-keys still move.
    Cell,
    /// Level 4 — panel open (placeholder for now).
    Panel,
}

impl NavLevel {
    pub fn label(self) -> &'static str {
        match self {
            NavLevel::Planet => "PLANET",
            NavLevel::Canvas => "CANVAS",
            NavLevel::Zone => "ZONE",
            NavLevel::Cell => "CELL",
            NavLevel::Panel => "PANEL",
        }
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

/// Global navigation state.
#[derive(Resource)]
pub struct NavState {
    pub level: NavLevel,
    pub focused_zone: Option<Entity>,
    pub focused_cell: Option<Entity>,
}

impl Default for NavState {
    fn default() -> Self {
        Self {
            level: NavLevel::Canvas,
            focused_zone: None,
            focused_cell: None,
        }
    }
}

/// Drives the camera position and zoom.  Other systems write to this and
/// `animate_camera` smoothly lerps the actual camera toward the goal.
#[derive(Resource)]
pub struct CameraTarget {
    /// Point on the board (z = 0) that should appear at screen centre.
    pub center: Vec2,
    /// Distance from the board surface (controls zoom).
    pub distance: f32,
}

impl Default for CameraTarget {
    fn default() -> Self {
        Self {
            center: Vec2::ZERO,
            distance: theme::CAMERA_DISTANCE,
        }
    }
}

/// Tracks the animated transition between Planet and Canvas views.
#[derive(Resource, Default)]
pub struct PlanetTransition {
    /// Current phase of the transition, if any.
    pub phase: TransitionPhase,
    /// Crossfade factor: 0.0 = full globe, 1.0 = full canvas.
    /// Used by visibility systems to blend between the two views.
    pub crossfade: f32,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum TransitionPhase {
    /// No transition running.
    #[default]
    Idle,
    /// Rotating globe to face the target cell, then zooming in.
    ZoomingIn {
        /// Globe rotation at the start of the transition.
        start_rot: Quat,
        /// The target rotation for the globe (so the zone faces camera).
        target_rot: Quat,
        /// Progress 0..1.
        progress: f32,
    },
    /// Zooming out from canvas to planet.
    ZoomingOut {
        /// Progress 0..1.
        progress: f32,
    },
}
