use bevy::prelude::*;

use paper_monkey::backend;
#[cfg(not(feature = "mock-backend"))]
use paper_monkey::backend::Backend;
use paper_monkey::navigation;
use paper_monkey::rendering;
use paper_monkey::ui;
use paper_monkey::world;

fn main() {
    #[cfg(feature = "mock-backend")]
    let backend = backend::mock::mock_backend();

    #[cfg(not(feature = "mock-backend"))]
    let backend = Backend::disconnected();

    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "AipeOS".into(),
                resolution: (1280, 800).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(rendering::theme::CANVAS_BG))
        .insert_resource(backend)
        .add_plugins((
            rendering::canvas::CanvasPlugin,
            rendering::globe::GlobePlugin,
            rendering::textures::TexturesPlugin,
            world::space::SpacePlugin,
            world::sync::SyncPlugin,
            navigation::NavigationPlugin,
            ui::input_focus::InputFocusPlugin,
            ui::blitz_render::BlitzPlugin,
            ui::command_bar::CommandBarPlugin,
            ui::panel::PanelPlugin,
            world::wire::WirePlugin,
            backend::BackendPlugin,
        ))
        .run();
}
