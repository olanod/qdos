//! `s4.dialog` and `s4.drawer`: over all the rest, in the panel's middle, or along the side
//! of it that a drawer says: its header beside a × that asks the app to take it away, its
//! body, which scrolls if there is no room for all of it, and its footer.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, Overflow, Size, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    over::Over,
    press::{Does, Press},
};

/// How wide a dialog is, and a drawer at the left or the right, in `ch`, if the panel is.
const WIDE: f32 = 52.0;
const DRAWER: f32 = 34.0;

impl Tree {
    pub(super) fn dialog(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let width = Dimension::length(WIDE * self.metrics.ch);
        self.sheet(node, [0.5; 2], Size { width, height: Dimension::auto() }, at)
    }

    pub(super) fn drawer(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let (width, all) = (Dimension::length(DRAWER * self.metrics.ch), Dimension::percent(1.0));
        let (up, across) = (Size { width, height: all }, Size { width: all, height: Dimension::auto() });
        let (place, size) = match node.text("side") {
            Some("left") => ([0.0, 0.5], up),
            Some("top") => ([0.5, 0.0], across),
            Some("bottom") => ([0.5, 1.0], across),
            _ => ([1.0, 0.5], up),
        };
        self.sheet(node, place, size, at)
    }

    /// Adds `node` over all the rest, at that `place` ([`Over::All`]), of that `size`.
    fn sheet(&mut self, node: &WidgetInstance, place: [f32; 2], size: Size<Dimension>, at: At) -> Option<()> {
        let (raised, style) = self.raised();
        let gap = Size { width: style.padding.left, height: style.padding.top };
        let style = Style { flex_direction: FlexDirection::Column, size, gap, ..style };
        let inside = self.add(Item { over: Some(Over::All(place)), ..Item::new(Some(node.id), raised) }, style, at)?;
        self.head(node, inside)?;
        self.body(node, inside)?;
        self.slot(node, "footer", inside)
    }

    /// The header of `node`, and the × that asks the app to take `node` away.
    fn head(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let style = Style { align_items: Some(AlignItems::CENTER), flex_shrink: 0.0, ..Style::default() };
        let head = self.add(Item::new(None, ROOM), style, at)?;
        let style = Style { flex_direction: FlexDirection::Column, flex_grow: 1.0, ..Style::default() };
        let header = self.add(Item::new(None, ROOM), Style { flex_basis: Dimension::length(0.0), ..style }, head)?;
        self.slot(node, "header", header)?;
        self.dismiss(node, head)
    }

