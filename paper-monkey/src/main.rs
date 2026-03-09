use bevy::prelude::*;

mod canvas;
mod command_bar;
mod focus;
mod h3_grid;
mod hex;
mod land_mask;
mod hex_mesh;
mod panel;
mod textures;
mod theme;
mod wire;
mod zone;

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
        .insert_resource(ClearColor(theme::CANVAS_BG))
        .add_plugins((
            canvas::CanvasPlugin,
            textures::TexturesPlugin,
            zone::ZonePlugin,
            focus::FocusPlugin,
            command_bar::CommandBarPlugin,
            panel::PanelPlugin,
            wire::WirePlugin,
        ))
        .run();
}
