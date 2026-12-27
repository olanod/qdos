//! What stands out of its level, towards the viewer: a plate, what is to press on its own
//! surface, and what has the focus, further; and what is pressed is below its base until it is let
//! go. A level says which of its quads stand out, and how far ([`Raised`]), and has them all
//! where they are laid out: each covers that as a whole, so what is under a gaze goes by no
//! height.
//!
//! So little is hardly seen by its place alone. So what stands out by itself also has a weak
//! shade on all its sides, wider the further it does, and an edge that catches the light. What
//! only comes nearer for the focus, as a row, has its ring, and is back at once as that goes: its
//! shade would be a band over the row beside it.

use super::*;
use crate::{DISC_CELL, FALL, SPREAD};

/// How many pixels wide the shade around a thing is for how far it stands out, and how dark it
/// is at its edge, or less around large round corners: the darker and wider of those tried was
/// ugly.
const SHADE: f32 = 3.0;
const DARK: f32 = 0.3;

/// Quads of a level that stand out of it together, by index: solid ones, and ink. What is in
/// them may stand out further.
#[derive(Clone, Debug, PartialEq)]
pub struct Raised {
    pub solid: Range<usize>,
    pub ink: Range<usize>,
    /// Where it shows, and how far it is in front of its level there, with what it is on.
    pub rect: Rect,
    pub height: f32,
    /// How many of its ink, the first, are the shade around it: as dark as they are to be when it
    /// stands out by `most`, and else as much less as it stands out less.
    pub shade: usize,
    /// The middle of `rect`, if it stands out with no focus on it: with that, it comes straight to the
    /// viewer from there, and so is larger. What does not, as a row, stays in line with those
    /// beside it: it covers what it did.
    pub middle: Option<[f32; 2]>,
    /// What it is, if it is to press.
    pub target: Option<Target>,
    /// How far it stands out: now, with no focus on it, and when it is not pressed.
    pub out: f32,
    pub rest: f32,
    pub most: f32,
}

impl Raised {
    /// What is at `rect`, to press if it is a `target`, and stands out by `rest`, and by
    /// `lift` more for the focus, unless it is what is `pressed`.
    fn new(rect: Rect, target: Option<Target>, rest: f32, lift: f32, pressed: Option<Target>) -> Self {
        let most = rest + lift;
        let out = if target.is_some() && target == pressed { -height::DIP } else { most };
        Raised { solid: 0..0, ink: 0..0, rect, height: out, shade: 0, middle: None, target, out, rest, most }
    }

