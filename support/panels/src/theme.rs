//! A theme's colours, by what they are for. A layout names a [`Role`], which
//! becomes a colour as a view is drawn, so another theme needs no other layout.

use crate::Color;

/// What a colour is for. A role more is a line here, and one in each theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A panel, a surface on it that asks for little notice, and one to press or
    /// that is chosen.
    Panel,
    Surface,
    Raised,
    Border,
    /// Text, what matters less or is disabled, and what is there for the curious.
    Text,
    Muted,
    Faint,
    /// What to notice first; what destroys; and the text on either.
    Accent,
    Danger,
    OnAccent,
    /// Where the user is: the focus's ring, and the reticle.
    Focus,
}

/// The colour of each role, opaque.
pub type Theme = fn(Role) -> Color;

/// Deep pine greens, leaf green, brass and warm white, as Virto's site has them.
/// Dark, as the glasses add their light to the room's: a bright panel would glare.
pub const DARK: Theme = |role| match role {
    Role::Panel => rgb(0x10201b),
    Role::Surface => rgb(0x182e27),
    Role::Raised => rgb(0x23443a),
    Role::Border => rgb(0x44705f),
    Role::Text => rgb(0xf6f0e4),
    Role::Muted => rgb(0xa9bbaf),
    Role::Faint => rgb(0x86998d),
    Role::Accent => rgb(0x86cc74),
    Role::Danger => rgb(0xe88f7e),
    Role::OnAccent => rgb(0x0c2a1f),
    Role::Focus => rgb(0xffc04d),
};

/// The opaque colour `0xrrggbb`.
const fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    [r, g, b, u8::MAX]
}
