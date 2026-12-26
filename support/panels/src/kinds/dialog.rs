//! `s4.dialog` and `s4.drawer`: over all the rest, in the panel's middle, or along the side
//! of it that a drawer says: its header beside a × that asks the app to take it away, its
//! body, which scrolls if there is no room for all of it, and its footer. The × and Escape
//! stand for the backdrop that S4 has one press to dismiss it: a press beside it does nothing,
//! as a slip of the head is no answer.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, Overflow, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Tree, What},
    over::{EDGE, Over},
};

/// How wide a dialog is, and a drawer at the left or the right, in `ch`, if the panel is.
const WIDE: f32 = 52.0;
const DRAWER: f32 = 34.0;
/// How much of the panel's height is around the three parts of one that is as high as it can
/// be: the edges, its padding and the gaps, in lines.
const AROUND: f32 = 2.0 * EDGE + 4.0 * OVER_PADDING;
/// How much of the rest the header takes at most, and the footer: what is left is the body's.
const HEADER: f32 = 1.0 / 2.0;
const FOOTER: f32 = 1.0 / 3.0;

impl Tree {
    pub(super) fn dialog(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let width = Dimension::length(WIDE * self.metrics.ch);
        self.sheet(node, Over::All { left: 0.5, above: 0.5 }, Size { width, height: Dimension::auto() }, at)
    }

    pub(super) fn drawer(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let (width, all) = (Dimension::length(DRAWER * self.metrics.ch), Dimension::percent(1.0));
        let (up, across) = (Size { width, height: all }, Size { width: all, height: Dimension::auto() });
        let (left, above, size) = match node.text("side") {
            Some("left") => (0.0, 0.5, up),
            Some("top") => (0.5, 0.0, across),
            Some("bottom") => (0.5, 1.0, across),
            _ => (1.0, 0.5, up),
        };
        self.sheet(node, Over::All { left, above }, size, at)
    }

    /// Adds `node`, `over` all the rest, of that `size`.
    fn sheet(&mut self, node: &WidgetInstance, over: Over, size: Size<Dimension>, at: At) -> Option<()> {
        let (what, style) = self.over(OVER_PADDING);
        let gap = Size { width: style.padding.left, height: style.padding.top };
        let style = Style { flex_direction: FlexDirection::Column, size, gap, ..style };
        let inside = self.add(Item { over: Some(over), ..Item::new(Some(node.id), what) }, style, at)?;
        self.head(node, inside)?;
        self.body(node, inside)?;
        if node.child_in("footer").is_none() {
            return Some(());
        }
        let footer = self.share(FOOTER, Style::default(), inside)?;
        self.slot(node, "footer", 1.0, Role::Text, footer)
    }

    /// Adds a column set by `style` for the header or the footer, which keeps its height, but
    /// is cut at its `share` of what there is, for the × and the body to show whatever it holds.
    fn share(&mut self, share: f32, style: Style, at: At) -> Option<At> {
        let Metrics { height, line, .. } = self.metrics;
        let mut style = Style { flex_direction: FlexDirection::Column, flex_shrink: 0.0, ..style };
        style.max_size.height = Dimension::length((share * (height - AROUND * line)).max(0.0));
        self.add(Item::new(None, What::Clip), style, at)
    }

    /// The header of `node`, and the × that asks the app to take `node` away.
    fn head(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let style = Style { align_items: Some(AlignItems::CENTER), flex_shrink: 0.0, ..Style::default() };
        let head = self.group(style, at)?;
        let style = Style { flex_basis: Dimension::length(0.0), flex_grow: 1.0, ..Style::default() };
        let header = self.share(HEADER, style, head)?;
        self.slot(node, "header", HEADING, Role::Text, header)?;
        self.dismiss(node, head)
    }

    /// The body of `node`, in a scroll, in which a scroll of its own takes the room there is
    /// as elsewhere.
    fn body(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = Style { flex_direction: FlexDirection::Column, flex_grow: 1.0, ..Style::default() };
        style.overflow.y = Overflow::Hidden;
        let inside = self.add(Item::new(Some(node.id), What::Scroll), style, at)?;
        self.slot(node, "body", 1.0, Role::Text, inside.unscrolled())
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::UiEvent;
    use s4_rui::{Dialog, Node, Side, view};

    use crate::{Kept, Key, Layout, Role, Way, layout::What, view::testing::*};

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
        assert!(under.height < over.height && bright(&over.ink) > 0.9);
        let shown: Vec<_> = view.targets().iter().map(|(_, shown)| shown.is_some()).collect();
        assert_eq!(shown, [false, true, true]);
        assert_eq!(view.target(around(&app.layout, "Under").rect[0].map(|at| at + LINE)), None);
        assert_in_panel(&view);
    }

