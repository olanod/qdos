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
    use s4_rui::{ButtonVariant, Node, Tone, view};

    use crate::{Layout, Role, view::testing::*};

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

    /// A card, and what stands on it, can be read.
    #[test]
    fn a_card_can_be_read() {
        let off = view::button("Off", ()).variant(ButtonVariant::Ghost).disabled(true);
        let body = view::row().child(view::badge("Low", Tone::Danger)).child(off);
        let card = view::card().header(view::text("Battery")).body(body).footer(view::text("Now"));
        assert_readable(view::column().child(card.build()).child(view::card().body(view::text("Alone")).build()));
    }
}
