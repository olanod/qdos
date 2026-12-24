//! `s4.avatar`: two initials at most on a disc, as large as fits in its box and in its
//! middle, ringed in its tone's colour. The box is two lines a side if the app gives it no
//! size, and as high as it is wide if it gives one side; its padding is dropped. To warn and
//! to tell of danger look the same: what a tone means is for the text beside it to say. A photo
//! fills the disc within the ring from its middle, cut to that; until it is there the initials show.

use s4_protocol::{PictureRef, WidgetInstance};
use taffy::Style;

use super::{Props, looks::*};
use crate::layout::{At, Disc, Item, Tree, What};

/// How high and how wide the box is, in lines.
const SIDE: f32 = 2.0;

impl Tree {
    pub(super) fn avatar(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let own = self.style(node.layout, at);
        let style = if own.size.width.is_auto() && own.size.height.is_auto() {
            Style { size: square(SIDE * self.metrics.line).size, ..own }
        } else {
            at.unstretched(Style { aspect_ratio: Some(1.0), ..own })
        };
        let initials = node.text("initials").unwrap_or_default().chars().take(2).collect();
        let photo = node.props.get("photo").and_then(PictureRef::from_value);
        let disc = What::Disc(Disc { initials, photo, ring: tone(node).map(|(_, tone)| tone) });
        self.add(Item::new(Some(node.id), disc), Style { flex_shrink: 0.0, ..style }, at).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::CrossAlign;
    use s4_rui::{Command, Node, NodeBuilder, Tone, view};

    use super::*;
    use crate::{Layout, Pictured, Rect, Role, Target, measure, view::testing::*};

    fn avatar() -> Node<()> {
        view::avatar("Ada Lovelace", Tone::Neutral, None)
    }

    const PHOTO: [u32; 2] = [7, 9];

    /// An avatar with a photo, `sized` as that says, and what of it can have the focus.
    fn with_photo(name: &str, tone: Tone, sized: impl Fn(Node<()>) -> Node<()>) -> (Layout, Target) {
        let avatar = sized(view::avatar(name, tone, Some(&png(PHOTO)))).invoke("go").unwrap();
        let go = Command::new("go", "Go", ()).unwrap();
        let layout = laid_out(&document(view::column().command(go).unwrap().child(avatar)));
        let target = layout.items.iter().find_map(|item| item.target()).unwrap();
        (layout, target)
    }

    /// The box of the first avatar in `page`, its disc as drawn, and its initials.
    fn drawn_in(page: NodeBuilder<()>) -> [Rect; 3] {
        let layout = laid_out(&document(page));
        let view = drawn(&layout, None);
        let avatar = layout.items.iter().find(|item| matches!(item.what, What::Disc(_))).unwrap();
        let around = |role: Role| {
            let quads = all(&view).into_iter().filter(|quad| quad.color == role.color()).map(|quad| quad.rect);
            quads.reduce(|[a, b], [c, d]| [[a[0].min(c[0]), a[1].min(c[1])], [b[0].max(d[0]), b[1].max(d[1])]])
        };
        [avatar.rect, around(Role::Raised).unwrap(), around(Role::Text).unwrap()]
    }

    fn size([from, to]: Rect) -> [f32; 2] {
        [to[0] - from[0], to[1] - from[1]]
    }

    fn middle([from, to]: Rect) -> [f32; 2] {
        [(from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0]
    }

    /// An avatar is as wide as it is high, beside a text that needs all the width.
    #[test]
    fn an_avatar_is_two_lines_a_side() {
        let long = "A long story, told again. ".repeat(4);
        let [own, disc, _] = drawn_in(view::column().child(view::row().child(avatar()).text(long)));
        assert_eq!((own, disc), ([[0.0; 2], [2.0 * LINE; 2]], [[0.0; 2], [2.0 * LINE; 2]]));
    }

    /// The disc is as large as fits in the box the app gives, in its middle; where that has
    /// one side, the other is as long, in a column, a row, or one that stretches it.
    #[test]
    fn a_disc_is_as_large_as_fits() {
        let page = |avatar: Node<()>| view::column().child(avatar);
        let row = |avatar: Node<()>| page(view::row().child(avatar).child(lines(9)).into());
        for (page, own, side) in [
            (page(avatar().width_units(8.0)), [128.0; 2], 128.0),
            (page(avatar().height_units(4.0)), [4.0 * LINE; 2], 4.0 * LINE),
            (row(avatar().width_units(8.0)), [128.0; 2], 128.0),
            (row(avatar().height_units(4.0)), [4.0 * LINE; 2], 4.0 * LINE),
            (page(avatar().width_fraction(0.25)), [WIDTH / 4.0; 2], WIDTH / 4.0),
            (page(avatar().width_units(20.0).height_units(3.0)), [320.0, 3.0 * LINE], 3.0 * LINE),
            (page(avatar().width_units(2.0).height_units(3.0)), [32.0, 3.0 * LINE], 32.0),
            (page(avatar().width_units(8.0).padding(1.0)), [128.0; 2], 128.0),
            (page(avatar().width_units(8.0)).align(CrossAlign::End), [128.0; 2], 128.0),
            (page(avatar().height_units(4.0)).align(CrossAlign::Stretch), [WIDTH, 4.0 * LINE], 4.0 * LINE),
        ] {
            let [rect, disc, _] = drawn_in(page);
            assert!([0, 1].iter().all(|&n| near(size(rect)[n], own[n])), "{rect:?}, not {own:?}");
            assert!([0, 1].iter().all(|&n| near(size(disc)[n], side)), "{disc:?}, not {side}");
            assert!([0, 1].iter().all(|&n| near(middle(disc)[n], middle(rect)[n])), "{disc:?} in {rect:?}");
        }
    }

    /// The initials are three eighths of the disc's height, in its middle.
    #[test]
    fn initials_are_as_large_as_the_disc_says() {
        for high in [2.0f32, 6.0] {
            let [_, disc, initials] = drawn_in(view::column().child(avatar().height_units(high.into())));
            let em = 0.375 * high * LINE;
            // Each glyph's quad has a sixth of an em around its shape.
            assert!((size(initials)[0] - measure("AL") * em).abs() < 0.4 * em, "{initials:?}");
            let off = [0, 1].map(|n| (middle(initials)[n] - middle(disc)[n]).abs());
            assert!(off.iter().all(|&off| off < 0.1 * em), "{off:?} of {em}");
        }
    }

    /// An avatar in no room, or a huge one, is drawn as it can be, also with a photo, a ring and the focus.
    #[test]
    fn an_avatar_of_any_size_is_drawn() {
        for [wide, high] in [[0.0, 0.0], [0.0, 3.0], [1e9, 1e9], [1e-9, 5.0], [0.5, 0.5]] {
            let view = drawn(&laid_out(&document(avatar().width_units(wide).height_units(high))), None);
            assert_in_panel(&view);
            let (layout, target) =
                with_photo("Ada Lovelace", Tone::Success, |avatar| avatar.width_units(wide).height_units(high));
            assert_in_panel(&drawn(&layout, Some(target)));
        }
    }

    /// A photo is over the disc, within its ring, in place of its initials, if it has any; and an avatar
    /// is no larger for it.
    #[test]
    fn a_photo_fills_the_disc_in_place_of_the_initials() {
        // The tone's ring is 2 pixels wide, and the focus's 5 more, with its gap.
        for (name, tone, focused, rim) in [
            ("Ada Lovelace", Tone::Neutral, false, 0.0),
            ("Ada Lovelace", Tone::Success, false, 2.0),
            ("Ada Lovelace", Tone::Success, true, 7.0),
            (" ", Tone::Neutral, false, 0.0),
        ] {
            let (layout, target) = with_photo(name, tone, |avatar| avatar);
            let view = drawn(&layout, focused.then_some(target));
            assert_in_panel(&view);
            let level = &view.levels()[0];
            let [Pictured { of, instead, size, radius }] = &level.pictures[..] else { panic!("{:?}", level.pictures) };
            let side = 2.0 * LINE - 2.0 * rim;
            assert_eq!((*of, *size, *radius), (png(PHOTO).reference(), [side; 2], side / 2.0));
            assert_eq!(level.ink[instead.end].rect, [[rim; 2], [2.0 * LINE - rim; 2]]);
            let instead = &level.ink[instead.clone()];
            // An initial for each word.
            assert_eq!(instead.len(), name.split_whitespace().count());
            assert!(instead.iter().all(|quad| quad.color == Role::Text.color()));
        }
    }

    /// Its tone is a ring of its colour, and its initials, two at most, can be read.
    #[test]
    fn an_avatar_is_ringed_in_its_tone() {
        let rings = [None, Some(Role::Muted), Some(Role::Accent), Some(Role::Danger), Some(Role::Danger)];
        for (tone, ring) in TONES.into_iter().zip(rings) {
            let layout = laid_out(&document(view::avatar("Mae West", tone, None)));
            assert_eq!(marks(&layout), [Mark::Disc("MW", ring)]);
        }
        assert_readable(
            TONES.into_iter().fold(view::row(), |row, tone| row.child(view::avatar("Mae West", tone, None))),
        );
    }
}