    /// Whether it is pressed, and so below where it stands.
    pub fn is_down(&self) -> bool {
        self.out < self.most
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
    /// it is on. It has its shade, if it stands out at rest, is at a `rect` with corners of a
    /// radius, and the view is not so full that it does without.
    pub fn rise(&mut self, raised: Raised, shaded: Option<(Rect, f32)>) -> Raised {
        let on = self.rising.last().map_or(0.0, |on| on.raised.height);
        let room = (height::MOST - self.level.height - on).max(0.0);
        let [out, rest, most] = [raised.out, raised.rest, raised.most].map(|by| by.min(room));
        let [solid, ink] = [self.level.solid.len(), self.level.ink.len()];
        if let Some((rect, radius)) = shaded.filter(|_| rest > 0.0)
            && self.shade(rect, radius, most * SHADE).is_none()
        {
            self.level.ink.truncate(ink);
        }
        let shade = self.level.ink.len() - ink;
        // It comes nearer from where it shows, or it would leave that.
        let rect = intersect(raised.rect, self.clip);
        let [[left, top], [right, bottom]] = rect;
        let middle = (rest > 0.0).then_some([(left + right) / 2.0, (top + bottom) / 2.0]);
        Raised { solid: solid..solid, ink: ink..ink, rect, height: on + out, shade, middle, out, rest, most, ..raised }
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

    /// Fills `rect` with `ground`, but for that it comes from nothing at its top, if `down`, or else at its bottom.
    pub(super) fn fades(&mut self, rect: Rect, ground: Role, down: bool) -> Option<()> {
        let [[u, v], [to_u, to_v]] = DISC_CELL;
        let (mid_u, mid_v, half) = ((u + to_u) / 2.0, (v + to_v) / 2.0, (to_v - v) / 2.0 / SPREAD);
        let [none, all] = [1.0 + FALL, 1.0 - FALL].map(|far| half * far - mid_v);
        let [from, to] = if down { [none, all] } else { [all, none] };
        self.ink(Quad { rect, slant: [0.0; 2], uv: [[-mid_u, from], [-mid_u, to]], color: self.color(ground) })
    }

    /// Draws the shade around what is at `rect`, its corners round by `radius`: `wide` pixels
    /// from its edge it is gone. What is at `rect` covers what of it is under its corners. None
    /// once the view is full.
    fn shade(&mut self, rect: Rect, radius: f32, wide: f32) -> Option<()> {
        let [[left, top], [right, bottom]] = rect;
        let radius = radius.min((right - left) / 2.0).min((bottom - top) / 2.0).max(0.0);
        let [[from_x, from_y], [to_x, to_y]] = inset(rect, radius);
        let [[out_left, out_top], [out_right, out_bottom]] = inset(rect, -wide);
        // The disc's field falls from all to nothing as far to either side of its edge as `fall`
        // of its radius: it is to be gone where the shade is.
        let far = radius + wide;
        let half = far * SPREAD / (1.0 + FALL);
        let edge = ((1.0 - radius / far) * (1.0 + FALL) / (2.0 * FALL)).min(1.0);
        let color = [0, 0, 0, (DARK / edge).min(1.0).mul_add(255.0, 0.5) as u8];
        let [[u, v], [to_u, to_v]] = DISC_CELL.map(|at| at.map(|t| -t));
        let (mid_u, mid_v) = ((u + to_u) / 2.0, (v + to_v) / 2.0);
        let mut quad = |rect, uv, shows| match clipped(Quad { rect, slant: [0.0; 2], uv, color }, shows) {
            Some(quad) => self.ink_above(quad, self.shaded),
            None => Some(()),
        };
        for (x, shows_x) in [(from_x, [out_left, from_x]), (to_x, [to_x, out_right])] {
            for (y, shows_y) in [(from_y, [out_top, from_y]), (to_y, [to_y, out_bottom])] {
                let corner = [[shows_x[0], shows_y[0]], [shows_x[1], shows_y[1]]];
                quad(inset([[x, y]; 2], -half), [[u, v], [to_u, to_v]], corner)?;
            }
        }
        for (x, shows) in [(from_x, [out_left, left]), (to_x, [right, out_right])] {
            let side = [[x - half, from_y], [x + half, to_y]];
            quad(side, [[u, mid_v], [to_u, mid_v]], [[shows[0], from_y], [shows[1], to_y]])?;
        }
        for (y, shows) in [(from_y, [out_top, top]), (to_y, [bottom, out_bottom])] {
            let side = [[from_x, y - half], [to_x, y + half]];
            quad(side, [[mid_u, v], [mid_u, to_v]], [[from_x, shows[0]], [to_x, shows[1]]])?;
        }
        Some(())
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
        if self.kept.flat {
            return None;
        }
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
        let has_volume = self.layout.items.get(at..item.end)?.iter().any(|item| matches!(item.what, What::Volume(_)));
        (!has_volume).then(|| Raised::new(rect, target, rest, lift, self.kept.pressed))
    }
}

/// How what scrolls a scroll stands out, at `rect`: over any plate in the scroll, unless that is
/// on one itself.
pub(super) fn pill(rect: Rect, target: Target, around: Inside, focused: bool, kept: &Kept) -> Raised {
    if kept.flat {
        return Raised::new(rect, None, 0.0, 0.0, None);
    }
    let rest = if around.plated { height::PRESS } else { height::PLATE + height::PRESS };
    Raised::new(rect, Some(target), rest, if focused { height::FOCUS } else { 0.0 }, kept.pressed)
}

#[cfg(test)]
mod tests {
    use s4_rui::{Command, Node, view};

    use super::*;
    use crate::{
        ATLAS, Key,
        height::{DIP, FOCUS, PLATE, PRESS},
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
    /// further still; what is pressed is below its base until it is let go. Each says where it
    /// is, and how far in front with what it is on.
    #[test]
    fn cards_and_what_is_to_press_stand_out() {
        let layout = page();
        let [inner, beside] = ["Inner", "Beside"].map(|label| around(&layout, label).target());
        assert_eq!(out(&drawn(&layout, None)), [(inner, PRESS), (None, PLATE), (beside, PRESS)]);
        let mut kept = Kept::default();
        let view = redrawn(&layout, inner, &mut kept);
        assert_eq!(out(&view), [(inner, PRESS + FOCUS), (None, PLATE), (beside, PRESS)]);
        let [button, card, _] = &level(&view).raised[..] else { panic!() };
        assert!(card.solid.start < button.solid.start && button.solid.end <= card.solid.end);
        assert_eq!([button.height, card.height], [PRESS + FOCUS + PLATE, PLATE]);
        assert_eq!([button.rect, card.rect], ["Inner", "Beans"].map(|label| around(&layout, label).rect));

        layout.key(&view, &mut kept, Key::Enter);
        assert_eq!(out(&layout.draw(&mut kept)), [(inner, -DIP), (None, PLATE), (beside, PRESS)]);
        kept.release();
        assert!(kept.changed());
        assert_eq!(out(&layout.draw(&mut kept)), out(&view));
        assert!(card.ink.start + card.shade <= button.ink.start && button.ink.end <= card.ink.end);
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
    /// surface that goes over, if that is there; and with no shade on those beside it.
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
            assert!(surface.shade + label.shade == 0 && surface.middle.or(label.middle).is_none());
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
        // The narrower ones cut some of what is in them, or all of it.
        let nested = |width: Option<f64>| {
            let choice = view::segmented(["a", "b"], 0, |_| ());
            let page = view::row().button("Oak", ()).child(runs(view::progress(Some(0.5)))).child(choice);
            (0..6).fold(runs(page.into()), |page, _| {
                let scroll = more_lines(view::scroll().child(runs(view::card().body(page).build())), 30);
                let scroll = scroll.build().height_units(12.0);
                let scroll = if let Some(width) = width { scroll.width_units(width) } else { scroll };
                runs(view::row().child(scroll).into())
            })
        };
        let pages = [None, Some(24.0), Some(40.0)].map(|width| (nested(width), 0, PLATE + PRESS + FOCUS));
        let ask = |body: Node<()>| {
            let card = view::card().body(view::column().button("Pine", ()).child(body).build()).build();
            view::dialog().body(card).on_dismiss(()).build()
        };
        for (page, dialogs, expected) in pages.into_iter().chain([(view::text("Logs"), 3, height::MOST)]) {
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

    /// The pill of a scroll goes down as it is pressed; one with no more that way isn't.
    #[test]
    fn a_pill_is_pressed() {
        let layout = laid_out(&document(more_lines(view::scroll(), 30)));
        let mut kept = Kept::default();
        let view = layout.draw(&mut kept);
        let [.., (down, _)] = view.targets()[..] else { panic!() };
        assert_eq!(out(&view).last(), Some(&(Some(down), PLATE + PRESS)));
        layout.select(&view, &mut kept, Some(down));
        assert_eq!(out(&layout.draw(&mut kept)).last(), Some(&(Some(down), -DIP)));
        // On to the end, where it stays while the user looks at it.
        kept.look_at(Some(down));
        for _ in 0..30 {
            kept.release();
            layout.select(&layout.draw(&mut kept), &mut kept, Some(down));
        }
        assert_eq!(out(&layout.draw(&mut kept)).last(), Some(&(Some(down), PLATE + PRESS + FOCUS)));
    }

    /// A shade goes from as dark at any part of the edge to nothing, and none of it is on what
    /// it is around, but under its corners, which are drawn over it. It makes no surface ink.
    #[test]
    fn a_shade_is_around_what_stands_out() {
        let card = view::card().header(view::text("Beans")).body(view::button("Sow", ()));
        let page = view::column().padding(2.0).child(card.build()).button("Beside", ());
        let layout = laid_out(&document(page));
        let view = drawn(&layout, None);
        let Level { solid, ink, raised, .. } = level(&view);
        let [button, card, _] = &raised[..] else { panic!() };
        for (raised, high, quads) in [(button, PRESS, SHADED - 2), (card, PLATE, SHADED)] {
            let shade = &ink[raised.ink.clone()][..raised.shade];
            assert!(shade.len() == quads && shade.iter().all(is_soft));
            let fill = solid[raised.solid.clone()].iter().map(|quad| quad.rect);
            for rect in fill {
                assert!(shade.iter().all(|quad| visible(intersect(quad.rect, inset(rect, LAP))).is_none()));
            }
            let [from, to] = shade.iter().fold([[f32::MAX; 2], [f32::MIN; 2]], |[from, to], quad| {
                [[0, 1].map(|i| from[i].min(quad.rect[0][i])), [0, 1].map(|i| to[i].max(quad.rect[1][i]))]
            });
            let wide = inset([from, to], high * SHADE);
            let middle = [0, 1].map(|i| (wide[0][i] + wide[1][i]) / 2.0);
            let [x, y] = raised.middle.unwrap();
            assert!(near(middle[0], x) && near(middle[1], y), "{middle:?}");
            // How dark it is as far from the right edge as these parts of its width.
            let dark = [0.02, 0.5, 0.98].map(|part| {
                let at = [wide[1][0] + part * high * SHADE, y];
                let quad = shade.iter().find(|quad| contains(&quad.rect, at)).unwrap();
                f32::from(quad.color[3]) / 255.0 * sampled(quad, at)
            });
            assert!((0.7 * DARK..=DARK).contains(&dark[0]) && dark[2] < 0.03, "{dark:?}");
            assert!((dark[1] - dark[0] / 2.0).abs() < 0.03, "{dark:?}");
        }
        let areas = |quads: &[Quad]| quads.iter().map(|quad| area(quad.rect)).sum::<f32>();
        assert!(solid.iter().any(|quad| quad.color == Role::Surface.color()));
        assert!(areas(ink) < 0.4 * area(layout.panel), "{}", areas(ink));
    }

    /// At the edge of a panel with no surface of its own a card has its shade, and a button its ring, on all sides.
    #[test]
    fn a_shade_goes_past_the_edge_of_a_clear_panel() {
        for node in [view::card().body(view::text("Rain")).build(), view::button("Sow", ()).build()] {
            let layout = laid_out(&document(view::row().child(node).build())).clear();
            let focus = drawn(&layout, None).targets().first().map(|&(target, _)| target);
            let view = drawn(&layout, focus);
            let rect = level(&view).raised.last().unwrap().rect;
            assert_eq!(rect[0], [0.0; 2]);
            let [from, to] = all(&view).iter().fold(rect, |[from, to], quad| {
                [[0, 1].map(|i| from[i].min(quad.rect[0][i])), [0, 1].map(|i| to[i].max(quad.rect[1][i]))]
            });
            for i in [0, 1] {
                let [before, after] = [rect[0][i] - from[i], to[i] - rect[1][i]];
                assert!(before > 0.0 && near(before, after), "{before} {after}");
            }
        }
    }

    /// What the atlas has at a point of `quad`, from none to all, between its texels as the GPU
    /// has it.
    fn sampled(Quad { rect: [from, to], uv: [start, end], .. }: &Quad, at: [f32; 2]) -> f32 {
        let [x, y] = [0, 1].map(|i| {
            let part = (at[i] - from[i]) / (to[i] - from[i]);
            (start[i] + part * (end[i] - start[i])).abs() * [ATLAS.width, ATLAS.height][i] as f32 - 0.5
        });
        let texel = |x: f32, y: f32| f32::from(ATLAS.texels[y as usize * ATLAS.width as usize + x as usize]) / 255.0;
        let row = |y| texel(x.floor(), y) + x.fract() * (texel(x.floor() + 1.0, y) - texel(x.floor(), y));
        row(y.floor()) + y.fract() * (row(y.floor() + 1.0) - row(y.floor()))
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
