//! The line of a splitter in the user's hand: a press on its grip takes it, and the next press, wherever it
//! is, sets it. Meanwhile the line alone goes, over a page that stays as it is, by the splitter's steps: with
//! the look if a select took it, until an arrow moves it, and else by the arrows. The app is told, and the
//! page laid out again, once it is set. It goes back to where it was if the focus leaves its grip, as by Tab
//! or for a dialog that comes, or if another document comes or one without it ([`Kept::go_on`]).

use s4_protocol::{Identifier, NodeId, UiEvent, Value};

use crate::{
    Kept, Key, Part, Target,
    layout::{Item, Layout, What},
    press::{Does, Step},
};

/// A line in hand.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Held {
    /// The splitter it is of.
    pub node: NodeId,
    /// The share of the splitter's first side as it was taken, and where the look on the panel was, once
    /// that is known.
    had: f64,
    from: Option<[f32; 2]>,
    /// The share with the line where it is now.
    pub share: f64,
}

impl Layout {
    /// Takes the line of the splitter `node`.
    pub(crate) fn take_line(&self, kept: &mut Kept, node: NodeId) {
        if let Some(had) = self.share(node, kept) {
            (kept.held, kept.redraw) = (Some(Held { node, had, from: None, share: had }), true);
        }
    }

    /// Has the line in hand, if a select took one, go as far as the look did since, which is `at` this point
    /// of the panel now.
    pub fn line_follows(&self, kept: &mut Kept, at: [f32; 2]) {
        let Some(held) = kept.held.as_mut().filter(|_| !kept.by_keys) else { return };
        let line = self.items.iter().find(|item| item.is_line_of(held.node));
        let (Some(step), Some((down, room))) = (self.steps(held.node), line.and_then(|line| self.sides(line))) else {
            return;
        };
        let along = |[x, y]: [f32; 2]| if down { y } else { x };
        let moved = f64::from((along(at) - along(*held.from.get_or_insert(at))) / room.max(1.0));
        // One between two stops stays there until the look has gone far enough for the next.
        let share = if moved.abs() < step.every / 2.0 { held.had } else { step.nearest(held.had + moved) };
        kept.redraw |= share != held.share;
        held.share = share;
    }

    /// Does what `key` asks of the line in hand, if any: whether it is for that. All are but Tab, which puts
    /// it back.
    pub(crate) fn moves_line(&self, kept: &mut Kept, key: Key) -> bool {
        let Some(held) = kept.held else { return false };
        match key {
            Key::Enter | Key::Space | Key::Select => self.set_line(kept, held),
            Key::Left | Key::Up | Key::Right | Key::Down => {
                let to =
                    self.steps(held.node).map(|step| step.after(held.share, matches!(key, Key::Right | Key::Down)));
                kept.held = Some(Held { share: to.unwrap_or(held.share), ..held });
                (kept.by_keys, kept.redraw) = (true, true);
            }
            Key::Tab | Key::BackTab => {
                kept.put_back();
                return false;
            }
            Key::Escape => kept.put_back(),
            _ => {}
        }
        true
    }

    /// Leaves the line that was `held` where it is, and gives the app its share if that is another.
    fn set_line(&self, kept: &mut Kept, Held { node, share, .. }: Held) {
        kept.put_back();
        let Some(step) = self.steps(node) else { return };
        let share = step.within(share);
        if self.share(node, kept) != Some(share)
            && let (Ok(value), Ok(name)) = (Value::float(share), Identifier::new(step.by))
        {
            kept.give(UiEvent::Action { node, name, value }, self.version);
        }
    }

    /// The steps that the line of the splitter `node` goes by, if it has one here.
    pub(crate) fn steps(&self, node: NodeId) -> Option<&Step> {
        match &self.press(Target { node, part: Part::Whole })?.does {
            Does::Hold(step) => Some(step),
            _ => None,
        }
    }

    /// The share of its first side, within bounds, as `kept` has it, but for a line in hand.
    fn share(&self, node: NodeId, kept: &Kept) -> Option<f64> {
        Some(self.steps(node)?.within(self.value(node, kept)?))
    }

