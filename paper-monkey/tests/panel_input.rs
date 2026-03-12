//! Integration tests for panel text input.

mod harness;

use bevy::prelude::*;
use paper_monkey::ui::panel::{PanelState, PanelTab};

#[test]
fn panel_input_starts_with_default_prompt() {
    let backend = harness::mock_backend();
    let mut app = harness::TestApp::new(backend);

    harness::goto_panel(&mut app, PanelTab::Conversation);

    let panel = app.res::<PanelState>();
    assert!(panel.input.starts_with("msg r#'"));
}

#[test]
fn enter_focuses_input_from_panel_nav() {
    let backend = harness::mock_backend();
    let mut app = harness::TestApp::new(backend);

    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Panel should not start with input focused.
    assert!(!app.res::<PanelState>().input_focused);

    // Press Enter to focus the text input.
    app.keyboard().press(KeyCode::Enter);
    app.tick();

    assert!(app.res::<PanelState>().input_focused);
}

#[test]
fn typing_appends_to_input() {
    let backend = harness::mock_backend();
    let mut app = harness::TestApp::new(backend);

    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Focus the input.
    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();

    // Type some characters.
    app.keyboard().type_char("h");
    app.tick();
    app.keyboard().clear();

    app.keyboard().type_char("i");
    app.tick();

    let panel = app.res::<PanelState>();
    assert!(panel.input.ends_with("hi"), "input was: {}", panel.input);
}

#[test]
fn escape_unfocuses_input() {
    let backend = harness::mock_backend();
    let mut app = harness::TestApp::new(backend);

    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Focus input.
    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();

    assert!(app.res::<PanelState>().input_focused);

    // Escape unfocuses — must be sent as a KeyboardInput event since
    // panel_text_input reads MessageReader<KeyboardInput>, not ButtonInput.
    app.world_mut()
        .write_message(bevy::input::keyboard::KeyboardInput {
            key_code: KeyCode::Escape,
            logical_key: bevy::input::keyboard::Key::Escape,
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
    app.tick();

    assert!(!app.res::<PanelState>().input_focused);
}

#[test]
fn tab_switches_panel_tabs() {
    let backend = harness::mock_backend();
    let mut app = harness::TestApp::new(backend);

    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Tab cycles to next tab.
    app.keyboard().press(KeyCode::Tab);
    app.tick();

    assert_eq!(app.res::<PanelState>().active_tab, PanelTab::Skills);
}
