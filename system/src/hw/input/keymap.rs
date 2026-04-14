//! Hardcoded keymaps for translating evdev scancodes to text.
//!
//! Translates an evdev `KEY_*` code + modifier mask into UTF-8 text. Returns
//! an empty string for non-text keys (arrows, function keys, modifiers, etc.)
//! — those are still delivered as `KeyEvent`s with their `code`, the consumer
//! decides what to do with them.
//!
//! Supports US-QWERTY and Colemak-DH. Defaults to Colemak-DH; will become
//! user-configurable once `rusty-xkb` exists.

use qdos_system_api::input::{MOD_SHIFT, Modifiers};
use rusty_input::codes;

/// Map an evdev keycode + modifier state to text. Empty string = no text.
pub fn translate(code: u16, mods: Modifiers) -> String {
    let shift = (mods & MOD_SHIFT) != 0;
    let ch = colemak_dh(code, shift);
    if ch == 0 {
        String::new()
    } else {
        let mut s = String::with_capacity(1);
        s.push(ch as char);
        s
    }
}

/// Colemak-DH layout. Physical key positions (evdev codes) mapped to the
/// Colemak-DH character at that position.
fn colemak_dh(code: u16, shift: bool) -> u8 {
    match code {
        // Top row: q w f p b j l u y ;
        codes::KEY_Q => if shift { b'Q' } else { b'q' },
        codes::KEY_W => if shift { b'W' } else { b'w' },
        codes::KEY_E => if shift { b'F' } else { b'f' },
        codes::KEY_R => if shift { b'P' } else { b'p' },
        codes::KEY_T => if shift { b'B' } else { b'b' },
        codes::KEY_Y => if shift { b'J' } else { b'j' },
        codes::KEY_U => if shift { b'L' } else { b'l' },
        codes::KEY_I => if shift { b'U' } else { b'u' },
        codes::KEY_O => if shift { b'Y' } else { b'y' },
        codes::KEY_P => if shift { b':' } else { b';' },

        // Home row: a r s t g m n e i o
        codes::KEY_A => if shift { b'A' } else { b'a' },
        codes::KEY_S => if shift { b'R' } else { b'r' },
        codes::KEY_D => if shift { b'S' } else { b's' },
        codes::KEY_F => if shift { b'T' } else { b't' },
        codes::KEY_G => if shift { b'G' } else { b'g' },
        codes::KEY_H => if shift { b'M' } else { b'm' },
        codes::KEY_J => if shift { b'N' } else { b'n' },
        codes::KEY_K => if shift { b'E' } else { b'e' },
        codes::KEY_L => if shift { b'I' } else { b'i' },
        codes::KEY_SEMICOLON => if shift { b'O' } else { b'o' },

        // Bottom row: z x c d v k h , . /
        codes::KEY_Z => if shift { b'Z' } else { b'z' },
        codes::KEY_X => if shift { b'X' } else { b'x' },
        codes::KEY_C => if shift { b'C' } else { b'c' },
        codes::KEY_V => if shift { b'D' } else { b'd' },
        codes::KEY_B => if shift { b'V' } else { b'v' },
        codes::KEY_N => if shift { b'K' } else { b'k' },
        codes::KEY_M => if shift { b'H' } else { b'h' },

        // Number row (same for all layouts)
        codes::KEY_1 => if shift { b'!' } else { b'1' },
        codes::KEY_2 => if shift { b'@' } else { b'2' },
        codes::KEY_3 => if shift { b'#' } else { b'3' },
        codes::KEY_4 => if shift { b'$' } else { b'4' },
        codes::KEY_5 => if shift { b'%' } else { b'5' },
        codes::KEY_6 => if shift { b'^' } else { b'6' },
        codes::KEY_7 => if shift { b'&' } else { b'7' },
        codes::KEY_8 => if shift { b'*' } else { b'8' },
        codes::KEY_9 => if shift { b'(' } else { b'9' },
        codes::KEY_0 => if shift { b')' } else { b'0' },

        // Symbols (same physical positions, same characters)
        codes::KEY_MINUS      => if shift { b'_' } else { b'-' },
        codes::KEY_EQUAL      => if shift { b'+' } else { b'=' },
        codes::KEY_LEFTBRACE  => if shift { b'{' } else { b'[' },
        codes::KEY_RIGHTBRACE => if shift { b'}' } else { b']' },
        codes::KEY_BACKSLASH  => if shift { b'|' } else { b'\\' },
        codes::KEY_APOSTROPHE => if shift { b'"' } else { b'\'' },
        codes::KEY_GRAVE      => if shift { b'~' } else { b'`' },
        codes::KEY_COMMA      => if shift { b'<' } else { b',' },
        codes::KEY_DOT        => if shift { b'>' } else { b'.' },
        codes::KEY_SLASH      => if shift { b'?' } else { b'/' },

        codes::KEY_SPACE  => b' ',
        codes::KEY_TAB    => b'\t',
        codes::KEY_ENTER  => b'\n',  // Slint Key.Return = '\u{000a}' (LF)
        codes::KEY_ESC    => 0x1b,   // Slint Key.Escape = ESC

        _ => 0,
    }
}

