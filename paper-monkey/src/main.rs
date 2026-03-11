use bevy::prelude::*;

mod core;
mod navigation;
mod rendering;
mod ui;
mod world;

fn main() {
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
        .add_plugins((
            rendering::canvas::CanvasPlugin,
            rendering::globe::GlobePlugin,
            rendering::textures::TexturesPlugin,
            world::space::SpacePlugin,
            navigation::NavigationPlugin,
            ui::input_focus::InputFocusPlugin,
            ui::blitz_render::BlitzPlugin,
            ui::command_bar::CommandBarPlugin,
            ui::panel::PanelPlugin,
            world::wire::WirePlugin,
        ))
        .run();
}
