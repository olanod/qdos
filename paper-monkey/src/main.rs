use bevy::prelude::*;

mod canvas;
mod command_bar;
mod focus;
mod hex;
mod theme;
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
            zone::ZonePlugin,
            focus::FocusPlugin,
            command_bar::CommandBarPlugin,
        ))
        .run();
}
