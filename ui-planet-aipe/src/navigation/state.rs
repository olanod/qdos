use bevy::prelude::*;

use crate::rendering::theme;

// ── Navigation levels ───────────────────────────────────────────────────────

/// The five navigation levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavLevel {
    /// Level 0 — planet: slowly rotating globe showing H3 res1 cells.
    Planet,
    /// Level 1 — home: pan, Tab between spaces, 1–9 jump.
    #[default]
    Home,
    /// Level 2 — inside a space: arrow-keys between cells.
    Space,
    /// Level 3 — cell focused: Enter opens panel, arrow-keys still move.
    Cell,
    /// Level 4 — panel open (placeholder for now).
    Panel,
}

impl NavLevel {
    pub fn label(self) -> &'static str {
        match self {
            NavLevel::Planet => "PLANET",
            NavLevel::Home => "HOME",
            NavLevel::Space => "SPACE",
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
    pub focused_space: Option<Entity>,
    pub focused_cell: Option<Entity>,
}

impl Default for NavState {
    fn default() -> Self {
        Self {
            level: NavLevel::Home,
            focused_space: None,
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
    /// Camera tilt in degrees from vertical (0 = top-down, 90 = eye-level).
    pub tilt_deg: f32,
}

impl Default for CameraTarget {
    fn default() -> Self {
        Self {
            center: Vec2::ZERO,
            distance: theme::CAMERA_DISTANCE,
            tilt_deg: theme::CAMERA_TILT_DEG,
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
        /// The target rotation for the globe (so the space faces camera).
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