    /// Adds the × that asks the app to take `node` away.
    pub(super) fn dismiss(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let close = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Dismiss)),
            ..Item::new(Some(node.id), What::Box(Surface { radius: CONTROL_RADIUS * line, ..CONTROL }))
        };
        let style = Style {
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::CENTER),
            ..square(CONTROL_LINES * line)
        };
        let close = self.add(close, style, at)?;
        self.add(Item::new(None, What::Icon(Icon::Cross, Role::Text)), square(em), close).map(drop)
    }

    /// The body of `node`, in a scroll, in which a scroll of its own takes the room there is
    /// as elsewhere.
    fn body(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = Style { flex_direction: FlexDirection::Column, flex_grow: 1.0, ..Style::default() };
        style.overflow.y = Overflow::Hidden;
        let inside = self.add(Item::new(Some(node.id), What::Scroll), style, at)?;
        self.slot(node, "body", inside.unscrolled())
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Dialog, Node, Side, view};

    use super::*;
    use crate::{Gaze, Kept, Key, view::testing::*};

    #[derive(Clone, Debug, PartialEq)]
    enum Did {
        Under,
        Keep,
        Close,
    }

    fn dialog() -> Dialog<Did> {
        let footer = view::row().gap(1.0).button("Keep", Did::Keep);
        let dialog = view::dialog().header(view::text("Clear the bench?")).body(view::text("Its tools go back."));
        dialog.footer(footer).on_dismiss(Did::Close)
    }

    fn over(dialog: Dialog<Did>) -> Node<Did> {
        view::column().button("Under", Did::Under).child(dialog.build()).text("After").into()
    }

    /// A dialog is in the panel's middle, on a level of its own, taking no room from the rest,
    /// which is dimmed and is no target.
    #[test]
    fn a_dialog_is_over_the_rest() {
        let mut app = Used::new(|| over(dialog()));
        assert_eq!(rect_of(&app.layout, "After")[0], [0.0, ROW]);
        let [[left, top], [right, bottom]] = app.layout.items.iter().find(|item| item.over.is_some()).unwrap().rect;
        assert!(near(left + right, WIDTH) && near(top + bottom, HEIGHT) && top > LINE && left >= LINE);
        let view = app.view();
        let [under, over] = view.levels() else { panic!("{:?}", view.levels()) };
        let bright = |quads: &[crate::Quad]| quads.iter().map(|quad| luminance(quad.color)).fold(0.0, f32::max);
        assert!(bright(&under.solid) < luminance(Role::Raised.color()) && bright(&under.ink) < 0.1);
        assert!(under.raise < over.raise && bright(&over.ink) > 0.9);
        let shown: Vec<_> = view.targets().iter().map(|(_, shown)| shown.is_some()).collect();
        assert_eq!(shown, [false, true, true]);
        assert_eq!(view.target(around(&app.layout, "Under").rect[0].map(|at| at + LINE)), None);
        assert_in_panel(&view);
    }

    /// The focus goes to a dialog's × as it opens, and stays in the dialog, which Escape and
    /// the × dismiss; once it is gone, the focus is back where it was.
    #[test]
    fn the_focus_stays_in_a_dialog() {
        let mut app = Used::new(|| over(dialog()));
        let under = whole(around(&app.layout, "Under").node.unwrap());
        app.kept.focus_on(Some(under));
        let close = app.view().targets()[1].0;
        assert_eq!(app.kept.focus(), Some(close));
        assert_eq!([Key::Enter, Key::Escape].map(|key| app.key(key)), [Some(Did::Close), Some(Did::Close)]);
        let keep = whole(around(&app.layout, "Keep").node.unwrap());
        for (key, focus) in [(Key::Tab, keep), (Key::Tab, close), (Key::BackTab, keep), (Key::Down, keep)] {
            assert_eq!((app.key(key), app.kept.focus()), (None, Some(focus)), "{key:?}");
        }
        assert_eq!(app.key(Key::Enter), Some(Did::Keep));
        let gone = laid_out(&document(view::column().button("Under", ()).text("After")));
        gone.draw(&mut app.kept);
        assert_eq!(app.kept.focus(), Some(under));
    }

    /// A drawer is along its side of the panel, all of it, its footer at its end; and is over
    /// the rest as a dialog is.
    #[test]
    fn a_drawer_is_along_its_side() {
        let [left, top, right, bottom] = [Side::Left, Side::Top, Side::Right, Side::Bottom].map(|side| {
            let drawer = || view::drawer(side).header(view::text("Tools")).on_dismiss(Did::Close);
            let mut app = Used::new(|| view::column().child(drawer().footer(view::button("Keep", Did::Keep)).build()));
            assert_eq!(app.key(Key::Escape), Some(Did::Close));
            let over = app.layout.items.iter().find(|item| item.over.is_some()).unwrap().rect;
            assert!(near(around(&app.layout, "Keep").rect[1][1], over[1][1] - LINE));
            over
        });
        let [far, low] = [WIDTH - LINE, HEIGHT - LINE];
        assert!(left[0] == [LINE; 2] && near(left[1][1], low) && left[1][0] < far, "{left:?}");
        assert!(right[0][1] == LINE && near(right[1][0], far) && near(right[1][1], low), "{right:?}");
        assert!(top[0] == [LINE; 2] && near(top[1][0], far) && top[1][1] < low, "{top:?}");
        assert!(bottom[0][0] == LINE && near(bottom[1][0], far) && near(bottom[1][1], low), "{bottom:?}");
    }

    /// A body too long for the panel scrolls, with the header and the footer in view.
    #[test]
    fn a_long_body_scrolls() {
        let mut app = Used::new(|| over(dialog().body(view::text("One tool after another. ".repeat(60)))));
        let [keep, title] = ["Keep", "Clear the bench?"].map(|name| rect_of(&app.layout, name));
        assert!(title[0][1] >= LINE && keep[1][1] <= HEIGHT - LINE, "{title:?} {keep:?}");
        let ink = |app: &mut Used<Did>| app.view().levels()[1].ink.clone();
        let before = ink(&mut app);
        app.key(Key::PageDown);
        assert_ne!(ink(&mut app), before);
        assert!(!app.view().cut());
        assert_in_panel(&app.view());
    }

    /// The gaze finds a target of a dialog where it passes the dialog's plane, nearer than
    /// the panel's, and nothing under it.
    #[test]
    fn the_gaze_finds_a_dialog_where_it_stands() {
        let mut app = Used::new(|| over(dialog()));
        let view = app.view();
        let raise = view.levels()[1].raise;
        let &(keep, Some([[left, top], _])) = view.targets().last().unwrap() else { panic!() };
        let nearer = [0.2, -0.1];
        // Inside its left on its plane, and so left of it on the panel's.
        let at = [left + 2.0 - raise * nearer[0], top + LINE - raise * nearer[1]];
        assert_eq!((view.target(Gaze { at, nearer }), view.target(at)), (Some(keep), None));
        // Left of it on its plane, and so in it on the panel's.
        let nearer = [-0.2, 0.0];
        let at = [left + 2.0, top + LINE];
        assert_eq!((view.target(Gaze { at, nearer }), view.target(at)), (None, Some(keep)));
    }

    /// The last of two dialogs is the one the user is in, and the other is under it.
    #[test]
    fn a_dialog_is_over_a_dialog() {
        let other = || view::dialog().header(view::text("Sure?")).body(view::text("It can't be undone."));
        let mut app = Used::new(|| view::column().child(dialog().build()).child(other().build()));
        let view = app.view();
        let shown: Vec<_> = view.targets().iter().map(|(_, shown)| shown.is_some()).collect();
        assert_eq!((view.levels().len(), shown), (3, vec![false, false, true]));
        assert_eq!(app.kept.focus(), Some(view.targets()[2].0));
    }

    /// Dialogs in dialogs, more than show, are bounded, and the view says that some are left
    /// out.
    #[test]
    fn many_dialogs_are_bounded() {
        let nested = (0..20).fold(view::dialog::<()>().build(), |inner, _| view::dialog().body(inner).build());
        let mut kept = Kept::default();
        let view = laid_out(&document(view::column().child(nested))).draw(&mut kept);
        assert!(view.cut() && view.levels().len() == 8, "{}", view.levels().len());
        assert!(kept.focus().is_some());
    }

    #[test]
    fn a_dialog_can_be_read() {
        let footer = view::row().gap(1.0).button("Keep", ());
        assert_readable(view::dialog().header(view::text("a")).body(view::text("b")).footer(footer).build());
    }
}