    /// The focus goes to a dialog's × as it opens, and stays in the dialog, which Escape and
    /// the × dismiss; once it is gone, the focus is back where it was.
    #[test]
    fn the_focus_stays_in_a_dialog() {
        let page = laid_out(&document(view::column().button("Under", ()).text("After")));
        let mut app = Used::new(|| over(dialog()));
        typed(&page, &mut app.kept, &[Key::Tab]);
        page.draw(&mut app.kept);
        let under = app.kept.focus();
        let close = app.view().targets()[1].0;
        assert_eq!(app.kept.focus(), Some(close));
        assert_eq!([Key::Enter, Key::Escape].map(|key| app.key(key)), [Some(Did::Close), Some(Did::Close)]);
        assert_eq!((app.select(None), app.view().levels().len()), (None, 2));
        let keep = whole(around(&app.layout, "Keep").node.unwrap());
        for (key, focus) in [(Key::Tab, keep), (Key::Tab, close), (Key::BackTab, keep), (Key::Down, keep)] {
            assert_eq!((app.key(key), app.kept.focus()), (None, Some(focus)), "{key:?}");
        }
        assert_eq!(app.key(Key::Enter), Some(Did::Keep));
        page.draw(&mut app.kept);
        assert_eq!(app.kept.focus(), under);
    }

    /// A dialog that comes as the user types gets none of it: the letters go on in their field,
    /// under it. Escape, Enter or Tab, either way, ends the typing alone, and nothing has the
    /// focus then: Enter and Space press nothing, Escape dismisses the dialog, and Tab, either
    /// way, goes in it. Once it is gone, the focus is back in the field.
    #[test]
    fn a_dialog_waits_until_the_typing_ends() {
        let page = || view::column().child(view::field("", |_| Did::Under));
        let laid_out = |page| laid_out(&committed(s4_rui::View::new(page).into_protocol()));
        let dialogs = [dialog, || dialog().header(view::field("", |_| Did::Keep))];
        let ends = [Key::Escape, Key::Enter, Key::Tab, Key::BackTab];
        for (dialog, ends) in dialogs.iter().flat_map(|dialog| ends.map(|key| (dialog, key))) {
            let (before, asks) = (laid_out(page()), laid_out(page().child(dialog().build())));
            let mut kept = Kept::default();
            let field = before.draw(&mut kept).targets()[0].0;
            kept.focus_on(Some(field));
            sends(&before, &mut kept, Key::Char('R'), 1);
            for key in "obin".chars().map(Key::Char).chain([Key::Space]) {
                assert!(matches!(sends(&asks, &mut kept, key, 1), Some(UiEvent::Input { .. })));
            }
            assert_eq!((kept.focus(), kept.text(field.node, "")), (Some(field), "Robin "));
            for key in [ends, Key::Enter, Key::Space] {
                assert_eq!(sends(&asks, &mut kept, key, 1), None);
                asks.draw(&mut kept);
                assert_eq!((kept.typing(), kept.focus()), (false, None), "{ends:?} {key:?}");
            }
            assert!(matches!(sends(&asks, &mut kept, Key::Escape, 1), Some(UiEvent::Action { .. })));
            let inside: Vec<_> = asks.presses(&kept).iter().map(|press| press.target).collect();
            let [first, .., last] = inside[..] else { panic!("{inside:?}") };
            for (key, to) in [(Key::Tab, first), (Key::BackTab, last)] {
                kept.focus_on(None);
                assert_eq!((sends(&asks, &mut kept, key, 1), kept.focus()), (None, Some(to)), "{key:?}");
            }
            before.draw(&mut kept);
            assert_eq!(kept.focus(), Some(field));
        }
    }

    /// Nor one that comes as the user searches a select, which closes as they are done: the app is told
    /// nothing of either.
    #[test]
    fn a_dialog_waits_until_a_search_ends() {
        let page = || view::column().child(view::select(["Clay", "Loam"], 0, true, |_| Did::Under));
        let laid_out = |page| laid_out(&committed(s4_rui::View::new(page).into_protocol()));
        for ends in [Key::Escape, Key::Enter, Key::Tab, Key::BackTab] {
            let (before, asks) = (laid_out(page()), laid_out(page().child(dialog().build())));
            let mut kept = Kept::default();
            for key in [Key::Tab, Key::Enter, Key::Char('l')] {
                assert_eq!(sends(&before, &mut kept, key, 1), None);
            }
            let search = kept.focus().unwrap();
            for key in [Key::Char('o'), Key::Space, Key::Char('a')] {
                assert_eq!(sends(&asks, &mut kept, key, 1), None);
            }
            assert_eq!((kept.focus(), kept.text(search.node, "")), (Some(search), "lo a"));
            for key in [ends, Key::Enter, Key::Space] {
                assert_eq!(sends(&asks, &mut kept, key, 1), None);
                asks.draw(&mut kept);
                assert_eq!((kept.typing(), kept.focus()), (false, None), "{ends:?} {key:?}");
            }
            assert!(!kept.any_opened() && kept.text(search.node, "").is_empty() && !kept.is_due());
        }
    }

