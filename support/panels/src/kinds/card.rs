//! `s4.card`: a plate with its media, its header, its body and its footer, down in that
//! order. Its header is a title, and a body of text under one is quieter than it.

use s4_protocol::WidgetInstance;
use taffy::LengthPercentage;

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Tree},
};

/// What is between its parts, in lines.
const GAP: f32 = 0.5;

impl Tree {
    pub(super) fn card(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = self.style(node.layout, at);
        style.gap.height = LengthPercentage::length(GAP * self.metrics.line);
        let inside = self.plate(node, style, at)?;
        let body = if node.child_in("header").is_some() { Role::Muted } else { Role::Text };
        self.slot(node, "media", 1.0, Role::Text, inside)?;
        self.slot(node, "header", TITLE, Role::Text, inside)?;
        self.slot(node, "body", 1.0, body, inside)?;
        self.slot(node, "footer", SMALL, Role::Muted, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::CrossAlign;
    use s4_rui::{ButtonVariant, Command, Node, NodeBuilder, Tone, view};

    use crate::{
        Layout, Quad, Role,
        layout::{Stands, Surface, What},
        view::{FRAME, FRAMED, testing::*},
    };

    /// A card's parts go down in it, whatever order they come in, clear of its edges, its
    /// header larger than the rest.
    #[test]
    fn a_card_goes_from_its_header_to_its_footer() {
        let card =
            view::card().header(view::text("Rain")).body(view::text("Due on Monday")).footer(view::text("Radar"));
        let mut root = s4_rui::View::<()>::new(view::column().child(card.build())).into_protocol();
        root.children[0].children.reverse();
        let layout = laid_out(&committed(root));
        let [from, to] = around(&layout, "Rain").rect;
        let parts = ["Rain", "Due on Monday", "Radar"].map(|part| rect_of(&layout, part));
        assert!(from[1] < parts[0][0][1] && parts[2][1][1] < to[1]);
        assert!(parts.is_sorted_by(|above, below| above[1][1] < below[0][1]), "{parts:?}");
        assert!(parts.iter().all(|part| from[0] < part[0][0] && part[1][0] < to[0]), "{parts:?}");
        let texts = [("Rain", Role::Text), ("Due on Monday", Role::Muted), ("Radar", Role::Muted)];
        assert_eq!(marks(&layout), [&[A_PLATE][..], &texts.map(|(text, role)| Mark::Text(text, role))].concat());
        let height = |part: usize| parts[part][1][1] - parts[part][0][1];
        assert!(height(0) > height(1) && height(1) > height(2));
    }

    /// A card's padding is the app's, if it gives one.
    #[test]
    fn a_card_has_the_app_s_padding() {
        let card = view::card::<()>().body(view::text("Rain")).build().padding(4.0);
        let layout = laid_out(&document(view::column().child(card)));
        assert!(near(rect_of(&layout, "Rain")[0][0], 4.0 * 16.0));
    }

    /// Cards with little padding, in cards, are drawn whole: what is in them is clear of their
    /// corners, over which it would all be ink.
    #[test]
    fn cards_with_little_padding_are_drawn_whole() {
        let card = |body: Node<()>| view::card().body(body).build().padding(0.5);
        let two = |body: &dyn Fn() -> Node<()>| {
            let row = || view::row().child(card(body()).grow(1.0)).child(card(body()).grow(1.0));
            Node::from(view::column().child(row()).child(row()))
        };
        let nested = two(&|| two(&|| view::button("Open", ()).into()));
        let layout = Layout::new(&document(view::column().align(CrossAlign::Center).child(card(nested))), SHELL);
        let view = drawn(&layout, None);
        assert!(!view.cut() && view.targets().iter().all(|(_, shown)| shown.is_some()), "{:?}", view.targets());
    }

    /// A card, a row or a column, by `kind`, of a text, a line and a button, with so much `padding`.
    fn holder(kind: usize, padding: f64) -> Node<()> {
        let fill = |node: NodeBuilder<()>| node.text("Beans").child(view::separator()).button("Sow", ());
        let node = match kind {
            0 => view::card().body(fill(view::column())).build(),
            1 => fill(view::row()).into(),
            _ => fill(view::column()).into(),
        };
        node.padding(padding)
    }

    /// The chosen one of several cards, rows or columns has a thick border, on the surface it has
    /// anyway. It is as large as another, whatever its padding, and all in it is where it was, clear
    /// of the border and the focus's ring.
    #[test]
    fn what_is_chosen_is_framed_and_nothing_moves() {
        for (kind, padding) in (0..3).flat_map(|kind| [0.0, 0.1, 0.5, 1.0].map(|padding| (kind, padding))) {
            let with = |chosen| {
                let one = |nth| holder(kind, padding).selected(nth == chosen);
                shown(view::column().child(one(0)).child(one(1)))
            };
            let [(layout, _, first), (other, _, second)] = [0, 1].map(with);
            let rects = |layout: &Layout| layout.items.iter().map(|item| item.rect).collect::<Vec<_>>();
            assert!(rects(&layout) == rects(&other) && first.cut() == second.cut(), "{kind} {padding}");
            let two: Vec<_> = layout.items.iter().filter(|item| item.parent == Some(0)).collect();
            assert_eq!([&first, &second].map(accented), [two[0].rect, two[1].rect], "{kind} {padding}");
            let ([from, to], [left, right]) = (two[0].rect, two[0].content);
            let clear = [left[0] - from[0], left[1] - from[1], to[0] - right[0], to[1] - right[1]];
            assert!(clear.iter().all(|&clear| clear >= FRAMED - 1e-3), "{kind} {padding}: {clear:?}");
            assert!(padding > 0.0 || clear[0] > FRAMED, "{kind}: as much as another of its kind that is pressed");
            let sides = first.levels().iter().flat_map(|level| &level.solid);
            let sides = sides.filter(|quad| quad.color == Role::Accent.color());
            let thick = sides.map(|Quad { rect: [from, to], .. }| (to[0] - from[0]).min(to[1] - from[1]));
            assert!(thick.fold(0.0, f32::max) >= FRAME + 2.0, "{kind} {padding}");
            let (What::Box(chosen), What::Box(surface)) = (&two[0].what, &two[1].what) else { panic!() };
            assert!(chosen.thicker > 0.0 && surface.thicker == 0.0);
            assert_eq!(*chosen, Surface { border: chosen.border, thicker: chosen.thicker, ..*surface });
            assert_eq!(chosen.stands == Stands::Plate, kind == 0);
        }
    }

    /// What is on it can be read as on any other, with the focus on it or not, or disabled.
    #[test]
    fn what_is_chosen_can_be_read() {
        for (kind, enabled) in (0..3).flat_map(|kind| [(kind, true), (kind, false)]) {
            let sow = view::button("Sow", ()).variant(ButtonVariant::Ghost).disabled(!enabled);
            let body = view::row().child(view::badge("Low", Tone::Danger)).child(sow).child(view::progress(Some(0.5)));
            let card = view::card().header(view::text("Battery")).body(view::text("Low")).footer(body).build();
            let command = Command::new("go", "Go", ()).unwrap().enabled(enabled);
            let nodes = [holder(kind, 0.0), card].map(|node| node.selected(true).invoke("go").unwrap());
            let page = nodes.into_iter().fold(view::column(), |page, node| page.child(node));
            assert_readable(page.command(command).unwrap());
        }
    }

    /// A card, and what stands on it, can be read.
    #[test]
    fn a_card_can_be_read() {
        let off = view::button("Off", ()).variant(ButtonVariant::Ghost).disabled(true);
        let body = view::row().child(view::badge("Low", Tone::Danger)).child(off);
        let card = view::card().header(view::text("Battery")).body(body).footer(view::text("Now"));
        assert_readable(view::column().child(card.build()).child(view::card().body(view::text("Alone")).build()));
    }
}
