//! Integration tests for navigation from world view down to aipe panel.

mod harness;

use bevy::prelude::*;
use paper_monkey::navigation::{NavLevel, NavState};
use paper_monkey::ui::input_focus::InputFocus;
use paper_monkey::ui::panel::{PanelState, PanelTab};
use paper_monkey::world::space::AipeStatus;

// ── Home level ──────────────────────────────────────────────────────────────

#[test]
fn starts_at_home_level() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Home);
}

#[test]
fn number_key_focuses_space() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, _) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_home(&mut app);

    // Press '1' to focus the first space (index 0).
    app.keyboard().press(KeyCode::Digit1);
    app.tick();

    assert_eq!(app.res::<NavState>().focused_space, Some(space_e));
}

#[test]
fn tab_cycles_space_focus() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_a, _) =
        harness::spawn_space_with_cell(&mut app, "Alpha", "A1", "A1", 0, AipeStatus::Idle);
    let (space_b, _) =
        harness::spawn_space_with_cell(&mut app, "Beta", "B1", "B1", 1, AipeStatus::Active);
    harness::goto_home(&mut app);

    // Focus first space.
    app.keyboard().press(KeyCode::Digit1);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_a));

    // Tab to next space.
    app.keyboard().press(KeyCode::Tab);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_b));

    // Tab wraps around.
    app.keyboard().press(KeyCode::Tab);
    app.tick();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_a));
}

#[test]
fn enter_drills_into_space() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, _) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_home(&mut app);

    // Focus and drill in.
    app.keyboard().press(KeyCode::Digit1);
    app.tick();
    app.keyboard().clear();

    app.keyboard().press(KeyCode::Enter);
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Space);
    assert_eq!(app.res::<NavState>().focused_space, Some(space_e));
}

// ── Space level ─────────────────────────────────────────────────────────────

#[test]
fn escape_from_space_returns_to_home() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, _) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_space(&mut app, space_e);

    assert_eq!(app.res::<NavState>().level, NavLevel::Space);

    app.keyboard().press(KeyCode::Escape);
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Home);
}

#[test]
fn space_level_auto_focuses_first_cell() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, cell_e) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_space(&mut app, space_e);

    // After entering space level, the first cell should be focused.
    // nav_input's handle_space_input auto-focuses when focused_cell is None.
    app.tick();

    assert_eq!(app.res::<NavState>().focused_cell, Some(cell_e));
}

#[test]
fn enter_from_space_drills_into_cell() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, cell_e) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_space(&mut app, space_e);

    // Auto-focus cell.
    app.tick();
    app.keyboard().clear();

    app.keyboard().press(KeyCode::Enter);
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Cell);
    assert_eq!(app.res::<NavState>().focused_cell, Some(cell_e));
}

// ── Cell level ──────────────────────────────────────────────────────────────

#[test]
fn escape_from_cell_returns_to_space() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, cell_e) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_cell(&mut app, space_e, cell_e);

    assert_eq!(app.res::<NavState>().level, NavLevel::Cell);

    app.keyboard().press(KeyCode::Escape);
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Space);
}

#[test]
fn enter_from_cell_opens_panel() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_e, cell_e) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_cell(&mut app, space_e, cell_e);

    app.keyboard().press(KeyCode::Enter);
    app.tick();

    assert_eq!(app.res::<NavState>().level, NavLevel::Panel);
}

// ── Full drill-down ─────────────────────────────────────────────────────────

#[test]
fn full_drill_down_home_to_panel() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (_, cell_e) = harness::spawn_space_with_cell(
        &mut app,
        "Research",
        "Scraper",
        "SR",
        0,
        AipeStatus::Active,
    );
    harness::goto_home(&mut app);

    // Home → focus space.
    app.keyboard().press(KeyCode::Digit1);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Home);

    // Home → Space.
    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Space);

    // Space auto-focuses cell, then Enter → Cell.
    app.tick(); // auto-focus
    app.keyboard().clear();
    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Cell);

    // Cell → Panel.
    app.keyboard().press(KeyCode::Enter);
    app.tick();
    assert_eq!(app.res::<NavState>().level, NavLevel::Panel);

    // Panel lifecycle should pick up the focused cell.
    app.tick();
    assert_eq!(app.res::<PanelState>().showing, Some(cell_e));
}

