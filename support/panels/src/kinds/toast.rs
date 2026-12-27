//! `s4.toast`: what an app tells the user meanwhile, in the panel's lower left corner, above
//! the ones before it, and beside it what to do about it, if anything. It takes neither the
//! focus nor the panel, and goes when the app takes it away.

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{AlignItems, Dimension, LengthPercentage};

use super::looks::*;
use crate::{
    Role,
    layout::{At, Item, Tree},
    over::Over,
};

/// How wide its content is at most, in `ch`: with a short action, it keeps off the panel's
/// middle, where a scroll has its pills.
const WIDE: f32 = 20.0;

impl Tree {
    pub(super) fn toast(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let (what, mut style) = self.over(OVER_PADDING);
        style.align_items = Some(AlignItems::CENTER);
        style.gap.width = LengthPercentage::length(BESIDE * self.metrics.ch);
        let inside = self.add(Item { over: Some(Over::Corner), ..Item::new(Some(node.id), what) }, style, at)?;
        let mut style = self.style(LayoutSpec::default(), inside);
        style.max_size.width = Dimension::length(WIDE * self.metrics.ch);
        let room = self.group(style, inside)?;
        self.slot(node, "content", 1.0, Role::Text, room)?;
        self.slot(node, "action", 1.0, Role::Text, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, view};

    use crate::{Key, Layout, view::testing::*};

    fn toast(says: &str, undo: u32) -> Node<u32> {
        view::toast(view::text(says)).action(view::button("Undo", undo)).build()
    }

    /// Toasts are in the lower left corner, each above the last, and take no focus as they
    /// come; Tab gets to what is in them.
    #[test]
    fn toasts_pile_up_in_the_corner() {
        let page = || view::column().button("Sow", 0).child(toast("Sown", 1)).child(toast("Watered", 2));
        let mut app = Used::new(page);
        let view = app.view();
        assert_eq!((view.levels().len(), app.kept.focus()), (3, None));
        assert_in_panel(&view);
        let over: Vec<_> = app.layout.items.iter().filter(|item| item.over.is_some()).map(|item| item.rect).collect();
        let [[[left, top], [_, low]], [[next_left, _], [_, bottom]]] = over[..] else { panic!("{over:?}") };
        assert!(near(left, LINE) && near(low, HEIGHT - LINE) && near(next_left, left), "{over:?}");
        assert!(bottom < top, "{over:?}");
        assert_eq!([Key::Tab, Key::Tab, Key::Enter].map(|key| app.key(key)), [None, None, Some(1)]);
    }

    /// With a bar at the lower edge they are at the upper one, each under the last, with what is in them.
    #[test]
    fn toasts_go_to_the_top() {
        let page = || view::column().button("Sow", 0).child(toast("Sown", 1)).child(toast("Watered", 2));
        let below = Used::new(page).layout;
        let above = below.clone().toasts_at_top();
        let over = |layout: &Layout| -> Vec<_> {
            layout.items.iter().filter(|item| item.over.is_some()).map(|item| item.rect).collect()
        };
        let toasts = over(&above);
        let [[[left, top], [_, low]], [[_, next], _]] = toasts[..] else { panic!("{toasts:?}") };
        assert!(near(left, LINE) && near(top, LINE) && next > low, "{toasts:?}");
        let [was, is] = [&below, &above].map(|layout| {
            let texts = ["Sown", "Watered"].map(|label| around(layout, label).rect[0][1]);
            (around(layout, "Sow").rect, [0, 1].map(|n| texts[n] - over(layout)[n][0][1]))
        });
        assert_eq!(was.0, is.0);
        assert!(near(was.1[0], is.1[0]) && near(was.1[1], is.1[1]), "{was:?} {is:?}");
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

    /// However many toasts there are, and before it, a dialog shows, and what is under it can't
    /// be pressed; the last toasts are left out, and the view says so.
    #[test]
    fn many_toasts_leave_a_dialog_its_level() {
        let ask = || view::dialog().header(view::text("Sow it?")).on_dismiss(30);
        let toasts = || (1..21).fold(view::column().button("Sow", 0), |page, n| page.child(toast("Watered", n)));
        let mut app = Used::new(|| toasts().child(ask().build()));
        let view = app.view();
        assert!(view.cut() && view.levels().len() == 8);
        let shown: Vec<_> = view.targets().iter().map(|(_, shown)| shown.is_some()).collect();
        assert_eq!(shown, [[false].as_slice(), &[true; 7]].concat());
        assert_eq!(app.key(Key::Enter), Some(30));
    }

    #[test]
    fn a_toast_can_be_read() {
        let toast = view::toast(view::text("Sown")).action(view::button("Undo", ()));
        assert_readable(view::column().button("Sow", ()).child(toast.build()));
    }
}
