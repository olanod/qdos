//! `s4.field`: a line to type in, as dark as the panel within its border, where a button is
//! raised and rounder; its text at its start, or a quieter placeholder while it has none. The
//! app is sent the whole text as an input when it changes, and Enter as an activation. A
//! password shows a dot for each character. A textarea has several lines, and Enter begins another.
//! It is at least [`ROWS`] lines high, and higher if the app says so, however much is in it, so that
//! no key asks for a layout.
//!
//! A number has a − and a + at its end, each a press for one less or more, as ↓ and ↑ are while the
//! user types there. S4 has no word for how far it may go, and any text may still be typed, for the
//! app to check. A search has a magnifier, and a × that clears it, where they type on. After a
//! press on the others the user doesn't type, as they picked no field. While the text that the user types in goes on
//! past them they aren't there, so that no press that is to have it go on is on them.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Field, Holds, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
    typing::{MAX_TYPED, TYPED},
};

/// How far in its box its text is, in `ch`.
const INSET: f32 = 1.5;
/// How many lines a textarea shows at least.
const ROWS: f32 = 3.0;

impl Tree {
    pub(super) fn field(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let (holds, icon, edits): (_, _, &[_]) = match node.text("type") {
            Some("password") => (Holds::Secret, None, &[]),
            Some("textarea") => (Holds::Lines, None, &[]),
            Some("number") => (Holds::Number, None, &[(Part::Less, Icon::Minus), (Part::More, Icon::Plus)]),
            Some("search") => (Holds::Line, Some(Icon::Search), &[(Part::Clear, Icon::Cross)]),
            _ => (Holds::Line, None, &[]),
        };
        let line = self.metrics.line;
        let text = node.text("value").unwrap_or_default();
        let [value, placeholder] = [text, node.text("placeholder").unwrap_or_default()].map(|text| self.bounded(text));
        // One cut, or too long, is not typed in: the app would be sent it without its end.
        if value != text || text.len() > MAX_TYPED {
            self.disable(node);
        }
        let mut style = self.control(node.layout, at);
        if holds == Holds::Lines {
            style.align_items = Some(AlignItems::STRETCH);
            style.min_size.height = Dimension::length((CONTROL_LINES - 1.0 + ROWS) * line);
        }
        let role = if self.is_disabled(node) { Role::Faint } else { Role::Text };
        let field = Field { value, placeholder, size: self.metrics.em, role, holds, width: 0.0 };
        self.typed_in(Press::new(node.id, Part::Whole, Does::Activate), icon, field, edits, style, at)
    }

