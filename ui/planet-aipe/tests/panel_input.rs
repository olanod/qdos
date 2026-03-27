//! Integration tests for panel tab navigation.

mod harness;

use bevy::prelude::*;
use planet_aipe::ui::panel::{PanelState, PanelTab};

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
