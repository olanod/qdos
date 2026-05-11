use bevy::prelude::*;

use planet_aipe::backend;
#[cfg(not(feature = "mock-backend"))]
use planet_aipe::backend::Backend;
use planet_aipe::navigation;
use planet_aipe::rendering;
use planet_aipe::ui;
use planet_aipe::world;

fn main() {
    #[cfg(feature = "mock-backend")]
    let backend = backend::mock::mock_backend();

    #[cfg(not(feature = "mock-backend"))]
    let backend = Backend::connect();

    App::new()
        .add_plugins(DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "AipeOS".into(),
                    resolution: (1280, 800).into(),
                    ..default()
                }),
                ..default()
            })
            .set(bevy::render::RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>()
        )
        .insert_resource(ClearColor(rendering::theme::CANVAS_BG))
        .insert_resource(backend)
        .add_plugins((
            rendering::canvas::CanvasPlugin,
            rendering::fonts::FontsPlugin,
            rendering::globe::GlobePlugin,
            rendering::textures::TexturesPlugin,
            rendering::surface_rings::SurfaceRingsRenderPlugin,
            world::space::SpacePlugin,
            world::sync::SyncPlugin,
            navigation::NavigationPlugin,
            ui::input_focus::InputFocusPlugin,
            ui::blitz_render::BlitzPlugin,
            ui::layout::UiLayoutPlugin,
            ui::command_bar::CommandBarPlugin,
            ui::panel::PanelPlugin,
            backend::BackendPlugin,
        ))
        .run();
}
