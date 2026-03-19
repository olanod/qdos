//! HTML template generation for the command bar.

use askama::Template;

use crate::navigation::{NavLevel, NavState};

use super::CommandBarState;

// ── View types ──────────────────────────────────────────────────────────────

struct SuggestionView<'a> {
    selected: bool,
    icon: &'static str,
    /// Category path before the final action (e.g. "Space  ›  "), empty if none.
    path: &'a str,
    /// The actionable part of the label (e.g. "Create \"name\"").
    action: &'a str,
}

// ── Askama template ─────────────────────────────────────────────────────────

#[derive(Template)]
#[template(path = "command_bar.html")]
struct CommandBarTemplate<'a> {
    width: u32,
    height: u32,
    input_with_cursor: &'a str,
    suggestions: Vec<SuggestionView<'a>>,
    nav_icon: &'a str,
    input_active: bool,
    connected: bool,
    placeholder: &'a str,
}

// ── Context helpers ─────────────────────────────────────────────────────────

pub(super) fn nav_icon(nav: &NavState) -> &'static str {
    match nav.level {
        NavLevel::Cell | NavLevel::Panel => "\u{2B23}", // ⬣
        _ => "\u{2B21}",                                // ⬡
    }
}

pub(super) fn placeholder(nav: &NavState) -> &'static str {
    match nav.level {
        NavLevel::Panel => "exec, assign, install...",
        NavLevel::Cell => "exec, assign, install...",
        NavLevel::Space => "new aipe, navigate...",
        _ => "type a command...",
    }
}

// ── Public API ──────────────────────────────────────────────────────────────

pub(super) fn command_bar_html(
    state: &CommandBarState,
    nav_icon: &str,
    blink: bool,
    width: u32,
    height: u32,
    placeholder: &str,
) -> String {
    let cursor_char = if blink { "|" } else { "" };
    let input_with_cursor = format!("{}{cursor_char}", state.input);

    let suggestions: Vec<SuggestionView> = state
        .suggestions
        .iter()
        .enumerate()
        .map(|(i, sug)| {
            let (path, action) = match sug.label.rfind('\u{203A}') {
                Some(pos) => (&sug.label[..pos + '\u{203A}'.len_utf8() + 1], sug.label[pos + '\u{203A}'.len_utf8() + 1..].trim_start()),
                None => ("", sug.label.as_str()),
            };
            SuggestionView {
                selected: i == state.selected,
                icon: sug.icon,
                path,
                action,
            }
        })
        .collect();

    CommandBarTemplate {
        width,
        height,
        input_with_cursor: &input_with_cursor,
        suggestions,
        nav_icon,
        input_active: state.input_active,
        connected: state.connected,
        placeholder,
    }
    .render()
    .expect("command bar template render failed")
}