#[test]
fn full_escape_back_panel_to_home() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (_space_e, _cell_e) =
        harness::spawn_space_with_cell(&mut app, "Research", "Scraper", "SR", 0, AipeStatus::Idle);
    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Panel → Cell (Esc from PanelNav).
    app.keyboard().press(KeyCode::Escape);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Cell);

    // Cell → Space.
    app.keyboard().press(KeyCode::Escape);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Space);

    // Space → Home.
    app.keyboard().press(KeyCode::Escape);
    app.tick();
    assert_eq!(app.res::<NavState>().level, NavLevel::Home);
}

// ── Input layer routing ─────────────────────────────────────────────────────

#[test]
fn panel_nav_captures_input_from_navigation() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    harness::goto_panel(&mut app, PanelTab::Conversation);

    use paper_monkey::ui::input_focus::InputLayer;
    assert_eq!(app.res::<InputFocus>().layer, InputLayer::PanelNav);
}

#[test]
fn focused_input_captures_from_panel_nav() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    harness::goto_panel(&mut app, PanelTab::Conversation);

    // Focus the text input.
    app.keyboard().press(KeyCode::Enter);
    app.tick(); // panel_nav_input sets input_focused = true
    app.keyboard().clear();
    app.tick(); // compute_input_focus picks up input_focused in First

    use paper_monkey::ui::input_focus::InputLayer;
    assert_eq!(app.res::<InputFocus>().layer, InputLayer::PanelInput);
}

// ── Multiple spaces and cells ───────────────────────────────────────────────

#[test]
fn multiple_spaces_navigation() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let (space_a, _) =
        harness::spawn_space_with_cell(&mut app, "Research", "R1", "R1", 0, AipeStatus::Idle);
    let (space_b, _) =
        harness::spawn_space_with_cell(&mut app, "Writing", "W1", "W1", 1, AipeStatus::Active);
    let (space_c, _) =
        harness::spawn_space_with_cell(&mut app, "Output", "O1", "O1", 2, AipeStatus::Error);
    harness::goto_home(&mut app);

    // Number keys jump to specific spaces.
    app.keyboard().press(KeyCode::Digit2);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_b));

    app.keyboard().press(KeyCode::Digit3);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_c));

    app.keyboard().press(KeyCode::Digit1);
    app.tick();
    assert_eq!(app.res::<NavState>().focused_space, Some(space_a));
}

#[test]
fn drill_into_second_space() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    let _ = harness::spawn_space_with_cell(&mut app, "Research", "R1", "R1", 0, AipeStatus::Idle);
    let (space_b, cell_b) =
        harness::spawn_space_with_cell(&mut app, "Writing", "W1", "W1", 1, AipeStatus::Active);
    harness::goto_home(&mut app);

    // Focus and drill into second space.
    app.keyboard().press(KeyCode::Digit2);
    app.tick();
    app.keyboard().clear();

    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();

    assert_eq!(app.res::<NavState>().level, NavLevel::Space);
    assert_eq!(app.res::<NavState>().focused_space, Some(space_b));

    // Auto-focus cell, then drill to Cell and Panel.
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().focused_cell, Some(cell_b));

    app.keyboard().press(KeyCode::Enter);
    app.tick();
    app.keyboard().clear();
    assert_eq!(app.res::<NavState>().level, NavLevel::Cell);

    app.keyboard().press(KeyCode::Enter);
    app.tick();
    assert_eq!(app.res::<NavState>().level, NavLevel::Panel);
    app.tick();
    assert_eq!(app.res::<PanelState>().showing, Some(cell_b));
}