    /// The splitters whose line is not where it is laid out, each with how much more of the room its first
    /// side is to have: the one in hand, and one set until the page is laid out so.
    pub(crate) fn moved_lines(&self, kept: &Kept) -> Vec<(NodeId, f32)> {
        let mut shares = kept.shares();
        shares.extend(kept.held.map(|held| (held.node, held.share)));
        let moved = shares.into_iter().filter_map(|(node, share)| {
            let (_, _, laid_out) = self.shares.iter().find(|(splitter, ..)| *splitter == node)?;
            let step = self.steps(node)?;
            Some((node, (step.within(share) - step.within(*laid_out)) as f32))
        });
        moved.filter(|&(node, by)| by != 0.0 || kept.holds_line_of(node)).collect()
    }

    /// Whether the sides that `line` is between are one above the other, and how many pixels they share.
    pub(crate) fn sides(&self, line: &Item) -> Option<(bool, f32)> {
        let inside = self.items.get(line.parent?..self.items.get(line.parent?)?.end)?;
        let mut sides = inside.iter().filter(|item| item.parent == line.parent && item.what == What::Clip);
        let [[[left, top], [right, bottom]], [[next, over], [end, under]]] = [sides.next()?.rect, sides.next()?.rect];
        let down = next <= left;
        Some((down, if down { bottom - top + under - over } else { right - left + end - next }))
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::Document;
    use s4_rui::{Node, view};

    use super::*;
    use crate::{Rect, Role, View, view::testing::*};

    /// A button, the splitter of two more, one beside the other or above it, and another.
    fn page(ratio: f64, down: bool) -> Node<()> {
        telling(ratio, down, |_| ())
    }

    /// The same, which tells the app so of a ratio, and of a button as of 0.
    fn telling<M: Clone + 'static>(ratio: f64, down: bool, tells: fn(f64) -> M) -> Node<M> {
        let button = |name| view::button(name, tells(0.0)).build();
        let splitter = view::splitter(button("Beans"), button("Leek"), ratio, 0.1, tells);
        let splitter = if down { splitter.vertical().build() } else { splitter.build() };
        view::column().child(button("Beds")).child(splitter.height_units(20.0)).child(button("Notes")).into()
    }

    /// The node of the splitter in that.
    fn splitter(page: &Document) -> NodeId {
        page.root.children[1].id
    }

    /// Where the grip of the splitter `node` shows, and the middle of that.
    fn grip(view: &View, node: NodeId) -> (Rect, [f32; 2]) {
        let shown = view.targets().iter().find(|(target, _)| *target == whole(node)).unwrap().1.unwrap();
        (shown, [0, 1].map(|axis| (shown[0][axis] + shown[1][axis]) / 2.0))
    }

    /// With the keys alone: Tab goes to the grip, Enter takes the line, the arrows move it by a step, and no
    /// further than the least share of either side, and Enter sets it. The app is told only then, once, and
    /// not at all if the line is where it was.
    #[test]
    fn the_keys_take_the_line_move_it_and_set_it() {
        for down in [false, true] {
            let mut app = Used::new(|| telling(0.5, down, |ratio| ratio));
            assert!([Key::Tab; 3].into_iter().all(|key| app.key(key).is_none()));
            let node = app.kept.focus().unwrap().node;
            let mut from = grip(&app.view(), node).1[usize::from(down)];
            for (keys, share) in [
                (&[Key::Right, Key::Down, Key::Right, Key::Left][..], Some(0.6)),
                (&[Key::Up], Some(0.55)),
                (&[Key::Up, Key::Right], None),
                (&[Key::Char('b'), Key::PageDown, Key::Home], None),
                (&[Key::Right; 30], Some(0.9)),
                (&[Key::Left; 30], Some(0.1)),
                (&[Key::Left], None),
            ] {
                assert_eq!(app.key(Key::Enter), None);
                assert!(app.kept.holds_line());
                for &key in keys {
                    assert_eq!(app.key(key), None);
                }
                let at = grip(&app.view(), node).1[usize::from(down)];
                assert_eq!(at != from, share.is_some(), "{keys:?}");
                let told = app.key(Key::Enter);
                assert_eq!(told.map(|told| (told * 1e6).round() / 1e6), share, "{keys:?}");
                assert!(!app.kept.holds_line());
                assert_eq!(grip(&app.view(), node).1[usize::from(down)], at, "it stays where it was set");
                from = at;
            }
        }
    }