    /// Adds a box, set by `style`, with an `icon`, if any, `field`, which `press` is for, and the
    /// parts that `edits` it, each by its icon.
    pub(super) fn typed_in(
        &mut self,
        press: Press,
        icon: Option<Icon>,
        field: Field,
        edits: &[(Part, Icon)],
        mut style: Style,
        at: At,
    ) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let (node, disabled) = (press.target.node, field.role == Role::Faint);
        let surface = Surface {
            fill: Some(if disabled { Role::Surface } else { Role::Panel }),
            border: (!disabled).then_some(if at.invalid { Role::Danger } else { Role::Border }),
            radius: ROW_RADIUS * line,
            ..Surface::default()
        };
        let inset = LengthPercentage::length(INSET * ch);
        (style.padding.left, style.padding.right) = (inset, inset);
        if !edits.is_empty() {
            // They are as high as it is, and at its end.
            style.padding = taffy::Rect { left: inset, ..padding(0.0, 0.0) };
        }
        let value = Some((TYPED, Some(field.value.len() as f64)));
        let row = Item { press: Some(press), value, ..Item::new(Some(node), What::Box(surface)) };
        let inside = self.add(row, style, at)?;
        if let Some(icon) = icon {
            self.icon(What::Icon(icon, Role::Muted), em, inside)?;
        }
        let mut style = Style { flex_grow: 1.0, flex_basis: Dimension::length(WIDE * ch), ..Style::default() };
        style.min_size.height = Dimension::length(line);
        self.add(Item::new(Some(node), What::Field(field)), style, inside)?;
        let radius = CONTROL_RADIUS * line;
        edits.iter().try_for_each(|&(part, icon)| {
            let press = Press { group: at.group.unwrap_or(node), ..Press::new(node, part, Does::Edit) };
            let button = Item {
                press: (!disabled).then_some(press),
                ..Item::new(None, What::Box(Surface { radius, ..Surface::default() }))
            };
            let [icon, faint] = [Role::Text, Role::Faint].map(|role| What::Icon(icon, role));
            let icon = match part {
                _ if disabled => Item::new(None, faint),
                // There is nothing to clear.
                Part::Clear => Item::turned(icon, faint, 0.0..=0.0),
                _ => Item::new(None, icon),
            };
            self.icon_control(button, icon, inside)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Document, NodeId, UiEvent, Value};
    use s4_rui::{Command, Field, Node, view};

    use super::*;
    use crate::{Color, Kept, Key, Layout, Quad, Rect, Said, Target, View, Way, Written, view::testing::*};

    fn field(value: &str) -> Field<()> {
        view::field(value, |_| ())
    }

    /// `root` with the first field in it selected, for the user to type in: its layout, and
    /// what is kept of it.
    fn typing(root: impl Into<Node<()>>) -> (Layout, Kept) {
        let (layout, mut kept, view) = shown(root);
        kept.focus_on(Some(view.targets()[0].0));
        typed(&layout, &mut kept, &[Key::Select]);
        (layout, kept)
    }

    /// The glyphs of `view` in `role`'s colour, corners and the signs that a text goes on apart, and its caret, if it
    /// shows.
    fn glyphs(view: &View, role: Role) -> Vec<Quad> {
        let is_glyph = |quad: &&Quad| quad.color == role.color() && !is_corner(quad) && sign(quad).is_none();
        level(view).ink.iter().filter(is_glyph).copied().collect()
    }

    /// Which of the signs that a text goes on `quad` is: up, down, left or right.
    fn sign(quad: &Quad) -> Option<usize> {
        let signs = [Icon::ChevronUp, Icon::ChevronDown, Icon::ChevronLeft, Icon::ChevronRight];
        signs.iter().position(|icon| icon.uv() == quad.uv)
    }

    /// The signs of `view`, each with where its middle is.
    fn signs(view: &View) -> Vec<(usize, [f32; 2])> {
        let middle = |[from, to]: Rect| [0, 1].map(|n| (from[n] + to[n]) / 2.0);
        level(view).ink.iter().filter_map(|quad| Some((sign(quad)?, middle(quad.rect)))).collect()
    }

    fn caret(view: &View) -> Option<Rect> {
        let caret = |quad: &&Quad| quad.color == Role::Focus.color() && near(quad.rect[1][1] - quad.rect[0][1], LINE);
        let carets: Vec<_> = level(view).solid.iter().filter(caret).map(|quad| quad.rect).collect();
        assert!(carets.len() <= 1);
        // It is on the line said to have it.
        assert_eq!(carets.first().map(|at| [at[0][1], at[1][1]]), view.caret().map(|line| [line[0][1], line[1][1]]));
        carets.first().copied()
    }

    /// The field in `layout`: where its text is, and its box.
    fn rects(layout: &Layout) -> [Rect; 2] {
        let text = layout.items.iter().find(|item| matches!(item.what, What::Field(_))).unwrap();
        [text.rect, layout.items[text.parent.unwrap()].rect]
    }

    /// What is typed is in place of the placeholder, before the caret, which shows only while
    /// the user types; the app is told of the whole text, and Enter submits it.
    #[test]
    fn a_field_shows_what_is_typed() {
        let (layout, mut kept) = typing(view::column().child(view::field("", |_| ()).placeholder("Name")));
        let focus = kept.focus();
        assert_eq!(caret(&drawn(&layout, focus)), None, "the focus alone");
        let empty = typed(&layout, &mut kept, &[]);
        assert_eq!((glyphs(&empty, Role::Muted).len(), glyphs(&empty, Role::Text).len()), (4, 0));
        let [[left, _], _] = rects(&layout)[0];
        assert!(caret(&empty).unwrap()[1][0] < left, "clear of the placeholder");
        let ada = typed(&layout, &mut kept, &[Key::Char('A'), Key::Char('d'), Key::Char('a')]);
        assert_eq!((glyphs(&ada, Role::Muted).len(), glyphs(&ada, Role::Text).len()), (0, 3));
        assert!(near(caret(&ada).unwrap()[0][0], left + crate::measure("Ada") * EM));
        let node = focus.unwrap().node;
        assert_eq!(kept.report(), Some(UiEvent::Input { node, value: "Ada".into() }));
        assert_eq!(layout.key(&ada, &mut kept, Key::Enter), Some(UiEvent::Activate { node }));
    }

    /// The caret and the text are in the field wherever the caret is in a text longer than
    /// it, which stays until the caret goes past an edge, and then has it further in; one not typed in shows
    /// its start, cut.
    #[test]
    fn a_long_text_follows_the_caret() {
        let text = "a long list of seeds to sow before the last frost is over, and after it";
        let (layout, mut kept) = typing(view::column().child(field(text)));
        let [[left, _], [right, _]] = rects(&layout)[1];
        let (mut last, mut moves) = (f32::MAX, 0);
        for key in [Key::End].into_iter().chain([Key::Left; 80]) {
            let view = typed(&layout, &mut kept, &[key]);
            let [[from, _], [to, _]] = caret(&view).unwrap();
            assert!(left < from && to < right, "{from} {to}");
            if from > last {
                assert!(last < left + 3.0 * EM && from > left + 5.0 * EM, "{last} {from}");
                moves += 1;
            }
            assert!(glyphs(&view, Role::Text).iter().all(|quad| left < quad.rect[0][0] && quad.rect[1][0] < right));
            last = from;
        }
        assert!(moves > 0 && last < rects(&layout)[0][0][0], "before the first character");
        let resting = glyphs(&drawn(&layout, None), Role::Text);
        let cut = crate::quads("…", EM, [0.0; 2], Role::Text.color()).next().unwrap();
        assert_eq!(resting.last().unwrap().uv, cut.uv);
        assert_eq!(resting[0], glyphs(&layout.draw(&mut kept), Role::Text)[0]);
    }

    /// A textarea is typed in as wrapped: Enter begins a line, ↑ and ↓ go from line to line and
    /// stop at the ends, and End goes to the end of one; none of them ends typing, submits or
    /// scrolls the view.
    #[test]
    fn a_textarea_has_lines() {
        let (layout, mut kept) = typing(more_lines(view::scroll().child(field("Beans").multiline()), 40));
        let ([[left, top], _], scroll) = (rects(&layout)[0], layout.items[0].node.unwrap());
        let mut at = |keys: &[Key]| {
            let [from, _] = caret(&typed(&layout, &mut kept, keys)).unwrap();
            [((from[0] - left) / EM).round(), ((from[1] - top) / LINE).round()]
        };
        let [beans, p] = ["Beans", "P"].map(|text| crate::measure(text).round());
        assert_eq!(at(&[]), [beans, 0.0]);
        assert_eq!(at(&[Key::Enter]), [0.0, 1.0]);
        assert_eq!(at(&[Key::Char('P'), Key::Up, Key::End]), [beans, 0.0]);
        assert_eq!(at(&[Key::Up, Key::Down, Key::Down]), [p, 1.0]);
        assert_eq!(at(&[Key::Home]), [0.0, 1.0]);
        assert!(kept.typing());
        assert_eq!(scrolled(&layout, &kept, scroll), 0.0);
        let node = kept.focus().unwrap().node;
        assert_eq!(kept.report(), Some(UiEvent::Input { node, value: "Beans\nP".into() }));
        typed(&layout, &mut kept, &[Key::Escape, Key::Down]);
        assert!(!kept.typing() && scrolled(&layout, &kept, scroll) > 0.0, "↓ goes past it");
    }

    /// Under a dialog that came as the user types, a textarea still has its lines, for ↑, ↓ and
    /// Home, and for Enter, which begins one: what comes after it is for the textarea too, until
    /// Escape or Tab, which end the typing alone.
    #[test]
    fn a_textarea_under_a_dialog_still_has_lines() {
        let page = || view::column().child(field("Beans\nPeas").multiline());
        let dialog = view::dialog().header(view::text("Clear the bench?")).on_dismiss(()).build();
        let asks = laid_out(&document(page().child(dialog)));
        use Key::{BackTab, Char, Down, Enter, Escape, Home, Tab, Up};
        for ends in [Escape, Tab, BackTab] {
            let (_, mut kept) = typing(page());
            let focus = kept.focus();
            typed(&asks, &mut kept, &[Up, Up, Home, Char('2'), Down, Down, Home, Char('3'), Enter, Char('4')]);
            assert!(kept.typing() && kept.focus() == focus);
            let long = typed(&asks, &mut kept, &[Enter; 20]);
            let [[left, top], _] = rects(&asks)[1];
            assert!(long.levels()[0].ink.iter().all(|quad| sign(quad).is_none()));
            assert_eq!(long.edge([left + 1.0, top + 1.0]), None, "nothing there is to press");
            typed(&asks, &mut kept, &[Key::Backspace; 20]);
            typed(&asks, &mut kept, &[ends]);
            assert_eq!((kept.typing(), kept.focus()), (false, None), "{ends:?}");
            assert_eq!(kept.text(focus.unwrap().node, ""), "2Beans\n3\n4Peas");
        }
    }

    /// The caret and all the lines that show are in a textarea wherever the caret is, in words
    /// and among spaces wider than it too, and nothing is cut: as it goes past the first line that shows,
    /// or the last, it is on the middle one, but for the first and the last of the text. At rest
    /// it shows its first lines, the last cut.
    #[test]
    fn a_long_textarea_follows_the_caret() {
        let long = "Sow after the last frost. ".repeat(20) + &"x".repeat(200) + &" ".repeat(99) + "\n\nWater them.";
        let (layout, mut kept) = typing(view::column().child(field(&long).multiline()));
        let [[[_, top], _], around] = rects(&layout);
        let cut = crate::quads("…", EM, [0.0; 2], Role::Text.color()).next().unwrap();
        let mut on = Vec::new();
        // To the end of the spaces, and on to the first line and back to the last.
        let spaces = [Key::Down, Key::Up, Key::Up, Key::End];
        for key in spaces.into_iter().chain([Key::Up; 18]).chain([Key::Left; 5]).chain([Key::Down; 20]) {
            let view = typed(&layout, &mut kept, &[key]);
            let at = caret(&view).unwrap();
            on.push(((at[0][1] - top) / LINE).round());
            assert!(around[0][0] < at[0][0] && at[1][0] < around[1][0], "{at:?}");
            let glyphs = glyphs(&view, Role::Text);
            assert!(glyphs.iter().all(|quad| around[0][0] < quad.rect[0][0] && quad.rect[1][0] < around[1][0]));
            assert!(glyphs.iter().all(|quad| around[0][1] < quad.rect[0][1] && quad.rect[1][1] < around[1][1]));
            assert!(glyphs.iter().all(|quad| quad.uv != cut.uv));
        }
        on.dedup();
        assert!(on.windows(2).all(|rows| (rows[0] - rows[1]).abs() == 1.0) && on.contains(&0.0), "{on:?}");
        assert_eq!([on[0], on[on.len() - 1]], [2.0; 2]);
        let resting = glyphs(&drawn(&layout, None), Role::Text);
        assert_eq!(resting.last().unwrap().uv, cut.uv);
    }

    /// In a textarea higher than the scroll it is in, the caret shows wherever it is, and
    /// whichever way the user scrolls while they type.
    #[test]
    fn a_textarea_higher_than_its_scroll_shows_the_caret() {
        for lines in [2, 60] {
            let tall = field(&"Beans\n".repeat(lines)).multiline().height_units(30.0);
            let form = view::column().text("Notes").child(tall).text("Kept until spring");
            let (layout, mut kept) = typing(view::scroll().child(form).build().height_units(8.0));
            let scroll = layout.items.iter().find(|item| matches!(item.what, What::Scroll)).unwrap().rect;
            assert!(rects(&layout)[1][1][1] > scroll[1][1] + 10.0 * LINE);
            let moves = [Key::Down].into_iter().chain([Key::Up; 70]).chain([Key::Down; 70]).chain([Key::PageUp; 4]);
            for key in moves.chain([Key::PageDown; 8]) {
                let view = typed(&layout, &mut kept, &[key]);
                let Some(at) = caret(&view) else { panic!("{lines} {key:?}: no caret") };
                assert!(scroll[0][1] <= at[0][1] && at[1][1] <= scroll[1][1], "{lines} {key:?} {at:?}");
            }
        }
    }

    /// A textarea shows three lines, whatever is in it, or more if the app says so: as many as
    /// the height it gives, but for a line of space around them.
    #[test]
    fn a_textarea_is_as_high_whatever_is_in_it() {
        let lines = |text: &str, units| {
            let field = field(text).multiline().height_units(units);
            let [[_, top], [_, bottom]] = rects(&laid_out(&document(view::column().child(field))))[0];
            ((bottom - top) / LINE).round()
        };
        let many = "Beans\n".repeat(20);
        assert_eq!([lines("", 1.0), lines(&many, 1.0), lines(&many, 9.0)], [3.0, 3.0, 8.0]);
    }

    /// A pasted text goes in at the caret, all at once: a line break in it submits nothing, and
    /// is a space where there is one line.
    #[test]
    fn a_paste_is_one_text() {
        let one = || field("one two");
        for (field, value) in [(one(), "onea b cd two"), (one().multiline(), "onea\nb\ncd two")] {
            let (layout, mut kept) = typing(view::column().child(field));
            let view = typed(&layout, &mut kept, &[Key::Left; 4]);
            layout.paste(&view, &mut kept, || Some("a\r\nb\rc\u{1b}d".into()));
            assert!(kept.typing());
            let node = kept.focus().unwrap().node;
            assert_eq!(kept.report(), Some(UiEvent::Input { node, value: value.into() }));
        }
    }

    /// The last text that was pasted or said is taken back at once, and what it was in place of is
    /// selected again; but not while the field has another text than it made, nor in another field.
    #[test]
    fn what_came_at_once_is_undone_at_once() {
        let pastes = |layout: &Layout, kept: &mut Kept, text: &str| {
            layout.paste(&layout.draw(kept), kept, || Some(text.into()));
        };
        let undoes = |layout: &Layout, kept: &mut Kept| layout.undoes(&layout.draw(kept), kept);
        let (layout, mut kept, node) = speaking(view::column().child(field("Beans")).child(field("")));
        let text = |kept: &Kept| kept.text(node, "Beans").to_owned();
        typed(&layout, &mut kept, &[Key::Undo]);
        assert_eq!((text(&kept).as_str(), undoes(&layout, &mut kept)), ("Beans", false));
        pastes(&layout, &mut kept, " and peas");
        assert!(undoes(&layout, &mut kept));
        kept.parted();
        assert!(layout.listen(&layout.draw(&mut kept), &mut kept) && layout.said(&mut kept, "in rows") == Said::Whole);
        assert_eq!(text(&kept), "Beans and peas in rows");
        typed(&layout, &mut kept, &[Key::Left, Key::Undo]);
        assert_eq!(text(&kept), "Beans and peas");
        typed(&layout, &mut kept, &[Key::Undo]);
        assert_eq!(text(&kept), "Beans and peas", "only the last");
        typed(&layout, &mut kept, &[Key::All]);
        pastes(&layout, &mut kept, "Squash");
        typed(&layout, &mut kept, &[Key::Undo]);
        assert_eq!((text(&kept).as_str(), layout.copied(&kept)), ("Beans and peas", Some("Beans and peas")));
        pastes(&layout, &mut kept, "Squash");
        typed(&layout, &mut kept, &[Key::Char('!'), Key::Undo]);
        assert_eq!((text(&kept).as_str(), undoes(&layout, &mut kept)), ("Squash!", false));
        typed(&layout, &mut kept, &[Key::Backspace, Key::Tab, Key::Undo, Key::BackTab, Key::Undo]);
        assert_eq!(text(&kept), "Squash");
    }

    /// There is nothing to undo while the field doesn't show and the user doesn't type in it.
    #[test]
    fn what_is_out_of_sight_is_not_undone() {
        let rows = (0..40).fold(view::column().child(field("")), |rows, _| rows.text("Beans"));
        let (layout, mut kept) = typing(view::column().child(view::scroll().child(rows)));
        layout.paste(&layout.draw(&mut kept), &mut kept, || Some("peas".into()));
        let node = kept.focus().unwrap().node;
        for (typing, undone) in [(true, true), (false, false)] {
            kept.set_typing(typing);
            layout.draw(&mut kept).scroll(&mut kept, [WIDTH / 2.0, LINE], 1000.0);
            let view = layout.draw(&mut kept);
            assert!(!view.shows(kept.focus().unwrap()));
            assert_eq!(layout.undoes(&view, &kept), undone);
            layout.key(&view, &mut kept, Key::Undo);
            assert_eq!(kept.text(node, "").is_empty(), undone);
            layout.paste(&view, &mut kept, || Some("peas".into()));
        }
    }

    /// With nothing in it a paste leaves what is selected; and none is asked for with no field to
    /// take it.
    #[test]
    fn a_paste_of_nothing_changes_nothing() {
        let (layout, mut kept) = typing(view::column().child(field("peas")).button("Sow", ()));
        let view = typed(&layout, &mut kept, &[Key::All]);
        for nothing in [None, Some(""), Some("\u{1b}")] {
            layout.paste(&view, &mut kept, || nothing.map(String::from));
            assert_eq!(layout.copied(&kept), Some("peas"));
        }
        let view = typed(&layout, &mut kept, &[Key::Tab]);
        layout.paste(&view, &mut kept, || panic!("a button takes no text"));
    }

    /// The first field of `root` as the user speaks in it: its layout, what is kept of it, and its
    /// node.
    fn speaking(root: impl Into<Node<()>>) -> (Layout, Kept, NodeId) {
        let (layout, mut kept, view) = shown(root);
        kept.focus_on(Some(view.targets()[0].0));
        assert!(layout.listen(&view, &mut kept) && !kept.typing());
        let node = kept.focus().unwrap().node;
        (layout, kept, node)
    }

    /// Which keys send the text or leave the field, so that what is said is to be in it before. In one of
    /// many lines Enter begins the next, and while the user types the arrows move the caret.
    #[test]
    fn some_keys_leave_a_field() {
        use Key::{BackTab, Char, Down, Enter, Tab, Up};
        for (page, sends) in [(field("Beans"), true), (field("Beans").multiline(), false)] {
            let (layout, mut kept, _) = speaking(view::column().child(page));
            let leaves = |kept: &Kept| [Tab, BackTab, Enter, Up, Down, Char('s')].map(|key| layout.leaves(kept, key));
            assert_eq!(leaves(&kept), [true, true, sends, true, true, false]);
            kept.hears("and");
            assert_eq!(leaves(&kept), [true, true, sends, false, false, false]);
        }
    }

    /// Words heard so far show at the caret, quieter and underlined, each time in place of those
    /// before, and the app is told of none; a sentence that was said is then the text, all of it at once,
    /// with the caret after it, and the next goes after that.
    #[test]
    fn words_heard_become_the_text_once_said() {
        for page in [field("Beans"), field("Beans").multiline()] {
            let (layout, mut kept, node) = speaking(view::column().child(page));
            // How many letters are text, how many are quieter and how many lines are under them, and
            // how far along the caret is.
            let shows = |kept: &mut Kept| {
                let view = layout.draw(kept);
                let along = caret(&view).unwrap()[0][0] - rects(&layout)[0][0][0];
                let under = level(&view).solid.iter().filter(|quad| quad.color == Role::Muted.color()).count();
                let letters = [Role::Text, Role::Muted].map(|role| glyphs(&view, role).len());
                (letters, under, (along / EM).round())
            };
            let along = |text| crate::measure(text).round();
            for (words, count, text) in
                [("and be", 5, "Beans and be"), ("and peas", 7, "Beans and peas"), ("", 0, "Beans")]
            {
                assert!(kept.hears(words));
                assert_eq!(shows(&mut kept), ([5, count], usize::from(count > 0), along(text)), "{words}");
            }
            kept.hears("and");
            let told = matches!(kept.report(), Some(UiEvent::Input { .. }));
            assert_eq!((kept.text(node, "Beans"), told), ("Beans", false));
            assert_eq!(layout.said(&mut kept, "and peas."), Said::Whole);
            assert_eq!(shows(&mut kept), ([13, 0], 0, along("Beans and peas.")));
            assert_eq!(kept.report(), Some(UiEvent::Input { node, value: "Beans and peas.".into() }));
            assert!(kept.hears("Sow") && layout.said(&mut kept, "Sow them.") == Said::Whole && kept.typing());
            assert_eq!(kept.text(node, ""), "Beans and peas. Sow them.");
        }
    }

    /// Words heard in a textarea wrap with its text: each line of them is underlined from its first
    /// to its last, and no other is.
    #[test]
    fn words_heard_wrap() {
        let (layout, mut kept, _) = speaking(view::column().child(field("Beans").multiline()));
        let [[left, top], [right, _]] = rects(&layout)[0];
        kept.hears(&"and peas ".repeat(9));
        let view = layout.draw(&mut kept);
        let under: Vec<_> = level(&view).solid.iter().filter(|quad| quad.color == Role::Muted.color()).collect();
        let [first, .., last] = &under[..] else { panic!("{under:?}") };
        assert!(first.rect[0][0] > left + crate::measure("Beans") * EM && near(last.rect[0][0], left));
        for (nth, quad) in under.iter().enumerate() {
            let line = top + nth as f32 * LINE;
            assert!(line < quad.rect[0][1] && quad.rect[1][1] < line + LINE && quad.rect[1][0] <= right + 1.0);
        }
        assert_eq!((glyphs(&view, Role::Text).len(), glyphs(&view, Role::Muted).len()), (5, 9 * 7));
    }

    /// Of more than a field has room for, the shell is told that not all of it went in.
    #[test]
    fn a_full_field_takes_what_fits() {
        let full = "x".repeat(MAX_TYPED - 5);
        let page = document(view::column().child(field(&full)));
        for (said, went, text) in
            [("Sow", Said::Whole, " Sow"), ("Sow beans", Said::Cut, " Sow"), ("Beans", Said::Cut, "")]
        {
            let (layout, mut kept) = (Layout::new(&page, SHELL), Kept::default());
            let view = layout.draw(&mut kept);
            kept.focus_on(Some(view.targets()[0].0));
            assert!(layout.listen(&view, &mut kept));
            assert_eq!(layout.said(&mut kept, said), went, "{said}");
            assert!(kept.text(page.root.children[0].id, &full).strip_prefix(&full) == Some(text), "{said}");
        }
    }

    /// Of words without an end no more are kept than a field takes, up to a character's end.
    #[test]
    fn no_more_words_are_kept_than_a_field_takes() {
        let (_, mut kept, _) = speaking(view::column().child(field("")));
        for (words, len) in
            [("é".repeat(MAX_TYPED), MAX_TYPED), ("x".to_owned() + &"é".repeat(MAX_TYPED), MAX_TYPED - 1)]
        {
            assert!(kept.hears(&words));
            assert_eq!(kept.typing.heard.as_ref().map(|heard| heard.value.len()), Some(len));
        }
    }

    /// Escape takes the words heard away, and ends the typing; before any other key, a paste or a
    /// select they are the text, as if typed. With none heard yet a key does what it does. The user speaks
    /// on unless they leave the field.
    #[test]
    fn a_key_keeps_the_words_heard() {
        let page = || view::column().child(field("Beans")).button("Sow", ());
        for (key, words, text, types) in [
            (Key::Escape, "and", "Beans", false),
            (Key::Escape, "", "Beans", false),
            (Key::Char('!'), "and", "Beans and!", true),
            (Key::Char('!'), "", "Beans!", true),
            (Key::Backspace, "and", "Beans an", true),
            (Key::Tab, "and", "Beans and", false),
        ] {
            let (layout, mut kept, node) = speaking(page());
            kept.hears(words);
            typed(&layout, &mut kept, &[key]);
            assert_eq!((kept.text(node, "Beans"), kept.typing()), (text, types), "{key:?} {words}");
            assert_eq!(kept.listens(), types, "{key:?}");
        }
        let (layout, mut kept, node) = speaking(page());
        kept.hears("and");
        layout.paste(&layout.draw(&mut kept), &mut kept, || Some(" peas".into()));
        assert_eq!(kept.text(node, ""), "Beans and peas");
        let (layout, mut kept, node) = speaking(page());
        kept.hears("and");
        let view = layout.draw(&mut kept);
        layout.select(&view, &mut kept, Some(view.targets()[1].0));
        assert_eq!((kept.text(node, ""), kept.typing()), ("Beans and", false));
    }

    /// What was said before a key goes before it, in place of the words that showed then, unless the user
    /// changed those; and what was said after it at the caret.
    #[test]
    fn what_is_typed_and_said_goes_in_as_it_came() {
        use Key::{All, Backspace, Char, Delete, Left, Undo};
        let on = |heard: &str, keys: &[Key], said: &[&str], text: &str| {
            let (layout, mut kept, node) = speaking(view::column().child(field("Sow")));
            kept.hears(heard);
            typed(&layout, &mut kept, keys);
            assert!(kept.parts() && !kept.parts());
            // Of what was said before the key.
            assert!(kept.hears("more"));
            for said in said {
                layout.said(&mut kept, said);
            }
            kept.parted();
            assert!(kept.hears("now") && layout.said(&mut kept, "now") == Said::Whole);
            assert_eq!(kept.text(node, ""), text, "{heard} {keys:?}");
        };
        on("", &[Char('!')], &[], "Sow! now");
        on("", &[Char('!')], &["beans"], "Sow beans! now");
        on("bean", &[Char('!')], &["beans", "and peas."], "Sow beans and peas.! now");
        on("bean", &[Char('!'), Char('!')], &[""], "Sow bean!! now");
        on("beans", &[Backspace], &["beans."], "Sow bean now");
        on("beans", &[Undo], &["beans."], "Sow now");
        on("beans", &[All, Delete], &["beans."], "now");
        on("", &[Backspace], &["beans."], "So beans. now");
        // The caret stays where they put it.
        on("beans", &[Left, Left], &["beans."], "Sow bea now ns.");
    }

    /// The user speaks in no password, in no number, and in nothing that is not a field. What they say goes only
    /// where they began: not to a field that took its place.
    #[test]
    fn speech_goes_only_where_it_began() {
        let fields = [field("").password(), field("").number()].map(|field| view::column().child(field));
        for page in fields.into_iter().chain([view::column().button("Sow", ())]) {
            let (layout, mut kept, view) = shown(page);
            kept.focus_on(Some(view.targets()[0].0));
            assert!(!layout.listen(&view, &mut kept) && !kept.hears("peas"));
            assert!(layout.said(&mut kept, "peas") == Said::Nowhere && !kept.typing());
        }
        let page = document(view::column().child(field("")).child(field("")));
        for (stays, revision) in [(true, 1), (false, 2)] {
            let (layout, mut kept) = (laid_out(&page), Kept::default());
            let view = layout.draw(&mut kept);
            kept.focus_on(Some(view.targets()[0].0));
            assert!(layout.listen(&view, &mut kept));
            kept.settle(&stored(&page, revision, 0));
            let went = if stays { Said::Whole } else { Said::Nowhere };
            assert_eq!((kept.hears("peas"), layout.said(&mut kept, "peas")), (stays, went));
        }
        let (layout, mut kept, node) = speaking(view::column().child(field("")).child(field("")));
        let view = layout.draw(&mut kept);
        kept.focus_on(Some(view.targets()[1].0));
        assert!(!kept.hears("peas") && layout.said(&mut kept, "peas") == Said::Nowhere);
        assert_eq!(kept.text(node, ""), "");
    }

    /// Nor does it go in a field that became a password's or a number's, whether what is kept was settled or
    /// not, by what was said or by a key.
    #[test]
    fn a_password_or_a_number_takes_nothing_that_was_heard() {
        let page = document(view::column().child(field("")));
        let became = [field("").password(), field("").number()].map(|field| {
            let mut became = document(view::column().child(field));
            became.root.children[0].id = page.root.children[0].id;
            laid_out(&became)
        });
        let (page, node) = (laid_out(&page), page.root.children[0].id);
        let keys = [None, Some(Key::Left), Some(Key::Escape)];
        for (became, key) in became.iter().flat_map(|became| keys.map(|key| (became, key))) {
            let mut kept = Kept::default();
            let view = page.draw(&mut kept);
            kept.focus_on(Some(view.targets()[0].0));
            assert!(page.listen(&view, &mut kept) && kept.hears("peas"));
            let view = became.draw(&mut kept);
            assert!(glyphs(&view, Role::Muted).is_empty());
            match key {
                Some(key) => assert_eq!(became.key(&view, &mut kept, key), None),
                None => assert_eq!(became.said(&mut kept, "peas"), Said::Nowhere),
            }
            assert!(!kept.listens() && kept.text(node, "").is_empty(), "{key:?}");
            assert!(!matches!(kept.report(), Some(UiEvent::Input { .. })), "{key:?}");
        }
    }

    /// All of a text that is selected shows so, on each of its lines, and may be copied, but for
    /// a password; until a select, or Escape.
    #[test]
    fn what_is_selected_may_be_copied() {
        let chosen = |view: &View| level(view).solid.iter().filter(|quad| quad.color == Role::Chosen.color()).count();
        let text = "Beans\nPeas";
        for (field, lines, copied) in
            [(field(text), 1, Some(text)), (field(text).multiline(), 2, Some(text)), (field(text).password(), 1, None)]
        {
            let (layout, mut kept) = typing(view::column().child(field));
            for ends in [Key::Select, Key::Escape] {
                assert_eq!(layout.copied(&kept), None);
                assert_eq!(chosen(&typed(&layout, &mut kept, &[Key::All])), lines);
                assert_eq!(layout.copied(&kept), copied);
                assert_eq!(chosen(&typed(&layout, &mut kept, &[ends])), 0);
            }
            assert_eq!(layout.copied(&kept), None);
        }
        let (layout, mut kept) = typing(view::column().child(field("")));
        typed(&layout, &mut kept, &[Key::All]);
        assert_eq!(layout.copied(&kept), None, "nothing to copy");
    }

    /// A password is a dot for each character, whether the app has it or not, and whether it
    /// can be typed in; but what it is for, while it is empty, is said in letters.
    #[test]
    fn a_password_shows_only_dots() {
        let (layout, mut kept) = typing(view::column().child(field("né€").password()));
        let view = typed(&layout, &mut kept, &[Key::Left, Key::Char('x')]);
        let dots = glyphs(&view, Role::Text);
        let dot = crate::quads("•", EM, [0.0; 2], Role::Text.color()).next().unwrap();
        assert!(dots.len() == 4 && dots.iter().all(|quad| quad.uv[1] == dot.uv[1]), "{dots:?}");
        let node = kept.focus().unwrap().node;
        assert_eq!(kept.report(), Some(UiEvent::Input { node, value: "néx€".into() }));
        let mut empty = document(field("").password());
        empty.root.props.insert("placeholder".into(), Value::Text("PIN".into()));
        let hint = glyphs(&drawn(&laid_out(&empty), None), Role::Muted);
        assert!(hint.len() == 3 && hint.iter().all(|quad| quad.uv != dot.uv), "{hint:?}");
        let long = "p".repeat(MAX_TYPED + 1);
        let mut disabled = s4_rui::View::new(field("né€").password()).into_protocol();
        disabled.props.insert("disabled".into(), Value::Bool(true));
        for document in [document(field(&long).password()), committed(disabled)] {
            let shown = glyphs(&drawn(&laid_out(&document), None), Role::Faint);
            let cut = crate::quads("…", EM, [0.0; 2], Role::Faint.color()).next().unwrap();
            assert!(shown.len() > 2 && shown.iter().all(|quad| quad.uv[1] == dot.uv[1] || quad.uv == cut.uv));
        }
    }

    /// One disabled, or with a text too long to be sent back whole, is not typed in, and looks so,
    /// whatever command it names.
    #[test]
    fn a_field_is_typed_in_only_whole() {
        let typed_in = |field: Node<()>| {
            let page = view::column().command(Command::new("go", "Go", ()).unwrap()).unwrap();
            let layout = Layout::new(&document(page.child(field)), SHELL);
            let dims =
                layout.items.iter().any(|item| matches!(&item.what, What::Field(field) if field.role == Role::Faint));
            let targets = layout.presses(&Kept::default()).len();
            assert_eq!(targets, usize::from(!dims));
            targets == 1
        };
        let long = |more| Node::from(field(&"x".repeat(MAX_TYPED + more)));
        assert!(!typed_in(view::field("on", |_| ()).disabled(true).into()));
        assert_eq!([0, 1].map(|more| typed_in(long(more))), [true, false]);
        assert_eq!([0, 1].map(|more| typed_in(long(more).invoke("go").unwrap())), [true, false]);
    }

    /// Typing goes on from field to field, and ends as `Typing::on` says.
    #[test]
    fn typing_goes_on_until_the_user_ends_it() {
        let two = || view::column().child(view::field("", |_| ())).child(view::field("", |_| ())).button("Next", ());
        let after = |keys: &[Key]| {
            let (layout, mut kept) = typing(two());
            keys.iter().for_each(|&key| drop(sends(&layout, &mut kept, key, 1)));
            kept.typing()
        };
        use Key::{BackTab, Char, Down, Enter, Escape, Tab, Up};
        for keys in [&[Up][..], &[Down], &[Tab], &[Tab, Char('x'), BackTab, Up]] {
            assert!(after(keys), "{keys:?}");
        }
        for keys in [&[Escape][..], &[Enter], &[Tab, Tab], &[BackTab]] {
            assert!(!after(keys), "{keys:?}");
        }
        assert!(after(&[Escape, Char('x')]), "again");
    }

    /// A press in the field that the user is typing in puts the caret where they looked: at each place where a key takes
    /// it, on each line, between two dots too, and in what shows of a long text. The words heard so far stay.
    #[test]
    fn a_press_puts_the_caret_there() {
        let middle = |view: &View| caret(view).map(|[from, to]| [0, 1].map(|n| (from[n] + to[n]) / 2.0)).unwrap();
        let at = |kept: &Kept| kept.typing.caret.after;
        for (field, long) in [
            (field("Wim né€"), false),
            (field("Wim né€").password(), false),
            (field("Beans\n\nDill").multiline(), false),
            (field(&"Beans and peas ".repeat(20)), true),
        ] {
            let (layout, mut kept) = typing(view::column().child(field));
            let mut places = Vec::new();
            loop {
                let view = layout.draw(&mut kept);
                let (place, after) = (middle(&view), at(&kept));
                layout.caret_to(&view, &mut kept, place);
                assert_eq!(at(&kept), after);
                if places.last() == Some(&(place, after)) {
                    break;
                }
                places.push((place, after));
                typed(&layout, &mut kept, &[Key::Left]);
            }
            for (place, after) in places.into_iter().filter(|_| !long) {
                let view = typed(&layout, &mut kept, &[Key::End]);
                layout.caret_to(&view, &mut kept, place);
                assert_eq!(at(&kept), after, "{place:?}");
            }
        }

        let (layout, mut kept) = typing(view::column().child(field("Sow ")));
        let start = middle(&typed(&layout, &mut kept, &[Key::Home]));
        let view = typed(&layout, &mut kept, &[Key::End]);
        assert!(layout.listen(&view, &mut kept) && kept.hears("beans"));
        let view = layout.draw(&mut kept);
        layout.caret_to(&view, &mut kept, start);
        let view = typed(&layout, &mut kept, &[Key::Char('x')]);
        assert_eq!((kept.text(kept.focus().unwrap().node, ""), kept.listens()), ("xSow beans", true));
        assert_ne!(at(&kept), 0);
        kept.set_typing(false);
        layout.caret_to(&view, &mut kept, start);
        assert_eq!((at(&kept), kept.typing()), (0, false));
    }

    /// A text longer than its field stays where it is as a press puts the caret where it shows, so that the next press
    /// at the same spot is at the same place; and one past the edge goes on to what is there.
    #[test]
    fn a_press_leaves_a_long_text_where_it_is() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        for (field, edges) in [
            (field(&seeds), [[0.02, 0.5], [0.98, 0.5]]),
            (field(&seeds).multiline(), [[0.02, 0.05], [0.98, 0.95]]),
        ] {
            let (layout, mut kept) = typing(view::column().child(field.width_units(40.0)));
            let [from, to] = rects(&layout)[1];
            let mut press = |[x, y]: [f32; 2]| {
                let view = layout.draw(&mut kept);
                layout.caret_to(&view, &mut kept, [from[0] + x * (to[0] - from[0]), from[1] + y * (to[1] - from[1])]);
                (kept.typing.caret.after, glyphs(&layout.draw(&mut kept), Role::Text))
            };
            let [end, middle] = [1.0, 0.5].map(|x| press([x, 0.5]));
            assert!(end.0 < middle.0);
            for spot in [[0.1, 0.5], [0.3, 0.3], [0.5, 0.5], [0.8, 0.7]] {
                let pressed = [press(spot), press(spot), press(spot)];
                assert!(pressed.iter().all(|now| *now == pressed[0]) && pressed[0].1 == middle.1, "{spot:?}");
            }
            // Up to its start, and back.
            for (edge, further, last) in [(edges[0], 1, seeds.len()), (edges[1], -1, 0)] {
                let gone: Vec<_> = (0..40).map(|_| further * press(edge).0 as isize).collect();
                assert!(gone.is_sorted() && gone[0] < gone[1], "{gone:?}");
                assert_eq!(gone[39].unsigned_abs(), last);
            }
        }
    }

