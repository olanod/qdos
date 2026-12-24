//! The colours of what the shell draws, by what they are for. A layout names a [`Role`],
//! and a quad has its colour: deep pine greens, leaf green, brass and warm white. Dark,
//! as the glasses add their light to the room's: a bright panel would glare.

use crate::Color;

/// What a colour is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A panel.
    Panel,
    /// A surface on a panel that asks for little notice.
    Surface,
    /// A surface to press.
    Raised,
    /// The surface of what is chosen: brighter than one to press, as a glance is to tell
    /// them apart, and less than an accent.
    Chosen,
    /// The border of a card and of a field, and of what opens over the rest.
    Border,
    /// A line, a track, and a bar where text will be: what is seen though it isn't text.
    Line,
    /// Text to read.
    Text,
    /// Text beside it that matters less.
    Muted,
    /// Text of what is disabled, and small text for the curious.
    Faint,
    /// What to notice first, and the border of what is chosen.
    Accent,
    /// What destroys.
    Danger,
    /// Text on an accent or on danger.
    OnAccent,
    /// Where the user is: the focus's ring, and the reticle, whose rim is a panel's.
    Focus,
}

impl Role {
    /// Its colour, opaque.
    pub const fn color(self) -> Color {
        let rgb: u32 = match self {
            Role::Panel => 0x10201b,
            Role::Surface => 0x182e27,
            Role::Raised => 0x23443a,
            Role::Chosen => 0x2f6a48,
            Role::Border => 0x558f79,
            Role::Line => 0x3a6a59,
            Role::Text => 0xfffaf1,
            Role::Muted => 0xa9bbaf,
            Role::Faint => 0x86998d,
            Role::Accent => 0x74bb63,
            Role::Danger => 0xe88f7e,
            Role::OnAccent => 0x0c2a1f,
            Role::Focus => 0xffae00,
        };
        let [_, r, g, b] = rgb.to_be_bytes();
        [r, g, b, u8::MAX]
    }

    /// Its colour under what is over all else.
    pub fn dimmed(self) -> Color {
        dimmed(self.color())
    }
}

/// `color` under what is over all else, each byte a third of what it is: it is still there, and asks
/// for no notice.
pub(crate) fn dimmed([r, g, b, a]: Color) -> Color {
    let [r, g, b] = [r, g, b].map(|c| c / 3);
    [r, g, b, a]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::testing::contrast;

    /// A glance tells what is chosen from what is to press beside it.
    #[test]
    fn what_is_chosen_is_brighter_than_what_is_to_press() {
        assert!(contrast(Role::Chosen.color(), Role::Raised.color()) >= 1.5);
    }

    /// The focus's ring has a contrast of at least 3 to 1 with what it can be on.
    #[test]
    fn the_focus_is_seen_on_any_surface() {
        for ground in [Role::Panel, Role::Surface, Role::Raised, Role::Chosen] {
            assert!(contrast(Role::Focus.color(), ground.color()) >= 3.0, "{ground:?}");
        }
    }

    /// So has the reticle, or else its rim, with all it can be on: any surface, any text or
    /// icon, and white as it is drawn.
    #[test]
    fn the_reticle_is_seen_on_anything() {
        let surfaces = [Role::Panel, Role::Surface, Role::Raised, Role::Border, Role::Accent, Role::Danger];
        let texts = [Role::Text, Role::Muted, Role::Faint, Role::OnAccent, Role::Focus];
        for ground in surfaces.into_iter().chain(texts).map(Role::color).chain([[0, 0, 0, 255], [255; 4]]) {
            let [ring, rim] = [Role::Focus, Role::Panel].map(|role| contrast(role.color(), ground));
            assert!(ring >= 3.0 || rim >= 3.0, "{ground:?}: {ring} {rim}");
        }
    }
}
