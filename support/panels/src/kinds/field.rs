//! `s4.field`: a line to type in, as dark as the panel within its border, where a button is
//! raised and rounder; its text at its start, or a quieter placeholder while it has none. The
//! app is sent the whole text as an input when it changes, and Enter as an activation. A
//! password shows a dot for each character; a number and a search are as any text. One of
//! many lines, a textarea, is not typed in yet.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Part, Role,
    layout::{At, Field, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
    typing::MAX_TYPED,
};

/// How far in its box its text is, in `ch`.
const INSET: f32 = 1.5;

impl Tree {
    pub(super) fn field(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        if node.text("type") == Some("textarea") {
            return self.other(node, at);
        }
        let Metrics { ch, line, em, .. } = self.metrics;
        let disabled = node.flag("disabled") == Some(true);
        let surface = Surface {
            fill: Some(if disabled { Role::Surface } else { Role::Panel }),
            border: (!disabled).then_some(if at.invalid { Role::Danger } else { Role::Border }),
            radius: ROW_RADIUS * line,
        };
        let text = node.text("value").unwrap_or_default();
        let [value, placeholder] = [text, node.text("placeholder").unwrap_or_default()].map(|text| self.bounded(text));
        // One cut, or too long, is not typed in: the app would be sent it without its end.
        let takes_keys = !disabled && value == text && text.len() <= MAX_TYPED;
        let mut style = self.control(node.layout, at);
        let inset = LengthPercentage::length(INSET * ch);
        (style.padding.left, style.padding.right) = (inset, inset);
        let row = Item {
            press: takes_keys.then_some(Press::new(node.id, Part::Whole, Does::Activate)),
            ..Item::new(Some(node.id), What::Box(surface))
        };
        let inside = self.add(row, style, at)?;
        let mut style = Style { flex_grow: 1.0, flex_basis: Dimension::length(WIDE * ch), ..Style::default() };
        style.size.height = Dimension::length(line);
        let secret = node.text("type") == Some("password");
        let field = What::Field(Field { value, placeholder, size: em, role: shown_as(node, Role::Text), secret });
        self.add(Item::new(Some(node.id), field), style, inside).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Document, UiEvent, Value};
    use s4_rui::{Id, Node, extension, view};

    use super::*;
    use crate::{Color, Kept, Key, Layout, Quad, Rect, Target, View, Way, view::testing::*};

    /// A field of the type `kind`, with no placeholder.
    fn field(kind: &str, value: &str) -> Node<()> {
        let field = extension::node(Id::root("field"), "s4.field", 1).unwrap();
        field.prop("type", Value::Text(kind.into())).prop("value", Value::Text(value.into())).into()
    }

    /// `root` with the first field in it selected, for the user to type in: its layout, and
    /// what is kept of it.
    fn typing(root: impl Into<Node<()>>) -> (Layout, Kept) {
        let (layout, mut kept, view) = shown(root);
        kept.focus_on(Some(view.targets()[0].0));
        typed(&layout, &mut kept, &[Key::Select]);
        (layout, kept)
    }

    /// The glyphs of `view` in `role`'s colour, corners apart, and its caret, if it shows.
    fn glyphs(view: &View, role: Role) -> Vec<Quad> {
        level(view).ink.iter().filter(|quad| quad.color == role.color() && !is_corner(quad)).copied().collect()
    }