    /// While the user types in it, a text longer than its field has a sign on the border at each edge that it goes on
    /// past, and only there. A press is on that edge from the text to half a line outside the border.
    #[test]
    fn a_long_text_has_a_sign_where_it_goes_on() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        for (field, [before, after], n) in
            [(field(&seeds), [2, 3], 0), (field(&seeds).multiline(), [0, 1], 1), (field(&seeds).password(), [2, 3], 0)]
        {
            let page = view::column().text("Seeds").child(field.width_units(40.0)).text("Soil");
            let (layout, mut kept) = typing(page);
            let border = rects(&layout)[1];
            let middle = [0, 1].map(|n| (border[0][n] + border[1][n]) / 2.0);
            let on = |border: f32, out: f32| {
                let mut at = middle;
                at[n] = border + out;
                at
            };
            let [start, end] = [border[0][n], border[1][n]];
            assert_eq!(signs(&layout.draw(&mut kept)), [(before, on(start, 0.0))], "at its end");
            let caret = on(start, 5.0);
            layout.caret_to(&layout.draw(&mut kept), &mut kept, caret);
            let view = layout.draw(&mut kept);
            assert_eq!(signs(&view), [(before, on(start, 0.0)), (after, on(end, 0.0))]);
            for (way, border, out) in [(Way::Up, start, -1.0), (Way::Down, end, 1.0)] {
                for (lines, is_on) in [(-0.4, true), (0.0, true), (0.45, true), (0.55, false)] {
                    let at = on(border, out * lines * LINE);
                    assert_eq!(view.edge(at), is_on.then_some(way), "{n} {lines}");
                    assert_eq!(view.target(at), kept.focus().filter(|_| is_on), "{n} {lines}");
                    let is_there = |[from, to]: Rect| (0..2).all(|n| from[n] <= at[n] && at[n] < to[n]);
                    assert_eq!(level(&view).covers().any(is_there), is_on, "{n} {lines}");
                }
                assert_eq!(view.edge(on(border, -out * 1.6 * LINE)), None);
            }
            typed(&layout, &mut kept, &[Key::All, Key::Char('x')]);
            assert!(signs(&layout.draw(&mut kept)).is_empty(), "short");
            kept.set_typing(false);
            assert!(signs(&layout.draw(&mut kept)).is_empty() && signs(&drawn(&layout, None)).is_empty(), "at rest");
        }
    }

    /// A line that stands less than a pixel before its end has no sign there: nothing more would show.
    #[test]
    fn a_line_all_but_at_its_end_has_no_sign_there() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (layout, mut kept) = typing(view::column().child(field(&seeds).width_units(40.0)));
        layout.draw(&mut kept);
        let end = kept.typing.begins.past;
        for (before, count) in [(0.0, 1), (0.5, 1), (5.0, 2)] {
            kept.typing.begins.past = end - before;
            // So that the caret is in sight.
            typed(&layout, &mut kept, &[Key::Left; 3]);
            assert_eq!(signs(&layout.draw(&mut kept)).len(), count, "{before}");
        }
    }

    /// While a text goes on to the right, the parts beside it are neither seen nor pressed. They are where they were at
    /// its end, clear of the text, and once it is shorter, or the user doesn't type. Those of another field stay.
    #[test]
    fn the_parts_beside_a_long_text_step_aside() {
        let digits = "1234567890".repeat(40);
        for (long, parts) in [(view::search(&digits, |_| ()), 1), (view::field(&digits, |_| ()).number(), 2)] {
            let page = view::column().child(long.width_units(40.0)).child(view::search("Peas", |_| ()));
            let (layout, mut kept) = typing(page);
            let field = kept.focus().unwrap();
            let shown = |view: &View| -> Vec<Rect> {
                let parts = view.targets().iter().filter(|(at, _)| at.node == field.node && *at != field);
                parts.filter_map(|&(_, shown)| shown).collect()
            };
            let resting = drawn(&layout, None);
            let (there, border) = (shown(&resting), rects(&layout)[1]);
            assert_eq!(there.len(), parts);
            let icons = |view: &View| {
                let icons = [Icon::Cross, Icon::Minus, Icon::Plus].map(|icon| icon.uv());
                level(view).ink.iter().filter(|quad| icons.contains(&quad.uv)).count()
            };
            assert_eq!(icons(&resting), parts + 1);
            let view = typed(&layout, &mut kept, &[Key::End]);
            assert_eq!((shown(&view), icons(&view), signs(&view).len()), (there.clone(), parts + 1, 1));
            assert!(view.caret().unwrap()[1][0] < there[0][0][0]);
            let view = typed(&layout, &mut kept, &[Key::Home]);
            assert_eq!((shown(&view).len(), icons(&view), signs(&view).len()), (0, 1, 1));
            for [[left, top], [right, bottom]] in &there {
                let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
                assert_eq!((view.target(middle), view.edge(middle)), (Some(field), Some(Way::Down)));
            }
            let [(_, [sign, _])] = signs(&layout.draw(&mut kept))[..] else { panic!() };
            assert!(near(sign, border[1][0]), "on the border, as of any field");
            typed(&layout, &mut kept, &[Key::Tab]);
            assert!(shown(&layout.draw(&mut kept)) == there && kept.focus() != Some(field));
            kept.focus_on(Some(field));
            typed(&layout, &mut kept, &[Key::Select, Key::All, Key::Char('7')]);
            assert_eq!((shown(&layout.draw(&mut kept)), kept.typing()), (there.clone(), true));
        }
    }

    /// What is beside a field that is typed in is still what a press there is on; but the sign is the field's, also
    /// where it stands over that.
    #[test]
    fn an_edge_leaves_what_is_beside_it() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let page = view::column().gap(0.0).child(field(&seeds).multiline()).child(view::button("Sow", ()));
        let (layout, mut kept) = typing(page);
        let view = typed(&layout, &mut kept, &[Key::Up; 20]);
        let (button, shown) = view.targets()[1];
        let [[left, top], _] = shown.unwrap();
        assert_eq!((view.edge([left + 9.0, top + 1.0]), view.target([left + 9.0, top + 1.0])), (None, Some(button)));
        assert_eq!(view.edge([left + 9.0, top - 1.0]), Some(Way::Down));
        let [(_, [middle, border])] = signs(&view)[..] else { panic!("{:?}", signs(&view)) };
        for (across, down, is_on) in [(0.0, 0.4, true), (1.4, 0.4, true), (1.6, 0.4, false), (0.0, 0.48, false)] {
            let at = [middle + across * LINE, border + down * LINE];
            let on = if is_on { (Some(Way::Down), kept.focus()) } else { (None, Some(button)) };
            assert_eq!((view.edge(at), view.target(at)), on, "{across} {down}");
        }
        let place = |is: &dyn Fn(&Quad) -> bool| level(&view).ink.iter().rposition(is).unwrap();
        assert!(place(&|quad| sign(quad).is_some()) > place(&|quad| quad.rect[0][1] > border), "over it");
    }

    /// Each press at an edge of one line has it go on by three quarters of what shows, either way.
    #[test]
    fn a_line_goes_on_by_three_quarters() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (layout, mut kept) = typing(view::column().child(field(&seeds).width_units(40.0)));
        let ([from, to], [[start, _], [end, _]]) = (rects(&layout)[1], rects(&layout)[0]);
        let y = (from[1] + to[1]) / 2.0;
        let mut goes = |x: f32| {
            let was = kept.typing.begins.past;
            let view = layout.draw(&mut kept);
            layout.caret_to(&view, &mut kept, [x, y]);
            assert!(caret(&layout.draw(&mut kept)).is_some_and(|at| from[0] < at[0][0] && at[0][0] < end));
            (kept.typing.begins.past - was) / (end - start)
        };
        goes(from[0]);
        let by = [from[0], from[0], to[0] - 1.0, to[0] - 1.0].map(&mut goes);
        assert!(by.iter().zip([-0.75, -0.75, 0.75, 0.75]).all(|(by, is)| (by - is).abs() < 0.01), "{by:?}");
        (0..40).for_each(|_| _ = goes(from[0]));
        assert_eq!(kept.typing.begins.past, 0.0);
    }

    /// The sign that the user looks at is lit, for as long as they do.
    #[test]
    fn a_sign_looked_at_is_lit() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (layout, mut kept) = typing(view::column().child(field(&seeds).multiline()));
        let mut lit = |way| {
            kept.look_past(way);
            let view = layout.draw(&mut kept);
            level(&view).ink.iter().any(|quad| quad.color == Role::Chosen.color())
        };
        assert_eq!([None, Some(Way::Up), Some(Way::Down), None].map(&mut lit), [false, true, false, false]);
    }

    /// In a scroll that it is as wide as, the signs of one line show whole, and both are to press as far out.
    #[test]
    fn a_line_as_wide_as_its_scroll_has_its_signs() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (layout, mut kept) = typing(more_lines(view::scroll().child(field(&seeds)), 40));
        let [from, to] = rects(&layout)[1];
        let y = (from[1] + to[1]) / 2.0;
        layout.caret_to(&layout.draw(&mut kept), &mut kept, [from[0], y]);
        let view = layout.draw(&mut kept);
        // Before them is that of the scroll's pill.
        assert_eq!(signs(&view)[1..], [(2, [from[0], y]), (3, [to[0], y])]);
        let outside = [from[0] - 0.4 * LINE, to[0] + 0.4 * LINE];
        assert_eq!(outside.map(|x| view.edge([x, y])), [Some(Way::Up), Some(Way::Down)]);
    }

    /// A long text, of many lines or of one, that they type in at its end, over another field; whether it glides. And
    /// where a press is at its upper or left edge, and at the other.
    fn long(lines: bool, glides: bool) -> (Layout, Kept, [[f32; 2]; 2]) {
        let seeds: String = (0..30).map(|n| format!("{n} beans and peas by the wall. ")).collect();
        let long = if lines { field(&seeds).multiline() } else { field(&seeds) };
        let (layout, mut kept) = typing(view::column().child(long.width_units(40.0)).child(field("Dill")));
        if glides {
            kept.glides(0.0);
        }
        let [[left, top], [right, bottom]] = rects(&layout)[1];
        let edges =
            if lines { [[99.0, top + 1.0], [99.0, bottom - 1.0]] } else { [[left - 1.0, 30.0], [right + 1.0, 30.0]] };
        (layout, kept, edges)
    }

    /// Whether both are the same glyphs in the same places, but for what rounding leaves.
    fn same(some: &[Quad], others: &[Quad]) -> bool {
        let is = |(a, b): (&Quad, &Quad)| (0..2).all(|n| (a.rect[0][n] - b.rect[0][n]).abs() < 0.1);
        some.len() == others.len() && some.iter().zip(others).all(is)
    }

    fn press(layout: &Layout, kept: &mut Kept, at: [f32; 2]) -> View {
        layout.caret_to(&layout.draw(kept), kept, at);
        layout.draw(kept)
    }

    /// A press at an edge has the text glide on: it sets out from where it was, and is there where it else is at once.
    /// Meanwhile no more of it shows than has room, and what isn't typed in stays.
    #[test]
    fn a_long_text_glides_on() {
        for lines in [true, false] {
            let ((layout, mut kept, edges), (_, mut jumps, _)) = (long(lines, true), long(lines, false));
            assert!(!kept.is_on_way(), "as it opens");
            for at in [edges[0], edges[0], edges[1]] {
                let was = glyphs(&layout.draw(&mut kept), Role::Text);
                let sets_out = press(&layout, &mut kept, at);
                assert_eq!(kept.sets_out(), Some(crate::layout::GLIDES));
                assert!(same(&glyphs(&sets_out, Role::Text), &was));
                let there = press(&layout, &mut jumps, at);
                assert!(!jumps.is_on_way() && glyphs(&there, Role::Text) != was);
                let sight = rects(&layout)[0];
                let mut last = was;
                for left in [0.7, 0.45, 0.1] {
                    kept.glides(left);
                    let view = layout.draw(&mut kept);
                    assert_eq!((view.caret(), signs(&view)), (there.caret(), signs(&there)), "the keys stay");
                    let now = glyphs(&view, Role::Text);
                    let on_text = |quad: &&Quad| quad.rect[0][1] < rects(&layout)[1][1][1];
                    let (text, rest): (Vec<&Quad>, Vec<_>) = now.iter().partition(on_text);
                    assert!(!text.is_empty() && rest.len() == 4 && now != last);
                    let (n, out) = if lines { (1, 0.01) } else { (0, 0.1 * EM) };
                    let is_in = |rect: Rect| sight[0][n] - out <= rect[0][n] && rect[1][n] <= sight[1][n] + out;
                    assert!(text.iter().all(|quad| is_in(quad.rect)));
                    last = now;
                }
                kept.glides(0.0);
                assert_eq!(glyphs(&layout.draw(&mut kept), Role::Text), glyphs(&there, Role::Text));
                assert!(!kept.is_on_way());
            }
        }
    }

    /// Presses at an edge while the text glides go on from where it goes, and so do as much as those that wait.
    #[test]
    fn a_press_on_the_way_counts_from_where_the_text_goes() {
        for lines in [true, false] {
            let ((layout, mut kept, edges), (_, mut jumps, _)) = (long(lines, true), long(lines, false));
            for at in [0, 0, 0, 0, 1, 1, 1, 0].map(|n| edges[n]) {
                let (seen, there) = (layout.draw(&mut kept), press(&layout, &mut jumps, at));
                let on = press(&layout, &mut kept, at);
                let [seen, on] = [seen, on].map(|view| glyphs(&view, Role::Text));
                assert!(same(&seen, &on));
                assert_eq!((kept.typing.caret, there.caret()), (jumps.typing.caret, layout.draw(&mut kept).caret()));
                kept.glides(0.6);
            }
            kept.glides(0.0);
            let [kept, jumps] = [kept, jumps].map(|mut kept| glyphs(&layout.draw(&mut kept), Role::Text));
            assert_eq!(kept, jumps);
        }
    }

    /// One on a word is on what is seen there, and the text glides on from where it is seen.
    #[test]
    fn a_press_on_the_way_is_on_what_is_seen() {
        for lines in [true, false] {
            for spot in [[60.0, 25.0], [200.0, 48.0], [400.0, 90.0]].map(|[x, y]| [x, if lines { y } else { 30.0 }]) {
                let (layout, mut kept, edges) = long(lines, true);
                press(&layout, &mut kept, edges[0]);
                kept.glides(0.4);
                let seen = layout.draw(&mut kept);
                layout.caret_to(&seen, &mut kept, spot);
                kept.glides(1.0);
                let view = layout.draw(&mut kept);
                let is_caret = |quad: &Quad| {
                    let [[left, top], [right, bottom]] = quad.rect;
                    let is_there = (left - spot[0]).abs() < EM && top <= spot[1] && spot[1] <= bottom;
                    quad.color == Role::Focus.color() && near(right - left, 3.0) && is_there
                };
                assert!(level(&view).solid.iter().any(is_caret), "{spot:?}");
                let [seen, view] = [seen, view].map(|view| glyphs(&view, Role::Text));
                assert!(same(&seen, &view));
            }
        }
    }

    /// What is typed or heard on the way has the text there at once.
    #[test]
    fn typing_ends_a_glide() {
        for lines in [true, false] {
            for heard in [true, false] {
                let [glides, jumps] = [true, false].map(|glides| {
                    let (layout, mut kept, edges) = long(lines, glides);
                    let view = press(&layout, &mut kept, edges[0]);
                    if heard {
                        assert!(layout.listen(&view, &mut kept) && kept.hears("dill"));
                    } else {
                        layout.key(&view, &mut kept, Key::Char('x'));
                    }
                    let typed = layout.draw(&mut kept);
                    assert!(!kept.is_on_way());
                    // Nor does it go on as the text is again as it was.
                    layout.key(&typed, &mut kept, Key::Backspace);
                    [typed, layout.draw(&mut kept)].map(|view| glyphs(&view, Role::Text))
                });
                assert_eq!(glides, jumps, "{lines} {heard}");
            }
        }
    }

    /// A field that is left out, as the view is full, has no edge to press either.
    #[test]
    fn a_field_left_out_has_no_edges() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (mut layout, mut kept) = typing(view::column().child(field(&seeds)));
        let [from, to] = rects(&layout)[1];
        let at = [from[0], (from[1] + to[1]) / 2.0];
        // Then it goes on both ways.
        layout.caret_to(&layout.draw(&mut kept), &mut kept, at);
        let mut has_edge = |quads| {
            layout.max_quads = quads;
            let view = layout.draw(&mut kept);
            assert_eq!(view.edge(at).is_some(), view.shows(kept.focus().unwrap()), "{quads}");
            assert_eq!(view.edge(at).is_some(), !signs(&view).is_empty(), "{quads}");
            view.edge(at).is_some()
        };
        assert!(!has_edge(0) && (0..300).any(has_edge));
    }

    /// Where they type with a keyboard, the field stands out of the page, and its signs with it.
    #[test]
    fn a_sign_stands_out_with_its_field() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        let (layout, mut kept) = typing(view::card().body(field(&seeds)).build());
        let view = layout.draw(&mut kept);
        let level = level(&view);
        let sign = level.ink.iter().position(|quad| sign(quad).is_some()).unwrap();
        let field = level.raised.iter().find(|raised| raised.target == kept.focus()).unwrap();
        let with: Vec<_> = level.raised.iter().filter(|raised| raised.ink.contains(&sign)).collect();
        assert_eq!(with.len(), 2, "the card, too");
        assert_eq!((with[0].target, with[0].rect, with[0].height), (field.target, field.rect, field.height));
    }

    /// Where a scroll cuts the field, its signs are clear of the pills of that.
    #[test]
    fn a_sign_is_clear_of_the_pills() {
        let rows = "Beans\n".repeat(200);
        let page = more_lines(view::scroll(), 5).child(field(&rows).multiline().height_units(80.0));
        let (layout, mut kept) = typing(more_lines(page, 5));
        let scroll = layout.items[0].node.unwrap();
        kept.look_past(Some(Way::Up));
        let view = typed(&layout, &mut kept, &[Key::Up; 9]);
        let pill = |way| {
            let on = Target { node: scroll, part: Part::Scroll(way) };
            view.targets().iter().find(|(target, _)| *target == on)?.1
        };
        let [up, down] = [Way::Up, Way::Down].map(|way| pill(way).unwrap());
        let lit: Vec<_> = level(&view).ink.iter().filter(|quad| quad.color == Role::Chosen.color()).collect();
        assert!(!lit.is_empty() && lit.iter().all(|quad| up[1][1] <= quad.rect[0][1] && quad.rect[1][1] <= down[0][1]));
        let [[left, _], [right, under]] = up;
        let on = [under - 1.0, under + 1.0].map(|y| view.edge([(left + right) / 2.0, y]));
        assert_eq!(on, [None, Some(Way::Up)]);
    }

    /// As a text gets shorter than its field it leaves no room empty: it shows as one does that was never longer.
    #[test]
    fn a_text_that_gets_shorter_fills_its_field() {
        let seeds = "Beans and peas by the wall, and dill beside them. ".repeat(9);
        for lines in [false, true] {
            let typing = |text: &str| {
                let field = if lines { field(text).multiline() } else { field(text) };
                typing(view::column().child(field.width_units(40.0)))
            };
            let (layout, mut kept) = typing(&seeds);
            for left in (0..seeds.len()).rev() {
                let view = typed(&layout, &mut kept, &[Key::Backspace]);
                if left % 10 == 0 {
                    let (layout, mut kept) = typing(&seeds[..left]);
                    let never = layout.draw(&mut kept);
                    assert!(glyphs(&view, Role::Text) == glyphs(&never, Role::Text), "{left} of {lines}");
                }
            }
        }
    }

    /// A word that is selected shows so, on its line alone, and may be copied; of a password all is, and none copied.
    /// What was in its place comes back selected as what was said there is undone.
    #[test]
    fn a_word_is_selected() {
        let text = "Beans by the wall\nand dill";
        for (field, word, before) in [
            (field("Beans by the wall and dill"), Some("dill"), "Beans by the wall and "),
            (field(text).multiline(), Some("dill"), "and "),
            (field("né€ sun").password(), None, ""),
        ] {
            let (layout, mut kept) = typing(view::column().child(field));
            layout.mark(&mut kept);
            let view = layout.draw(&mut kept);
            let left = rects(&layout)[0][0][0];
            let chosen: Vec<_> = level(&view).solid.iter().filter(|quad| quad.color == Role::Chosen.color()).collect();
            let [[from, _], [to, _]] = chosen[0].rect;
            assert!(chosen.len() == 1 && near(from, left + crate::measure(before) * EM), "{word:?}");
            assert!(near(to, left + crate::measure(&(before.to_owned() + word.unwrap_or("•••••••"))) * EM), "{word:?}");
            assert_eq!(layout.copied(&kept), word);
        }
        let (layout, mut kept, node) = speaking(view::column().child(field("Sow peas")));
        kept.set_typing(true);
        layout.mark(&mut kept);
        assert_eq!(layout.copied(&kept), Some("peas"));
        kept.parted();
        assert!(kept.hears("beans"));
        assert_eq!(glyphs(&layout.draw(&mut kept), Role::Muted).len(), 5);
        layout.said(&mut kept, "beans");
        assert_eq!((kept.text(node, ""), layout.copied(&kept)), ("Sow beans", None));
        typed(&layout, &mut kept, &[Key::Undo]);
        assert_eq!((kept.text(node, ""), layout.copied(&kept)), ("Sow peas", Some("peas")));
    }

    /// A word that is replaced key by key is back with one Undo, and so is one that was taken out: what is typed or
    /// said next then goes where it was, with the spaces that were around it.
    #[test]
    fn a_word_that_was_replaced_is_undone_at_once() {
        use Key::{Backspace, Char, Delete, Left, Right, Space, Undo};
        let text = "Sow peas now";
        let beds = [Char('b'), Char('e'), Char('d'), Char('s')];
        for (keys, has, undone) in [
            (&beds[..], "Sow beds now", true),
            (&[&beds[..], &[Backspace; 2]].concat(), "Sow be now", true),
            (&[&beds[..], &[Backspace; 4], &beds[..]].concat(), "Sow beds now", true),
            (&[Delete], "Sow now", true),
            (&[&[Delete], &beds[..]].concat(), "Sow beds now", true),
            (&[Delete, Space], "Sow  now", false),
            (&[Delete, Char(',')], "Sow, now", false),
            (&[Delete, Backspace], "So now", false),
            (&[Delete, Left, Right, Char('n')], "Sow n now", true),
            (&[Delete, Left, Char('n')], "Sonw now", false),
            (&[&beds[..], &[Space]].concat(), "Sow beds  now", false),
            (&[&beds[..], &[Left, Char('n')]].concat(), "Sow bedns now", false),
        ] {
            let (layout, mut kept, node) = speaking(view::column().child(field(text)));
            typed(&layout, &mut kept, &[&[Key::End][..], &[Left; 4]].concat());
            layout.mark(&mut kept);
            typed(&layout, &mut kept, keys);
            assert_eq!(kept.text(node, text), has);
            assert_eq!(layout.undoes(&layout.draw(&mut kept), &kept), undone, "{keys:?}");
            typed(&layout, &mut kept, &[Undo]);
            assert_eq!(layout.copied(&kept), undone.then_some("peas"), "{keys:?}");
        }
        let (layout, mut kept, node) = speaking(view::column().child(field(text)));
        typed(&layout, &mut kept, &[&[Key::End][..], &[Left; 4]].concat());
        layout.mark(&mut kept);
        typed(&layout, &mut kept, &[Delete]);
        // No word begins or goes on there for a key to complete, until one is typed.
        assert_eq!(kept.around_caret(&layout), None);
        layout.paste(&layout.draw(&mut kept), &mut kept, || Some("beds".into()));
        assert_eq!(kept.text(node, text), "Sow beds now");
        typed(&layout, &mut kept, &[Undo]);
        assert_eq!((kept.text(node, text), layout.copied(&kept)), (text, Some("peas")));
        typed(&layout, &mut kept, &[Delete]);
        kept.parted();
        // Until a word is heard, none shows there.
        kept.hears("");
        assert_eq!(glyphs(&layout.draw(&mut kept), Role::Text).len(), "Sownow".len());
        assert!(kept.hears("Broad"));
        assert_eq!(glyphs(&layout.draw(&mut kept), Role::Text).len(), "Sownow".len());
        layout.keep_heard(&mut kept);
        assert_eq!(kept.text(node, text), "Sow broad now");
        // The rest of the sentence comes after a key.
        typed(&layout, &mut kept, &[Key::End]);
        layout.said(&mut kept, "Broad beans.");
        assert_eq!(kept.text(node, text), "Sow broad beans now");
        typed(&layout, &mut kept, &[Undo]);
        assert_eq!(kept.text(node, text), text);
        // And so it does if nothing of it was heard before that.
        kept.parted();
        layout.keep_heard(&mut kept);
        layout.said(&mut kept, "Beans.");
        assert_eq!(kept.text(node, text), "Sow beans now");
        // What they go on with goes after it, and what it replaced stays away.
        layout.said(&mut kept, "Today.");
        assert_eq!(kept.text(node, text), "Sow beans Today. now");
        // Nor if they took the word out and said the other before any of it was heard.
        let (layout, mut kept, node) = speaking(view::column().child(field(text)));
        typed(&layout, &mut kept, &[&[Key::End][..], &[Left; 4]].concat());
        layout.mark(&mut kept);
        // Marks alone take no word's place.
        assert!(kept.hears("…"));
        layout.keep_heard(&mut kept);
        assert_eq!((kept.text(node, text), layout.copied(&kept)), (text, Some("peas")));
        kept.parted();
        layout.said(&mut kept, "…");
        assert_eq!((kept.text(node, text), layout.copied(&kept)), (text, Some("peas")));
        typed(&layout, &mut kept, &[Delete]);
        kept.parted();
        typed(&layout, &mut kept, &[Key::End]);
        layout.said(&mut kept, "Beans.");
        assert_eq!(kept.text(node, text), "Sow beans now");
        typed(&layout, &mut kept, &[Undo]);
        assert_eq!(kept.text(node, text), "Sow now");
        // Marks alone don't bring back what was taken out, by whichever way they come.
        for (marks, key) in ["…", ".", "¿?"].into_iter().flat_map(|marks| [false, true].map(|key| (marks, key))) {
            let (layout, mut kept, node) = speaking(view::column().child(field(text)));
            typed(&layout, &mut kept, &[&[Key::End][..], &[Left; 4]].concat());
            layout.mark(&mut kept);
            typed(&layout, &mut kept, &[Delete]);
            kept.parted();
            assert!(kept.hears(marks));
            assert_eq!(glyphs(&layout.draw(&mut kept), Role::Text).len(), "Sownow".len(), "{marks}");
            layout.said(&mut kept, marks);
            assert_eq!(kept.text(node, text), "Sow now", "{marks}");
            // Nor as a key comes before the end of the sentence.
            kept.hears(marks);
            if key {
                typed(&layout, &mut kept, &[Key::End]);
                layout.said(&mut kept, marks);
                assert_eq!(kept.text(node, text), "Sow now", "{marks}");
            } else {
                layout.keep_heard(&mut kept);
                layout.said(&mut kept, "Beans.");
                assert_eq!(kept.text(node, text), "Sow beans now", "{marks}");
                typed(&layout, &mut kept, &[Undo]);
                assert_eq!(kept.text(node, text), "Sow now", "{marks}");
            }
        }
        // A password loses only what was selected.
        let (layout, mut kept) = typing(view::column().child(field("a b c").password()));
        let (node, was) = (kept.focus().unwrap().node, "a b c");
        layout.write(&mut kept, was, &Written { text: was.into(), caret: 3, selected: 1 });
        typed(&layout, &mut kept, &[Delete]);
        assert_eq!(kept.text(node, was), "a  c");
    }

    /// The rest of a sentence said for a word may come after a key: all of it is in the place of that word then, with
    /// its capital and its marks; and what they said in one go with that goes after it.
    #[test]
    fn what_is_said_for_a_word_fits_after_a_key_too() {
        let text = "Sow peas now";
        for heard in ["Broad", ""] {
            let (layout, mut kept, node) = speaking(view::column().child(field(text)));
            typed(&layout, &mut kept, &[&[Key::End][..], &[Key::Left; 4]].concat());
            layout.mark(&mut kept);
            kept.parted();
            assert!(kept.hears(heard));
            typed(&layout, &mut kept, &[Key::End]);
            assert_eq!(kept.text(node, text), if heard.is_empty() { text } else { "Sow broad now" });
            layout.said(&mut kept, "Broad beans.");
            assert_eq!(kept.text(node, text), "Sow broad beans now");
            layout.said(&mut kept, "Today.");
            assert_eq!(kept.text(node, text), "Sow broad beans Today. now");
        }
    }

    /// A word that is selected while the rest of its sentence is still to come stays so, unless that has another there.
    #[test]
    fn a_word_of_a_sentence_still_to_come_stays_selected() {
        for (said, left, copied) in [
            ("sow the peas now", 1, Some("peas")),
            ("Sow the peas now.", 1, Some("peas")),
            ("Sow the bees now.", 1, None),
            ("Now sow the peas", 1, None),
            ("Sow the peas by now", 0, Some("now")),
        ] {
            let (layout, mut kept, _) = speaking(view::column().child(field("")));
            assert!(kept.hears("sow the peas now"));
            typed(&layout, &mut kept, &vec![Key::Left; 4 * left]);
            layout.mark(&mut kept);
            assert!(layout.copied(&kept).is_some());
            layout.said(&mut kept, said);
            assert_eq!(layout.copied(&kept), copied, "{said}");
        }
    }

    /// In the next field the caret is at the end of its text, wherever it was in the one before.
    #[test]
    fn the_caret_starts_at_the_end_of_each_field() {
        let last = view::field("Dill", |_| ());
        let (layout, mut kept) = typing(view::column().child(field("Beans")).child(last));
        typed(&layout, &mut kept, &[Key::Home, Key::Tab]);
        layout.key(&layout.draw(&mut kept), &mut kept, Key::Char('s'));
        assert_eq!(kept.text(kept.focus().unwrap().node, ""), "Dills");
    }

    /// A field typed in is there under a dialog too, and has gone once a button is in its place.
    #[test]
    fn a_field_typed_in_may_go() {
        let dialog = || view::dialog().header(view::text("Clear the bench?")).on_dismiss(()).build();
        let typed_in = document(view::column().child(field("")));
        for (page, gone) in [
            (view::column().child(field("")).child(dialog()), false),
            (view::column().child(dialog()), true),
            (view::column().button("Next", ()), true),
        ] {
            let mut page = document(page);
            page.root.children[0].id = typed_in.root.children[0].id;
            let (page, mut kept) = (laid_out(&page), Kept::default());
            let first = laid_out(&typed_in).draw(&mut kept).targets()[0].0;
            kept.focus_on(Some(first));
            assert!(!page.field_gone(&kept), "none is typed in");
            kept.set_typing(true);
            page.draw(&mut kept);
            assert_eq!(page.field_gone(&kept), gone);
        }
    }

    /// While the user types, the app moves the focus neither by asking for another field nor
    /// by another document with a field in the same place, where what was typed is dropped and
    /// what comes next is for none; and it is told where the focus is instead.
    #[test]
    fn only_the_user_moves_the_focus_while_typing() {
        let form = || {
            let nickname = view::field("", |_| ()).placeholder("Nickname");
            document(view::column().child(field("").password()).child(nickname))
        };
        let nickname = form().root.children[1].id;
        for typing in [true, false] {
            let mut kept = Kept::default();
            let first = laid_out(&form());
            let password = first.draw(&mut kept).targets()[0].0;
            kept.focus_on(Some(password));
            sends(&first, &mut kept, Key::Char('h'), 1);
            kept.set_typing(typing);
            let asking = laid_out(&Document { focus: Some(nickname), revision: 2, ..form() });
            asking.draw(&mut kept);
            let focus = if typing { password } else { whole(nickname) };
            assert_eq!(kept.focus(), Some(focus));
            assert_eq!(kept.report(), typing.then_some(UiEvent::Focus { node: Some(password.node) }));
        }
        let (layout, mut kept) = typing(view::column().child(field("").password()));
        typed(&layout, &mut kept, &"hunter".chars().map(Key::Char).collect::<Vec<_>>());
        let other = Document { document: 2, ..document(view::column().child(field(""))) };
        kept.settle(&stored(&other, 1, 0));
        let view = typed(&laid_out(&other), &mut kept, &[Key::Char('2')]);
        assert!(glyphs(&view, Role::Text).is_empty() && kept.typing());
        assert_eq!((kept.focus(), kept.report()), (None, None));
    }

    /// Where a field is typed in, by a select of it or by a key once it was scrolled away, it
    /// shows clear of the pills of its scroll. PageDown scrolls, and ends no typing;
    /// but Enter then submits nothing, as the field does not show.
    #[test]
    fn a_field_typed_in_shows_clear_of_the_pills() {
        let page = more_lines(view::scroll(), 15).child(field(""));
        let (layout, mut kept, view) = shown(more_lines(page, 40));
        let (target, _) = view.targets()[0];
        let scroll = layout.items[0].node.unwrap();
        // Whether the field shows whole, between the pills above and below it.
        let clear = |view: &View| {
            let at = |target| view.targets().iter().find(|&&(at, _)| at == target).and_then(|&(_, shown)| shown);
            let [up, down] = [Way::Up, Way::Down].map(|way| at(Target { node: scroll, part: Part::Scroll(way) }));
            let [[_, top], [_, bottom]] = at(target)?;
            assert!(up?[1][1] <= top && bottom <= down?[0][1]);
            Some(near(bottom - top, ROW))
        };
        let mut covered = layout.draw(&mut kept);
        while !covered.shows(target) {
            covered = typed(&layout, &mut kept, &[Key::Down]);
        }
        assert_eq!(clear(&covered), Some(false));
        kept.look_at(Some(target));
        assert_eq!(clear(&redrawn(&layout, Some(target), &mut kept)), Some(false), "only looked at");
        assert_eq!(clear(&typed(&layout, &mut kept, &[Key::Select])), Some(true));
        let away = typed(&layout, &mut kept, &[Key::PageDown; 3]);
        assert!(!away.shows(target) && kept.typing());
        let back = typed(&layout, &mut kept, &[Key::Char('x')]);
        assert!(clear(&back) == Some(true) && caret(&back).is_some());
        assert_eq!(kept.report(), Some(UiEvent::Input { node: target.node, value: "x".into() }));
        [Key::PageDown; 3].into_iter().for_each(|key| drop(sends(&layout, &mut kept, key, 1)));
        assert_eq!((sends(&layout, &mut kept, Key::Enter, 1), kept.typing()), (None, false), "out of sight");
    }

    /// The parts of a number take it one down or up from what was typed, with its decimals, and so do ↓
    /// and ↑ once the user types there, and not before; what is no number stays. The app is sent the text.
    #[test]
    fn a_number_goes_up_and_down() {
        for (text, up, down) in [
            ("4", "5", "3"),
            ("", "1", "-1"),
            ("-1", "0", "-2"),
            ("0.50", "1.50", "-0.50"),
            ("99999999999999", "100000000000000", "99999999999998"),
            ("a few", "a few", "a few"),
            ("inf", "inf", "inf"),
            ("1e9", "1e9", "1e9"),
            ("1,000", "1,000", "1,000"),
        ] {
            for (part, key, after) in [(Part::More, Key::Up, up), (Part::Less, Key::Down, down)] {
                let new = || Used::new(move || view::column().child(view::field(text, |text| text).number()));
                let mut app = new();
                let field = app.view().targets()[0].0;
                let sent = Some(after.to_string()).filter(|after| after != text);
                assert_eq!(app.select(Some(Target { part, ..field })), sent, "{text:?}");
                assert!(app.kept.focus() == Some(Target { part, ..field }) && !app.kept.typing());
                let mut app = new();
                app.kept.focus_on(Some(field));
                assert_eq!(app.key(key), None);
                assert_eq!(app.select(Some(field)), None);
                assert_eq!(app.key(key), sent, "{text:?}");
                assert!(app.kept.focus() == Some(field) && app.kept.typing());
            }
        }
    }

    /// The × of a search clears it, and is faint while there is nothing to clear; but it stays a target. The user types
    /// on if they did. Undo brings back what was there, with the caret where it was, also if they come to the field
    /// later.
    #[test]
    fn a_search_is_cleared() {
        let mut app = Used::new(|| view::column().child(view::search("Peas", |text| text)));
        let cross = |app: &mut Used<String>| {
            let ink = level(&app.view()).ink.clone();
            ink.iter().find(|quad| quad.uv == Icon::Cross.uv()).unwrap().color
        };
        let field = app.view().targets()[0].0;
        let clear = Target { part: Part::Clear, ..field };
        assert_eq!(cross(&mut app), Role::Text.color());
        app.kept.focus_on(Some(field));
        assert_eq!(app.key(Key::Char('s')), Some("Peass".into()));
        app.key(Key::Left);
        assert_eq!(app.select(Some(clear)), Some(String::new()));
        assert!(app.kept.focus() == Some(field) && app.kept.typing());
        assert_eq!(cross(&mut app), Role::Faint.color());
        assert_eq!(app.select(Some(clear)), None);
        assert_eq!(app.key(Key::Undo), Some("Peass".into()));
        assert_eq!(app.key(Key::Char('!')), Some("Peas!s".into()));
        app.key(Key::Escape);
        assert_eq!(app.select(Some(clear)), Some(String::new()));
        assert!(app.kept.focus() == Some(clear) && !app.kept.typing());
        assert_eq!(app.select(Some(field)), None);
        assert_eq!(app.key(Key::Undo), Some("Peas!s".into()));
    }

    /// Undo brings what was cleared back in no other field, which may be as empty.
    #[test]
    fn what_was_cleared_is_back_in_its_field_only() {
        for typing in [false, true] {
            let search = |text| view::search(text, |_| ());
            let (layout, mut kept, view) = shown(view::column().child(search("Peas")).child(search("")));
            let of = |part| view.targets().iter().map(|(on, _)| *on).filter(|on| on.part == part).collect::<Vec<_>>();
            let (fields, clears) = (of(Part::Whole), of(Part::Clear));
            if typing {
                layout.select(&view, &mut kept, Some(fields[0]));
            }
            layout.select(&view, &mut kept, Some(clears[0]));
            assert!(kept.text(fields[0].node, "Peas").is_empty());
            layout.select(&view, &mut kept, Some(fields[1]));
            assert!(!layout.undoes(&view, &kept), "{typing}");
        }
    }

    /// Tab goes to the field, and the app's word that it has the focus too; one that is disabled has no
    /// other target either.
    #[test]
    fn the_parts_of_a_field_come_after_it() {
        for kind in ["number", "search"] {
            let page = |disabled: bool| {
                let field = field("4").disabled(disabled);
                let mut root = s4_rui::View::new(view::column().child(field)).into_protocol();
                root.children[0].props.insert("type".into(), Value::Text(kind.into()));
                assert_document_readable(&committed(root.clone()));
                laid_out(&committed(root))
            };
            let (layout, mut kept) = (page(false), Kept::default());
            typed(&layout, &mut kept, &[Key::Tab]);
            assert_eq!(kept.focus().unwrap().part, Part::Whole);
            // Nor is it any higher for them.
            let [[_, top], [_, bottom]] = layout.draw(&mut kept).targets()[0].1.unwrap();
            assert!(near(bottom - top, ROW), "{kind}");
            assert!(drawn(&page(true), None).targets().is_empty());
        }
    }

    /// Its surface is the panel's own, with a border: danger's while its form says that it is
    /// invalid; and a quiet one with none while it is disabled, its placeholder quiet too.
    #[test]
    fn a_field_looks_as_it_is() {
        let looks = |field: Node<()>| -> Vec<Color> { fills(&drawn(&laid_out(&document(field)), None)) };
        let form = |invalid| view::form_field(field("Ada")).invalid(invalid).build();
        for (field, roles) in [
            (form(false), &[Role::Panel, Role::Border, Role::Panel][..]),
            (form(true), &[Role::Panel, Role::Danger, Role::Panel]),
            (view::field("Ada", |_| ()).disabled(true).into(), &[Role::Panel, Role::Surface]),
        ] {
            assert_eq!(looks(field), roles.iter().map(|role| role.color()).collect::<Vec<_>>());
        }
        let disabled = view::field("", |_| ()).placeholder("Name").disabled(true);
        let view = drawn(&laid_out(&document(view::column().child(disabled))), None);
        assert_eq!((glyphs(&view, Role::Faint).len(), glyphs(&view, Role::Muted).len()), (4, 0));
    }

    #[test]
    fn a_field_can_be_read() {
        let named = |value: &str| view::field(value, |_| ()).placeholder("Name");
        assert_readable(view::column().child(named("")).child(named("Ada")).child(named("Ada").disabled(true)));
        assert_readable(view::column().child(named("").disabled(true)));
        assert_readable(view::card().body(named("")).build());
        assert_readable(view::column().child(field("Ada\nMoss").multiline()));
    }
}