    /// In a field of a dialog Escape ends the typing, and then dismisses the dialog.
    #[test]
    fn a_field_in_a_dialog_is_typed_in() {
        let mut app = Used::new(|| over(dialog().body(view::field("", |_| Did::Keep))));
        assert_eq!([Key::Tab, Key::Char('a')].map(|key| app.key(key)), [None, Some(Did::Keep)]);
        assert!(app.kept.typing());
        assert_eq!([Key::Escape; 2].map(|key| app.key(key)), [None, Some(Did::Close)]);
    }

    /// If a dialog goes as the user types in it, the focus is back where it was before once they
    /// are done.
    #[test]
    fn a_dialog_that_goes_as_one_types_gives_the_focus_back() {
        let asks = Used::new(|| over(dialog().body(view::field("", |_| Did::Keep)))).layout;
        let gone = laid_out(&document(view::column().button("Under", ())));
        let mut kept = Kept::default();
        typed(&gone, &mut kept, &[Key::Tab]);
        let under = kept.focus();
        typed(&asks, &mut kept, &[Key::Tab, Key::Char('a')]);
        gone.draw(&mut kept);
        assert!(kept.typing() && kept.focus().is_none());
        typed(&gone, &mut kept, &[Key::Escape]);
        assert_eq!(kept.focus(), under);
    }

    /// Once a dialog that came as the user typed has gone, the focus is in the field they typed in
    /// then, not in the one of an earlier dialog, which went while they typed.
    #[test]
    fn a_dialog_gives_the_focus_back_to_the_field_it_came_over() {
        let page = || view::column().child(view::field("", |_| Did::Under)).child(view::field("", |_| Did::Under));
        let laid_out = |page| laid_out(&committed(s4_rui::View::new(page).into_protocol()));
        let (page, asks) = (laid_out(page()), laid_out(page().child(dialog().build())));
        let mut kept = Kept::default();
        typed(&page, &mut kept, &[Key::Tab, Key::Char('a')]);
        typed(&asks, &mut kept, &[]);
        typed(&page, &mut kept, &[Key::Tab, Key::Char('p')]);
        let second = kept.focus();
        typed(&asks, &mut kept, &[Key::Char('w'), Key::Escape]);
        assert_eq!(kept.focus(), None);
        typed(&page, &mut kept, &[Key::Char('!')]);
        assert_eq!((kept.focus(), kept.text(second.unwrap().node, "")), (second, "pw!"));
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

    /// However much is in the header and the footer, the × is there to press, the body shows
    /// and scrolls, and the view says that some is cut.
    #[test]
    fn a_high_header_leaves_the_rest_its_room() {
        let title = |length: usize| dialog().header(view::text("a word ".repeat(length / 7)));
        let row = |n| view::row().button(format!("Tool {n}"), Did::Keep);
        let footer = || (0..30).fold(view::column(), |column, n| column.child(row(n)));
        let long = || view::text("One tool after another. ".repeat(60));
        for (high, cut) in
            [(title(21), false), (title(600), true), (title(1500), true), (title(1500).footer(footer()), true)]
        {
            let root = over(high.body(long()));
            let document = committed(s4_rui::View::new(root).into_protocol());
            for viewport in [VIEWPORT, SHELL] {
                let (layout, mut kept) = (Layout::new(&document, viewport), Kept::default());
                let view = layout.draw(&mut kept);
                let targets: Vec<_> = view.targets().iter().filter(|(_, shown)| shown.is_some()).collect();
                let &[&(close, Some(rect)), (_, Some(_)), ..] = &targets[..] else { panic!("{targets:?}") };
                assert!(near(rect[1][1] - rect[0][1], 2.0 * layout.line) && kept.focus() == Some(close), "{rect:?}");
                assert_eq!(view.cut(), cut);
                let body = layout.items.iter().find(|item| item.what == What::Scroll).unwrap();
                assert!(viewport == VIEWPORT || body.rect[1][1] - body.rect[0][1] > 2.0 * layout.line);
                assert!(kept.more(body.node.unwrap(), Way::Down));
            }
        }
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
        // The one over the others is among them.
        assert!(kept.focus().is_some() && kept.focus() == view.targets().last().map(|&(target, _)| target));
    }

    #[test]
    fn a_dialog_can_be_read() {
        let footer = view::row().gap(1.0).button("Keep", ());
        assert_readable(view::dialog().header(view::text("a")).body(view::text("b")).footer(footer).build());
    }
}
