//! `s4.toast`: what an app tells the user meanwhile, in the panel's lower right corner, over
//! the ones before it, and beside it what to do about it, if anything; or in the left one,
//! off a drawer at the right. It takes neither the focus nor the panel, and goes when the
//! app takes it away.

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{AlignItems, Dimension, LengthPercentage};

use super::looks::*;
use crate::{
    layout::{At, Item, Tree},
    over::Over,
};

/// How wide its content is at most, in `ch`: with a short action, it keeps off the panel's
/// middle, where a scroll has its pills.
const WIDE: f32 = 20.0;

impl Tree {
    pub(super) fn toast(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let (raised, mut style) = self.raised();
        style.align_items = Some(AlignItems::CENTER);
        style.gap.width = LengthPercentage::length(BESIDE * self.metrics.ch);
        let inside = self.add(Item { over: Some(Over::Corner), ..Item::new(Some(node.id), raised) }, style, at)?;
        let mut style = self.style(LayoutSpec::default(), inside);
        style.max_size.width = Dimension::length(WIDE * self.metrics.ch);
        let room = self.add(Item::new(None, ROOM), style, inside)?;
        self.slot(node, "content", room)?;
        self.slot(node, "action", inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, Side, view};

    use super::*;
    use crate::{Key, view::testing::*};

    fn toast(says: &str, undo: u32) -> Node<u32> {
        view::toast(view::text(says)).action(view::button("Undo", undo)).build()
    }

    /// Toasts are in the lower right corner, each over the last, and take no focus as they
    /// come; Tab gets to what is in them.
    #[test]
    fn toasts_pile_up_in_the_corner() {
        let page = || view::column().button("Sow", 0).child(toast("Sown", 1)).child(toast("Watered", 2));
        let mut app = Used::new(page);
        let view = app.view();
        assert_eq!((view.levels().len(), app.kept.focus()), (3, None));
        assert_in_panel(&view);
        let over: Vec<_> = app.layout.items.iter().filter(|item| item.over.is_some()).map(|item| item.rect).collect();
        let [[[_, top], corner], [_, [right, bottom]]] = over[..] else { panic!("{over:?}") };
        assert!(near(corner[0], WIDTH - LINE) && near(corner[1], HEIGHT - LINE) && near(right, corner[0]));
        assert!(bottom < top, "{over:?}");
        assert_eq!([Key::Tab, Key::Tab, Key::Enter].map(|key| app.key(key)), [None, None, Some(1)]);
    }

    /// A toast shows over a dialog too, and can be pressed there, but the dialog has the focus.
    #[test]
    fn a_toast_is_over_a_dialog() {
        let ask = || view::dialog().header(view::text("Sow it?")).on_dismiss(3);
        let mut app = Used::new(|| view::column().child(toast("Watered", 1)).child(ask().build()));
        let view = app.view();
        assert!(view.targets().iter().all(|(_, shown)| shown.is_some()));
        assert_eq!([Key::Enter, Key::Tab, Key::Enter].map(|key| app.key(key)), [Some(3), None, Some(1)]);
    }

    /// A toast keeps off a drawer, at either side.
    #[test]
    fn a_toast_is_beside_a_drawer() {
        for (side, at_right) in [(Side::Left, true), (Side::Right, false)] {
            let app = Used::new(|| view::column().child(toast("Watered", 1)).child(view::drawer(side).build()));
            let over: Vec<_> = app.layout.items.iter().filter(|item| item.over.is_some()).collect();
            assert_eq!(over[0].rect[0][0] > WIDTH / 3.0, at_right, "{over:?}");
        }
    }

    #[test]
    fn a_toast_can_be_read() {
        let toast = view::toast(view::text("Sown")).action(view::button("Undo", ()));
        assert_readable(view::column().button("Sow", ()).child(toast.build()));
    }
}