    /// A line that a select took goes as far as the look, by the splitter's steps, and no further than the
    /// least share of either side; nothing else moves, and the app is told nothing. It is drawn as in hand,
    /// where it then is laid out. One that a key took or moved goes by no look.
    #[test]
    fn the_line_goes_with_the_look() {
        for (down, axis) in [(false, 0), (true, 1)] {
            let document = document(page(0.5, down));
            let (layout, node, mut kept) = (laid_out(&document), splitter(&document), Kept::default());
            let was = layout.draw(&mut kept);
            let line = layout.items.iter().find(|item| item.is_line_of(node)).unwrap();
            let (_, room) = layout.sides(line).unwrap();
            assert_eq!(layout.select(&was, &mut kept, Some(whole(node))), None);
            let from = [600.0, 300.0];
            for (moved, share) in
                [(0.0, 0.5), (0.02, 0.5), (0.13, 0.65), (-0.13, 0.35), (2.0, 0.9), (-2.0, 0.1), (0.05, 0.55)]
            {
                let mut at = from;
                at[axis] += moved * room;
                layout.line_follows(&mut kept, at);
                let view = layout.draw(&mut kept);
                let [now, before] = [&view, &was].map(|view| grip(view, node).1[axis]);
                assert!((now - before - (share - 0.5) * room).abs() < 0.1, "{moved}: {now} {before}");
                let [others, before] = [&view, &was].map(|view| {
                    let others = view.targets().iter().filter(|(target, _)| *target != whole(node));
                    others.copied().collect::<Vec<_>>()
                });
                assert_eq!(others, before);
                assert!(discs(&view, Role::Accent) > discs(&was, Role::Accent));
                assert!(!layout.is_stale(&kept));
                assert!(!matches!(kept.report(), Some(UiEvent::Action { .. })));
            }
            kept.rest_on(was.targets()[0].0);
            assert!(kept.holds_line(), "a look that rests moves no focus");
            let held = grip(&layout.draw(&mut kept), node).1;
            layout.select(&was, &mut kept, None);
            let set = layout.draw(&mut kept);
            assert_eq!((grip(&set, node).1, discs(&set, Role::Accent)), (held, discs(&was, Role::Accent)));
            let again = Layout::kept(&document, VIEWPORT, &kept);
            let laid_out = grip(&again.draw(&mut kept), node).1;
            assert!((laid_out[axis] - held[axis]).abs() < 1.0, "{laid_out:?} {held:?}");

            again.select(&was, &mut kept, Some(whole(node)));
            again.line_follows(&mut kept, from);
            typed(&again, &mut kept, &[Key::Left]);
            again.line_follows(&mut kept, [0.0; 2]);
            assert!((kept.held.unwrap().share - 0.5).abs() < 1e-6);
        }
    }

    /// The press that sets the line presses nothing: neither what lies under it, nor by a key.
    #[test]
    fn the_press_that_sets_it_presses_nothing_else() {
        for by_key in [false, true] {
            let mut app = Used::new(|| telling(0.5, false, |ratio| ratio));
            let view = app.view();
            app.layout.select(&view, &mut app.kept, Some(view.targets()[2].0));
            app.kept.release();
            assert!(app.kept.holds_line());
            app.key(Key::Right);
            let view = app.view();
            let told = if by_key {
                app.layout.key(&view, &mut app.kept, Key::Space)
            } else {
                app.layout.select(&view, &mut app.kept, Some(view.targets()[0].0))
            };
            assert_eq!((told, app.kept.pressed(), app.kept.holds_line()), (None, None, false));
            assert_eq!(app.kept.shares().len(), 1);
        }
    }

