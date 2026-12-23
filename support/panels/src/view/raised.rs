//! What stands out of its level, towards the viewer: a plate, what is to press on its own
//! surface, and what has the focus, further. A level says which of its quads stand out, and how
//! far ([`Raised`]), and has them all where they are laid out: each covers that as a whole, so
//! what is under a gaze goes by no height.
//! What only comes nearer for the focus, as a row, is back at once as that goes, as its ring is.

use super::*;

/// Quads of a level that stand out of it together, by index: solid ones, and ink. What is in
/// them may stand out further.
#[derive(Clone, Debug, PartialEq)]
pub struct Raised {
    pub solid: Range<usize>,
    pub ink: Range<usize>,
    /// Where it shows, and how far it is in front of its level there, with what it is on.
    pub rect: Rect,
    pub height: f32,
    /// The middle of that, if it stands out with no focus on it: with that, it comes straight to the
    /// viewer from there, and so is larger. What does not, as a row, stays in line with those
    /// beside it: it covers what it did.
    pub middle: Option<[f32; 2]>,
    /// What it is, if it is to press.
    pub target: Option<Target>,
    /// How far it stands out, and with no focus on it.
    pub out: f32,
    pub rest: f32,
}

impl Raised {
    /// What is at `rect`, to press if it is a `target`, and stands out by `rest`, and by
    /// `lift` more for the focus.
    fn new(rect: Rect, target: Option<Target>, rest: f32, lift: f32) -> Self {
        let out = rest + lift;
        Raised { solid: 0..0, ink: 0..0, rect, height: out, middle: None, target, out, rest }
    }
}

/// What stands out and is being drawn: the item it is, and one past the last in it.
pub(super) struct Rising {
    pub at: usize,
    pub end: usize,
    pub raised: Raised,
}

impl Pen {
    /// Begins what is `raised`, no further in front of the panel than anything may be, with what
    /// it is on.
    pub fn rise(&mut self, raised: Raised) -> Raised {
        let on = self.rising.last().map_or(0.0, |on| on.raised.height);
        let room = (height::MOST - self.level.height - on).max(0.0);
        let [out, rest] = [raised.out, raised.rest].map(|by| by.min(room));
        let [solid, ink] = [self.level.solid.len(), self.level.ink.len()];
        // It comes nearer from where it shows, or it would leave that.
        let rect = intersect(raised.rect, self.clip);
        let [[left, top], [right, bottom]] = rect;
        let middle = (rest > 0.0).then_some([(left + right) / 2.0, (top + bottom) / 2.0]);
        Raised { solid: solid..solid, ink: ink..ink, rect, height: on + out, middle, out, rest, ..raised }
    }

    /// Ends what stands out.
    pub fn risen(&mut self, mut raised: Raised) {
        (raised.solid.end, raised.ink.end) = (self.level.solid.len(), self.level.ink.len());
        self.level.raised.push(raised);
    }

    /// Ends all that ends before the item `at`, of what is after the item `after`.
    pub fn all_risen(&mut self, after: Option<usize>, at: usize) {
        while let Some(rising) = self.rising.pop_if(|rising| Some(rising.at) > after && rising.end <= at) {
            self.risen(rising.raised);
        }
    }
}

impl Drawing<'_> {
    /// How `item`, at `at`, stands out at `rect` as `what`, if it does, in what is `within`,
    /// `inner` if that is to press. Only the outermost of plates in plates does, and of what is
    /// to press.
    pub(super) fn stands_out(
        &self,
        at: usize,
        item: &Item,
        what: &What,
        rect: Rect,
        within: Inside,
        inner: bool,
    ) -> Option<Raised> {
        let target = item.target().filter(|_| !inner);
        let rest = match what {
            What::Box(Surface { stands: Stands::Plate, .. }) if !within.plated => height::PLATE,
            What::Box(Surface { stands: Stands::Press, .. }) if target.is_some() => height::PRESS,
            _ => 0.0,
        };
        let lift = if target.is_some() && self.focused == Some(at) { height::FOCUS } else { 0.0 };
        if rest + lift == 0.0 {
            return None;
        }
        // The boxes of a volume stand on the panel.
        let has_volume = self.layout.items.get(at..item.end)?.iter().any(|item| item.what == What::Volume);
        (!has_volume).then(|| Raised::new(rect, target, rest, lift))
    }
}

