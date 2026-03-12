//! Test harness: headless Bevy app with mock backend and keyboard simulation.
//!
//! Provides [`TestApp`] — a stripped-down Bevy app (no window, no GPU) that
//! can be driven frame-by-frame with programmatic input.

#![allow(dead_code)]

use bevy::input::keyboard::Key;
use bevy::input::ButtonState;
use bevy::prelude::*;

use paper_monkey::backend::{mock, Backend, BackendPlugin};
use paper_monkey::navigation::{NavLevel, NavState};
use paper_monkey::ui::input_focus::InputFocusPlugin;
use paper_monkey::ui::panel::{PanelState, PanelTab};
use paper_monkey::world::space::{
    AipeCell, AipeStatus, InSpace, Space, SpaceIndex, SpacePlacement, WorldOrigin,
};

// ── Mock backend ────────────────────────────────────────────────────────────

/// Build a [`Backend`] using the shared mock configuration.
pub fn mock_backend() -> Backend {
    mock::mock_backend()
}

// ── Keyboard simulation ─────────────────────────────────────────────────────

/// Helper to simulate keyboard input in a Bevy world.
pub struct FakeKeyboard<'w> {
    world: &'w mut World,
}

impl<'w> FakeKeyboard<'w> {
    pub fn new(world: &'w mut World) -> Self {
        Self { world }
    }

    /// Simulate pressing a key (will be `just_pressed` for one update cycle).
    pub fn press(&mut self, key: KeyCode) {
        self.world.resource_mut::<ButtonInput<KeyCode>>().press(key);
    }

    /// Simulate releasing a key.
    pub fn release(&mut self, key: KeyCode) {
        self.world
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    /// Send a character input event (for text input systems that read KeyboardInput).
    pub fn type_char(&mut self, c: &str) {
        self.world
            .write_message(bevy::input::keyboard::KeyboardInput {
                key_code: KeyCode::Unidentified(
                    bevy::input::keyboard::NativeKeyCode::Unidentified,
                ),
                logical_key: Key::Character(c.into()),
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window: Entity::PLACEHOLDER,
            });
    }

    /// Send a logical key event (Escape, Enter, Backspace, etc.).
    pub fn type_key(&mut self, code: KeyCode, logical: Key) {
        self.world
            .write_message(bevy::input::keyboard::KeyboardInput {
                key_code: code,
                logical_key: logical,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window: Entity::PLACEHOLDER,
            });
    }

    /// Reset all key state (pressed + just_pressed + just_released).
    /// Use between frames so that re-pressing a key triggers `just_pressed`.
    pub fn clear(&mut self) {
        self.world
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }
}

// ── Headless logic plugin ───────────────────────────────────────────────────

/// Registers only the data/logic parts of the app — no rendering, no GPU,
/// no windows.  Systems that need `Assets<Mesh>`, Blitz, windows, etc.
/// are excluded.
struct HeadlessLogicPlugin;

impl Plugin for HeadlessLogicPlugin {
    fn build(&self, app: &mut App) {
        // Space resources (no demo spawn, no animations).
        app.insert_resource(SpacePlacement::default())
            .insert_resource(WorldOrigin::default());

        // Navigation — only the data resources and input system.
        app.insert_resource(NavState::default())
            .insert_resource(paper_monkey::navigation::CameraTarget::default())
            .insert_resource(paper_monkey::navigation::PlanetTransition::default())
            .add_systems(Update, paper_monkey::navigation::input::nav_input);

        // Input focus.
        app.add_plugins(InputFocusPlugin);

        // Panel — only the state and input systems, not the rendering.
        app.insert_resource(PanelState::default());
        app.add_systems(
            Update,
            (
                paper_monkey::ui::panel::panel_lifecycle,
                paper_monkey::ui::panel::panel_nav_input,
                paper_monkey::ui::panel::panel_text_input,
            )
                .chain(),
        );

        // Backend event processing.
        app.add_plugins(BackendPlugin);
    }
}

// ── Test app builder ────────────────────────────────────────────────────────

/// A headless Bevy app for integration testing.
pub struct TestApp {
    pub app: App,
}

impl TestApp {
    /// Build a headless test app with the given backend.
    pub fn new(backend: Backend) -> Self {
        let mut app = App::new();

        app.add_plugins(MinimalPlugins);
        app.init_resource::<ButtonInput<KeyCode>>();
        app.add_message::<bevy::input::keyboard::KeyboardInput>();

        app.insert_resource(backend);
        app.add_plugins(HeadlessLogicPlugin);

        Self { app }
    }

