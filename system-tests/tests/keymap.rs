//! Unit tests for the hardcoded keymap in `hw::input::keymap`.

use qdos_system::hw::input::keymap::translate;
use qdos_system_api::input::{MOD_CTRL, MOD_SHIFT};
use rusty_input::codes;

#[test]
fn enter_translates_to_newline() {
    assert_eq!(translate(codes::KEY_ENTER, 0), "\n");
}

#[test]
fn space_translates_to_space() {
    assert_eq!(translate(codes::KEY_SPACE, 0), " ");
}

#[test]
fn letters_honor_shift() {
    assert_eq!(translate(codes::KEY_A, 0), "a");
    assert_eq!(translate(codes::KEY_A, MOD_SHIFT), "A");
    assert_eq!(translate(codes::KEY_Z, 0), "z");
    assert_eq!(translate(codes::KEY_Z, MOD_SHIFT), "Z");
}

#[test]
fn digits_honor_shift() {
    assert_eq!(translate(codes::KEY_1, 0), "1");
    assert_eq!(translate(codes::KEY_1, MOD_SHIFT), "!");
    assert_eq!(translate(codes::KEY_2, MOD_SHIFT), "@");
    assert_eq!(translate(codes::KEY_0, MOD_SHIFT), ")");
}

#[test]
fn punctuation() {
    assert_eq!(translate(codes::KEY_COMMA, 0), ",");
    assert_eq!(translate(codes::KEY_COMMA, MOD_SHIFT), "<");
    assert_eq!(translate(codes::KEY_DOT, 0), ".");
    assert_eq!(translate(codes::KEY_DOT, MOD_SHIFT), ">");
    assert_eq!(translate(codes::KEY_SLASH, MOD_SHIFT), "?");
}

#[test]
fn non_text_keys_return_empty() {
    assert_eq!(translate(codes::KEY_LEFT, 0), "");
    assert_eq!(translate(codes::KEY_F1, 0), "");
    assert_eq!(translate(codes::KEY_LEFTSHIFT, 0), "");
    assert_eq!(translate(codes::KEY_LEFTCTRL, 0), "");
}

#[test]
fn ctrl_modifier_does_not_change_text() {
    // Ctrl is tracked separately; it doesn't change the typed character.
    assert_eq!(translate(codes::KEY_C, MOD_CTRL), "c");
}