    /// Escape, Tab, and what takes the focus from the grip put the line back: a dialog, another document, or
    /// one that has no splitter there, though what has its place has the focus. A document with the splitter
    /// leaves it in hand, where it is. The app is told nothing.
    #[test]
    fn a_line_in_hand_goes_back() {
        let plain = document(page(0.5, false));
        let node = splitter(&plain);
        let taken = || {
            let (layout, mut kept) = (laid_out(&plain), Kept::default());
            kept.focus_on(Some(whole(node)));
            typed(&layout, &mut kept, &[Key::Enter, Key::Right, Key::Right]);
            assert!(kept.holds_line());
            (layout, kept)
        };
        let was = grip(&laid_out(&plain).draw(&mut Kept::default()), node).1;
        for (key, focus) in [(Key::Escape, 1), (Key::Tab, 3), (Key::BackTab, 0)] {
            let (layout, mut kept) = taken();
            let view = typed(&layout, &mut kept, &[key]);
            assert!(!kept.holds_line() && kept.shares().is_empty(), "{key:?}");
            let at = kept.focus().unwrap();
            assert_eq!(at == whole(node), focus == 1, "{key:?}");
            assert_eq!(grip(&view, node).1, was);
        }

        let dialog = || view::dialog().header(view::text("Frost tonight")).on_dismiss(()).build();
        let column = || view::column().button("Beds", ());
        let next = |root: Node<()>| Document { revision: 2, ..document(root) };
        let other = document(page(0.5, false));
        for (next, stays) in [
            (next(page(0.5, false)), true),
            (next(page(0.7, false)), true),
            (next(column().child(view::button("Seeds", ()).build()).into()), false),
            (next(column().into()), false),
            (next(view::column().child(page(0.5, false)).child(dialog()).into()), false),
            (Document { document: other.document + 1, ..other }, false),
        ] {
            let (layout, mut kept) = taken();
            let at = grip(&layout.draw(&mut kept), node).1;
            let layout = laid_out(&next);
            let view = layout.draw(&mut kept);
            assert_eq!(kept.holds_line(), stays, "{next:?}");
            assert!(kept.shares().is_empty());
            if stays {
                let now = grip(&view, node).1;
                assert!((now[0] - at[0]).abs() < 0.1, "{now:?} {at:?}");
            }
        }
    }

    /// If the app raises the least share while the line is in hand beyond it, the line goes to that, and is
    /// set there.
    #[test]
    fn a_line_in_hand_keeps_to_a_new_least_share() {
        let (first, mut kept) = (document(page(0.5, false)), Kept::default());
        let node = splitter(&first);
        kept.focus_on(Some(whole(node)));
        typed(&laid_out(&first), &mut kept, &[Key::Enter]);
        typed(&laid_out(&first), &mut kept, &[Key::Left; 30]);
        let button = |name| view::button(name, ()).build();
        let raised = view::splitter(button("Beans"), button("Leek"), 0.5, 0.3, |_| ()).build();
        let raised = view::column().child(button("Beds")).child(raised.height_units(20.0)).child(button("Notes"));
        let layout = laid_out(&Document { revision: 2, ..document(raised) });
        let held = layout.draw(&mut kept);
        assert!(kept.holds_line());
        let set = typed(&layout, &mut kept, &[Key::Enter]);
        assert_eq!(grip(&set, node), grip(&held, node));
        assert_eq!(kept.shares(), [(node, 0.3)].into());
    }

    /// The line of a splitter in a scroll, on a card, is taken where it shows, and its grip stands out of the
    /// card as before. Nothing that is raised is in part in another.
    #[test]
    fn a_line_in_a_scroll_is_taken_where_it_shows() {
        let card = view::card().body(page(0.5, false).height_units(24.0)).build();
        let document = document(more_lines(view::scroll().child(card), 40));
        let (layout, mut kept) = (laid_out(&document), Kept::default());
        let was = typed(&layout, &mut kept, &[Key::Down, Key::Down]);
        let node = was.targets()[2].0.node;
        let height = |view: &View| {
            let raised = view.levels().iter().flat_map(|level| &level.raised);
            raised.clone().find(|raised| raised.target == Some(whole(node))).unwrap().height
        };
        kept.look_at(Some(whole(node)));
        layout.select(&was, &mut kept, Some(whole(node)));
        kept.release();
        let view = layout.draw(&mut kept);
        assert!(kept.holds_line());
        assert_eq!(grip(&view, node), grip(&was, node));
        kept.put_back();
        assert!(height(&view) == height(&layout.draw(&mut kept)) && height(&view) > height(&was));
        let raised = &view.levels()[0].raised;
        for (one, other) in raised.iter().flat_map(|one| raised.iter().map(move |other| (one, other))) {
            let [one, other] = [one, other].map(|raised| &raised.ink);
            let within = |one: &std::ops::Range<usize>, other: &std::ops::Range<usize>| {
                one.start >= other.start && one.end <= other.end
            };
            let apart = one.end <= other.start || other.end <= one.start;
            assert!(apart || within(one, other) || within(other, one), "{one:?} {other:?}");
        }
    }
}