    pub fn tick(&mut self) {
        self.app.update();
    }

    pub fn tick_n(&mut self, n: usize) {
        for _ in 0..n {
            self.app.update();
        }
    }

    pub fn res<R: Resource>(&self) -> &R {
        self.app.world().resource::<R>()
    }

    pub fn world_mut(&mut self) -> &mut World {
        self.app.world_mut()
    }

    pub fn keyboard(&mut self) -> FakeKeyboard<'_> {
        FakeKeyboard::new(self.app.world_mut())
    }
}

// ── Scenario helpers ────────────────────────────────────────────────────────

/// Spawn a space + cell entities for testing.  Returns (space_entity, cell_entity).
pub fn spawn_space_with_cell(
    app: &mut TestApp,
    space_name: &str,
    cell_name: &str,
    cell_glyph: &str,
    space_idx: usize,
    status: AipeStatus,
) -> (Entity, Entity) {
    let space_entity = app
        .world_mut()
        .spawn((
            Space {
                name: space_name.into(),
                rotation_deg: 0.0,
                h3_cell: h3o::CellIndex::try_from(0x8c2830828d4d3ff_u64).unwrap(),
            },
            SpaceIndex(space_idx),
            Transform::from_xyz(space_idx as f32 * 200.0, 0.0, 0.0),
        ))
        .id();

    let cell_entity = app
        .world_mut()
        .spawn((
            AipeCell {
                name: cell_name.into(),
                glyph: cell_glyph.into(),
                status,
                queue_depth: 0,
                h3_cell: None,
            },
            InSpace(space_entity),
            Transform::from_xyz(space_idx as f32 * 200.0, 0.0, 0.1),
        ))
        .id();

    (space_entity, cell_entity)
}

/// Jump to Home level with focused_space set.
pub fn goto_home(app: &mut TestApp) {
    let mut nav = app.world_mut().resource_mut::<NavState>();
    nav.level = NavLevel::Home;
    nav.focused_space = None;
    nav.focused_cell = None;
    app.tick();
}

/// Jump to Space level viewing a specific space.
pub fn goto_space(app: &mut TestApp, space_entity: Entity) {
    let mut nav = app.world_mut().resource_mut::<NavState>();
    nav.level = NavLevel::Space;
    nav.focused_space = Some(space_entity);
    nav.focused_cell = None;
    app.tick();
}

/// Jump to Cell level viewing a specific cell.
pub fn goto_cell(app: &mut TestApp, space_entity: Entity, cell_entity: Entity) {
    let mut nav = app.world_mut().resource_mut::<NavState>();
    nav.level = NavLevel::Cell;
    nav.focused_space = Some(space_entity);
    nav.focused_cell = Some(cell_entity);
    app.tick();
}

/// Jump the app to a specific nav state without manual navigation.
pub fn goto_panel(app: &mut TestApp, tab: PanelTab) {
    let space_entity = app
        .world_mut()
        .query_filtered::<Entity, With<Space>>()
        .iter(app.world_mut())
        .next();

    let space_entity = space_entity.unwrap_or_else(|| {
        app.world_mut()
            .spawn((
                Space {
                    name: "test-space".into(),
                    rotation_deg: 0.0,
                    h3_cell: h3o::CellIndex::try_from(0x8c2830828d4d3ff_u64).unwrap(),
                },
                SpaceIndex(0),
                Transform::default(),
            ))
            .id()
    });

    let cell_entity = app
        .world_mut()
        .query_filtered::<Entity, With<AipeCell>>()
        .iter(app.world_mut())
        .next();

    let cell_entity = cell_entity.unwrap_or_else(|| {
        app.world_mut()
            .spawn((
                AipeCell {
                    name: "test-aipe".into(),
                    glyph: "TA".into(),
                    status: AipeStatus::Idle,
                    queue_depth: 0,
                    h3_cell: None,
                },
                InSpace(space_entity),
                Transform::default(),
            ))
            .id()
    });

    let mut nav = app.world_mut().resource_mut::<NavState>();
    nav.level = NavLevel::Panel;
    nav.focused_space = Some(space_entity);
    nav.focused_cell = Some(cell_entity);

    let mut panel = app.world_mut().resource_mut::<PanelState>();
    panel.showing = Some(cell_entity);
    panel.active_tab = tab;
    panel.slide_t = 1.0;
    panel.slide_target = 1.0;

    app.tick();
}
