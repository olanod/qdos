//! Which keys type which characters: the layouts of the keyboards the shell reads, and of the
//! keys it shows on the screen.

use rusty_input::codes;

/// The keys that type a character: the code of the first of each row, the others' following
/// it, and what they type as US has it, and as `us(colemak_dh_ortho)`, xkb's for keyboards of
/// straight columns. The last is the keypad, whatever Num Lock says.
const ROWS: [(u16, &str, &str); 5] = [
    (codes::KEY_1, "1234567890-=", "1234567890-="),
    (codes::KEY_Q, "qwertyuiop[]", "qwfpbjluy;[]"),
    (codes::KEY_A, "asdfghjkl;'`", "arstgmneio'`"),
    (codes::KEY_BACKSLASH, r"\zxcvbnm,./", r"\zxcdvkh,./"),
    (codes::KEY_KP7, "789-456+1230.", "789-456+1230."),
];
/// What is no letter, and what Shift makes of each: the same in both. On the screen they are in
/// three rows, the digits, `-` to the backtick, and the backslash to `/`.
const SHIFTED: [&str; 2] = [r"1234567890-=[];'`\,./", "!@#$%^&*()_+{}:\"~|<>?"];

/// What Shift makes of `plain`.
pub fn shifted(plain: char) -> char {
    let mut others = SHIFTED[0].chars().zip(SHIFTED[1].chars());
    others.find(|&(other, _)| other == plain).map_or(plain.to_ascii_uppercase(), |(_, shifted)| shifted)
}

/// A layout: US, or Colemak-DH.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Keymap {
    colemak_dh: bool,
}

impl Keymap {
    /// The other layout.
    pub fn other(self) -> Keymap {
        Keymap { colemak_dh: !self.colemak_dh }
    }

    /// What the key `code` types, if a character.
    pub fn character(self, code: u16, shift: bool) -> Option<char> {
        let plain = ROWS.iter().find_map(|&(first, us, colemak_dh)| {
            let row = if self.colemak_dh { colemak_dh } else { us };
            row.chars().nth(code.checked_sub(first)?.into())
        })?;
        Some(if shift && code < codes::KEY_KP7 { shifted(plain) } else { plain })
    }

    /// The three rows of a page of keys on the screen: its letters, or the digits and `signs`.
    pub fn page(self, signs: bool) -> [String; 3] {
        if signs {
            return [&SHIFTED[0][..10], &SHIFTED[0][10..18], &SHIFTED[0][18..]].map(String::from);
        }
        let [_, rows @ .., _] = ROWS;
        rows.map(|(_, us, colemak_dh)| {
            let row = if self.colemak_dh { colemak_dh } else { us };
            row.chars().filter(|c| c.is_ascii_alphabetic()).collect()
        })
    }
}