    fn caret(view: &View) -> Option<Rect> {
        let caret = |quad: &&Quad| quad.color == Role::Focus.color() && near(quad.rect[1][1] - quad.rect[0][1], LINE);
        let carets: Vec<_> = level(view).solid.iter().filter(caret).map(|quad| quad.rect).collect();
        assert!(carets.len() <= 1);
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
    /// it; one not typed in shows its start, cut.
    #[test]
    fn a_long_text_follows_the_caret() {
        let text = "a long list of seeds to sow before the last frost is over, and after it";
        let (layout, mut kept) = typing(view::column().child(field("text", text)));
        let [[left, _], [right, _]] = rects(&layout)[1];
        let mut last = f32::MAX;
        for key in [Key::End].into_iter().chain([Key::Left; 80]) {
            let view = typed(&layout, &mut kept, &[key]);
            let [[from, _], [to, _]] = caret(&view).unwrap();
            assert!(left < from && to < right && from <= last, "{from} {to}");
            assert!(glyphs(&view, Role::Text).iter().all(|quad| left < quad.rect[0][0] && quad.rect[1][0] < right));
            last = from;
        }
        assert!(last < rects(&layout)[0][0][0], "before the first character");
        let resting = glyphs(&drawn(&layout, None), Role::Text);
        let cut = crate::quads("…", EM, [0.0; 2], Role::Text.color()).next().unwrap();
        assert_eq!(resting.last().unwrap().uv, cut.uv);
        assert_eq!(resting[0], glyphs(&layout.draw(&mut kept), Role::Text)[0]);
    }

    /// A password is a dot for each character, whether the app has it or not, and whether it
    /// can be typed in.
    #[test]
    fn a_password_shows_only_dots() {
        let (layout, mut kept) = typing(view::column().child(field("password", "né€")));
        let view = typed(&layout, &mut kept, &[Key::Left, Key::Char('x')]);
        let dots = glyphs(&view, Role::Text);
        let dot = crate::quads("•", EM, [0.0; 2], Role::Text.color()).next().unwrap();
        assert!(dots.len() == 4 && dots.iter().all(|quad| quad.uv[1] == dot.uv[1]), "{dots:?}");
        let node = kept.focus().unwrap().node;
        assert_eq!(kept.report(), Some(UiEvent::Input { node, value: "néx€".into() }));
        let long = "p".repeat(MAX_TYPED + 1);
        let mut disabled = s4_rui::View::new(field("password", "né€")).into_protocol();
        disabled.props.insert("disabled".into(), Value::Bool(true));
        for (document, role) in [(document(field("password", &long)), Role::Text), (committed(disabled), Role::Faint)] {
            let shown = glyphs(&drawn(&laid_out(&document), None), role);
            let cut = crate::quads("…", EM, [0.0; 2], role.color()).next().unwrap();
            assert!(shown.len() > 2 && shown.iter().all(|quad| quad.uv[1] == dot.uv[1] || quad.uv == cut.uv));
        }
    }

    /// One disabled, or with a text too long to be sent back whole, is not typed in.
    #[test]
    fn a_field_is_typed_in_only_whole() {
        let targets =
            |field| Layout::new(&document(view::column().child(field)), SHELL).presses(&Kept::default()).len();
        assert_eq!(targets(view::field("on", |_| ()).disabled(true).into()), 0);
        assert_eq!([0, 1].map(|more| targets(field("text", &"x".repeat(MAX_TYPED + more)))), [1, 0]);
        assert_eq!(targets(field("textarea", "")), 0);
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

    /// Keys that edit a field that has gone are for none: they neither press nor leave what has
    /// the focus then, nor end typing, but for Enter.
    #[test]
    fn a_key_for_a_field_that_has_gone_presses_nothing() {
        let (_, mut kept) = typing(view::column().child(field("text", "")));
        let (buttons, _, view) = shown(view::column().button("Next", ()).button("Last", ()));
        kept.focus_on(Some(view.targets()[0].0));
        let focus = kept.focus();
        let edits = [Key::Space, Key::Char('x'), Key::Backspace, Key::Left, Key::Right, Key::Home, Key::End];
        for (key, typing) in edits.map(|key| (key, true)).into_iter().chain([(Key::Enter, false)]) {
            assert_eq!((buttons.key(&view, &mut kept, key), kept.typing(), kept.focus()), (None, typing, focus));
        }
        assert!(buttons.key(&view, &mut kept, Key::Enter).is_some());
    }

    /// While the user types, the app moves the focus neither by asking for another field nor
    /// by another document with a field in the same place, where what was typed is dropped and
    /// what comes next is for none; and it is told where the focus is instead.
    #[test]
    fn only_the_user_moves_the_focus_while_typing() {
        let form = |kind| {
            let nickname = view::field("", |_| ()).placeholder("Nickname");
            document(view::column().child(field(kind, "")).child(nickname))
        };
        let nickname = form("password").root.children[1].id;
        for typing in [true, false] {
            let mut kept = Kept::default();
            let first = laid_out(&form("password"));
            let password = first.draw(&mut kept).targets()[0].0;
            kept.focus_on(Some(password));
            sends(&first, &mut kept, Key::Char('h'), 1);
            kept.set_typing(typing);
            let asking = laid_out(&Document { focus: Some(nickname), revision: 2, ..form("password") });
            asking.draw(&mut kept);
            let focus = if typing { password } else { whole(nickname) };
            assert_eq!(kept.focus(), Some(focus));
            assert_eq!(kept.report(), typing.then_some(UiEvent::Focus { node: Some(password.node) }));
        }
        let (layout, mut kept) = typing(view::column().child(field("password", "")));
        typed(&layout, &mut kept, &"hunter".chars().map(Key::Char).collect::<Vec<_>>());
        let other = Document { document: 2, ..document(view::column().child(field("text", ""))) };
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
        let page = more_lines(view::scroll(), 14).child(field("text", ""));
        let (layout, mut kept, view) = shown(more_lines(page, 40));
        let (target, _) = view.targets()[0];
        let scroll = layout.items[0].node.unwrap();
        // How far the field shows from the pills above and below it.
        let clear = |view: &View| {
            let at = |target| view.targets().iter().find(|&&(at, _)| at == target).and_then(|&(_, shown)| shown);
            let [up, down] = [Way::Up, Way::Down].map(|way| at(Target { node: scroll, part: Part::Scroll(way) }));
            let [[_, top], [_, bottom]] = at(target)?;
            Some((top - up?[1][1]).min(down?[0][1] - bottom))
        };
        let mut covered = layout.draw(&mut kept);
        while !covered.shows(target) {
            covered = typed(&layout, &mut kept, &[Key::Down]);
        }
        assert!(clear(&covered).unwrap() < 0.0);
        kept.look_at(Some(target));
        assert!(clear(&redrawn(&layout, Some(target), &mut kept)).unwrap() < 0.0, "only looked at");
        assert!(clear(&typed(&layout, &mut kept, &[Key::Select])).unwrap() > 0.0);
        let away = typed(&layout, &mut kept, &[Key::PageDown; 3]);
        assert!(!away.shows(target) && kept.typing());
        let back = typed(&layout, &mut kept, &[Key::Char('x')]);
        assert!(clear(&back).unwrap() > 0.0 && caret(&back).is_some());
        assert_eq!(kept.report(), Some(UiEvent::Input { node: target.node, value: "x".into() }));
        [Key::PageDown; 3].into_iter().for_each(|key| drop(sends(&layout, &mut kept, key, 1)));
        assert_eq!((sends(&layout, &mut kept, Key::Enter, 1), kept.typing()), (None, false), "out of sight");
    }

    /// Its surface is the panel's own, with a border: danger's while its form says that it is
    /// invalid; and a quiet one with none while it is disabled, its placeholder quiet too.
    #[test]
    fn a_field_looks_as_it_is() {
        let looks = |field: Node<()>| -> Vec<Color> { fills(&drawn(&laid_out(&document(field)), None)) };
        let form = |invalid| view::form_field(field("text", "Ada")).invalid(invalid).build();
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
    }
}