/// US-QWERTY layout. Kept for reference and future layout selection.
#[allow(dead_code)]
fn qwerty(code: u16, shift: bool) -> u8 {
    match code {
        codes::KEY_A => if shift { b'A' } else { b'a' },
        codes::KEY_B => if shift { b'B' } else { b'b' },
        codes::KEY_C => if shift { b'C' } else { b'c' },
        codes::KEY_D => if shift { b'D' } else { b'd' },
        codes::KEY_E => if shift { b'E' } else { b'e' },
        codes::KEY_F => if shift { b'F' } else { b'f' },
        codes::KEY_G => if shift { b'G' } else { b'g' },
        codes::KEY_H => if shift { b'H' } else { b'h' },
        codes::KEY_I => if shift { b'I' } else { b'i' },
        codes::KEY_J => if shift { b'J' } else { b'j' },
        codes::KEY_K => if shift { b'K' } else { b'k' },
        codes::KEY_L => if shift { b'L' } else { b'l' },
        codes::KEY_M => if shift { b'M' } else { b'm' },
        codes::KEY_N => if shift { b'N' } else { b'n' },
        codes::KEY_O => if shift { b'O' } else { b'o' },
        codes::KEY_P => if shift { b'P' } else { b'p' },
        codes::KEY_Q => if shift { b'Q' } else { b'q' },
        codes::KEY_R => if shift { b'R' } else { b'r' },
        codes::KEY_S => if shift { b'S' } else { b's' },
        codes::KEY_T => if shift { b'T' } else { b't' },
        codes::KEY_U => if shift { b'U' } else { b'u' },
        codes::KEY_V => if shift { b'V' } else { b'v' },
        codes::KEY_W => if shift { b'W' } else { b'w' },
        codes::KEY_X => if shift { b'X' } else { b'x' },
        codes::KEY_Y => if shift { b'Y' } else { b'y' },
        codes::KEY_Z => if shift { b'Z' } else { b'z' },

        codes::KEY_1 => if shift { b'!' } else { b'1' },
        codes::KEY_2 => if shift { b'@' } else { b'2' },
        codes::KEY_3 => if shift { b'#' } else { b'3' },
        codes::KEY_4 => if shift { b'$' } else { b'4' },
        codes::KEY_5 => if shift { b'%' } else { b'5' },
        codes::KEY_6 => if shift { b'^' } else { b'6' },
        codes::KEY_7 => if shift { b'&' } else { b'7' },
        codes::KEY_8 => if shift { b'*' } else { b'8' },
        codes::KEY_9 => if shift { b'(' } else { b'9' },
        codes::KEY_0 => if shift { b')' } else { b'0' },

        codes::KEY_MINUS      => if shift { b'_' } else { b'-' },
        codes::KEY_EQUAL      => if shift { b'+' } else { b'=' },
        codes::KEY_LEFTBRACE  => if shift { b'{' } else { b'[' },
        codes::KEY_RIGHTBRACE => if shift { b'}' } else { b']' },
        codes::KEY_BACKSLASH  => if shift { b'|' } else { b'\\' },
        codes::KEY_SEMICOLON  => if shift { b':' } else { b';' },
        codes::KEY_APOSTROPHE => if shift { b'"' } else { b'\'' },
        codes::KEY_GRAVE      => if shift { b'~' } else { b'`' },
        codes::KEY_COMMA      => if shift { b'<' } else { b',' },
        codes::KEY_DOT        => if shift { b'>' } else { b'.' },
        codes::KEY_SLASH      => if shift { b'?' } else { b'/' },

        codes::KEY_SPACE  => b' ',
        codes::KEY_TAB    => b'\t',
        codes::KEY_ENTER  => b'\n',  // Slint Key.Return = '\u{000a}' (LF)
        codes::KEY_ESC    => 0x1b,   // Slint Key.Escape = ESC

        _ => 0,
    }
}