/// How what scrolls a scroll stands out, at `rect`: over any plate in the scroll, unless that is
/// on one itself.
pub(super) fn pill(rect: Rect, target: Target, around: Inside, focused: bool) -> Raised {
    let rest = if around.plated { height::PRESS } else { height::PLATE + height::PRESS };
    Raised::new(rect, Some(target), rest, if focused { height::FOCUS } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use s4_rui::{Command, Node, view};

    use super::*;
    use crate::{
        height::{FOCUS, PLATE, PRESS},
        view::testing::*,
    };

    /// A card with another in it, a button on that, and one beside them.
    fn page() -> Layout {
        let inner = view::card().body(view::button("Inner", ())).build();
        let card = view::card().header(view::text("Beans")).body(inner).build();
        laid_out(&document(view::column().gap(1.0).child(card).button("Beside", ())))
    }

    /// Each that stands out: what it is to press, and how far.
    fn out(view: &View) -> Vec<(Option<Target>, f32)> {
        level(view).raised.iter().map(|raised| (raised.target, raised.out)).collect()
    }

    /// The outermost card stands out, what is to press on it further, and what has the focus
    /// further still; each says where it is, and how far in front with what it is on.
    #[test]
    fn cards_and_what_is_to_press_stand_out() {
        let layout = page();
        let [inner, beside] = ["Inner", "Beside"].map(|label| around(&layout, label).target());
        assert_eq!(out(&drawn(&layout, None)), [(inner, PRESS), (None, PLATE), (beside, PRESS)]);
        let view = drawn(&layout, inner);
        assert_eq!(out(&view), [(inner, PRESS + FOCUS), (None, PLATE), (beside, PRESS)]);
        let [button, card, _] = &level(&view).raised[..] else { panic!() };
        assert!(card.solid.start < button.solid.start && button.solid.end <= card.solid.end);
        assert_eq!([button.height, card.height], [PRESS + FOCUS + PLATE, PLATE]);
        assert_eq!([button.rect, card.rect], ["Inner", "Beans"].map(|label| around(&layout, label).rect));
        assert!(card.ink.start <= button.ink.start && button.ink.end <= card.ink.end);
    }

    /// What opens is a plate itself, so a card in it lies flat, and only what is to press there
    /// stands out.
    #[test]
    fn a_card_in_a_dialog_lies_flat() {
        let card = view::card().body(view::button("Sow", ())).build();
        let layout = laid_out(&document(view::column().child(view::dialog().body(card).on_dismiss(()).build())));
        let sow = around(&layout, "Sow").target();
        let view = drawn(&layout, None);
        let raised = &view.levels().last().unwrap().raised;
        assert!(raised.iter().all(|raised| raised.target.is_some() && raised.rest == PRESS), "{raised:?}");
        assert!(raised.iter().any(|raised| raised.target == sow));
    }

    /// What is larger than there is room for stands out where it shows, and comes nearer from the
    /// middle of that: from its own it would go aside.
    #[test]
    fn what_is_cut_comes_nearer_from_where_it_shows() {
        let high = view::button("Sow", ()).build().height_units(100.0);
        let wide = view::button("Sow", ()).build().width_units(260.0).height_units(76.0);
        for page in [
            view::column().child(view::scroll().child(high).build().height_units(12.0)),
            view::column().child(view::dialog().body(wide).on_dismiss(()).build()),
        ] {
            let layout = laid_out(&document(page));
            let sow = around(&layout, "Sow");
            let view = drawn(&layout, sow.target());
            let raised = view.levels().last().unwrap().raised.iter().find(|raised| raised.target == sow.target());
            let Raised { rect, middle, out, .. } = raised.unwrap();
            assert!(intersect(*rect, layout.panel) == *rect && sow.rect != *rect, "{rect:?} of {:?}", sow.rect);
            let [[left, top], [right, bottom]] = *rect;
            assert_eq!((*middle, *out), (Some([(left + right) / 2.0, (top + bottom) / 2.0]), PRESS + FOCUS));
        }
    }

    /// Of those beside each other to choose from, the one with the focus stands out, with the
    /// surface that goes over, if that is there, and is no larger, over those beside it.
    #[test]
    fn one_of_a_choice_stands_out() {
        let segmented = view::segmented(["Oak", "Pine"], 0, |_| ());
        let tabs = view::tabs(vec!["Oak", "Pine"], 0, view::text("Logs"), |_| ()).build();
        for page in [view::column().child(segmented), view::column().child(tabs)] {
            let layout = laid_out(&document(page));
            assert_eq!(out(&drawn(&layout, None)), []);
            let [oak, pine] = ["Oak", "Pine"].map(|label| around(&layout, label).target());
            let view = drawn(&layout, oak);
            assert_eq!(out(&view), [(oak, FOCUS); 2]);
            let [surface, label] = &level(&view).raised[..] else { panic!() };
            let moving = &level(&view).moving[0];
            assert_eq!(surface.middle.or(label.middle), None);
            assert!(surface.solid.start <= moving.solid.start && moving.solid.end <= surface.solid.end);
            assert_eq!(out(&drawn(&layout, pine)), [(pine, FOCUS)]);
        }
    }

    /// However deep what is to press is in what is, on however many levels, and whatever has the
    /// focus, nothing is further than what has the focus on a plate, or than anything may be; and
    /// what opens over things is in front of them all, unless it is as far as that.
    #[test]
    fn nothing_stands_out_too_far() {
        let runs = |node: Node<()>| node.invoke("go").unwrap();
        let bar = view::progress(Some(0.5));
        let page = view::row().button("Oak", ()).child(runs(bar)).child(view::segmented(["a", "b"], 0, |_| ()));
        let page = (0..6).fold(runs(page.into()), |page, _| {
            let scroll = more_lines(view::scroll().child(runs(view::card().body(page).build())), 30);
            runs(view::row().child(scroll.build().height_units(12.0)).into())
        });
        let ask = |body: Node<()>| {
            let card = view::card().body(view::column().button("Pine", ()).child(body).build()).build();
            view::dialog().body(card).on_dismiss(()).build()
        };
        for (page, dialogs, expected) in [(page, 0, PLATE + PRESS + FOCUS), (view::text("Logs"), 3, height::MOST)] {
            let page = (0..dialogs).fold(page, |page, _| ask(page));
            let command = Command::new("go", "Go", ()).unwrap();
            let mut layout = laid_out(&document(view::column().command(command).unwrap().child(page)));
            layout.max_quads = 9999;
            let mut furthest = 0.0f32;
            for focus in [None].into_iter().chain(layout.items.iter().map(Item::target)) {
                let view = drawn(&layout, focus);
                let mut under = -1.0;
                for level in view.levels() {
                    assert!(level.height > under || level.height == height::MOST, "{} over {under}", level.height);
                    under = level.height;
                    for quad in 0..level.ink.len() {
                        let on = level.raised.iter().filter(|raised| raised.ink.contains(&quad));
                        under = under.max(level.height + on.map(|raised| raised.out).sum::<f32>());
                    }
                    let says =
                        level.raised.iter().map(|raised| level.height + raised.height).fold(level.height, f32::max);
                    assert!((under - says).abs() < 0.01, "{under}, not {says}");
                    furthest = furthest.max(under);
                }
            }
            assert!((furthest - expected).abs() < 0.01, "{furthest}");
        }
    }

    /// Where the view gets full, what stands out is of quads that are drawn, and of what is to
    /// press, only what shows.
    #[test]
    fn a_full_view_has_nothing_half_raised() {
        let mut layout = page();
        let all_of = all(&drawn(&layout, None)).len();
        for quads in 0..all_of {
            layout.max_quads = quads + PILL_QUADS;
            let view = drawn(&layout, None);
            for level in view.levels() {
                for raised in &level.raised {
                    assert!(raised.solid.end <= level.solid.len() && raised.ink.end <= level.ink.len(), "{quads}");
                    assert!(raised.target.is_none_or(|target| view.shows(target)), "{quads}: {raised:?}");
                }
            }
        }
    }
}
