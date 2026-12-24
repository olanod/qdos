//! Which pictures of a level may be drawn together. For the GPU each change from quads of the
//! atlas to a picture, or to another one, costs some 15 µs on the glasses' board, and a grid of
//! pictures has one after each label. So who draws a level draws in rounds: first a round's ink,
//! then its pictures, those that are alike together. A new round begins only where something is
//! drawn over a picture of the round before ([`Level::rounds`]), or where to know that has taken
//! long enough ([`COMPARED`]).
//!
//! That is asked of where things are seen, not only of where they are laid out: what moves is
//! somewhere in its box, and what stands out is a little aside of what is behind it as the head
//! turns, and larger while it has the focus.

use std::ops::RangeInclusive;

use super::*;

/// How much larger a thing is for each pixel that it comes nearer: over 60 of them are between the
/// eyes, which is what a height goes by (`height.rs`).
const LARGER: f32 = 1.0 / 60.0;
/// How far aside something is for each pixel of its height, at most, as the head turns.
const ASIDE: f32 = 2.0;

/// How many bands across the panel the pictures of a round are kept by, of how many pixels each, so
/// that a quad is held against those beside it only: a page may have thousands of either. The last
/// goes on to the panel's end.
const BANDS: usize = 64;
const BAND: f32 = 32.0;
/// How many times a round's quads are held against its pictures at the most. Then a new one
/// begins, which is always right, and far cheaper than what an app could have compared with a row
/// of tall pictures. A page of 64 pictures with their names takes less than half.
const COMPARED: usize = 1 << 14;

/// Where something is seen, the innermost of what stands out that it is in, if any, and how far
/// aside of what isn't in that it may be.
#[derive(Clone, Copy)]
struct Seen<'a> {
    rect: Rect,
    on: Option<&'a Raised>,
    aside: f32,
}

impl Seen<'_> {
    /// Whether the two may be seen over each other.
    fn meets(&self, other: &Seen) -> bool {
        #[cfg(test)]
        tests::MET.set(tests::MET.get() + 1);
        let is_beside = self.on.map(|on| &on.ink) == other.on.map(|on| &on.ink);
        let aside = if is_beside { 0.0 } else { self.aside.max(other.aside) };
        visible(intersect(inset(self.rect, -aside), other.rect)).is_some()
    }

    /// The bands that it may be in.
    fn bands(&self) -> RangeInclusive<usize> {
        let [[_, top], [_, bottom]] = inset(self.rect, -self.aside);
        let [first, last] = [top, bottom].map(|y| ((y / BAND) as usize).min(BANDS - 1));
        first..=last.max(first)
    }
}

/// Where the rounds of `level` begin after its first, by index of its ink.
pub(super) fn rounds(level: &Level) -> Vec<usize> {
    let Level { ink, pictures, moving, raised, .. } = level;
    if pictures.is_empty() {
        return Vec::new();
    }
    let mut seen: Vec<_> = ink.iter().map(|quad| Seen { rect: covers(quad), on: None, aside: aside(None) }).collect();
    // Those in others come first, and the innermost counts.
    for on in raised.iter().rev().map(Some) {
        let aside = aside(on);
        let ink = on.and_then(|on| seen.get_mut(on.ink.clone()));
        ink.into_iter().flatten().for_each(|one| *one = Seen { on, aside, ..*one });
    }
    for Moving { ink, motion, left, right, .. } in moving {
        for Seen { rect, .. } in seen.get_mut(ink.clone()).into_iter().flatten() {
            let [[from, top], [to, bottom]] = *rect;
            *rect = match motion {
                // Each corner goes round to the next, at most a fifth of a side past its own.
                Motion::Turns => inset(*rect, (from - to).min(top - bottom) / 4.0),
                Motion::Swings | Motion::Goes(_) => [[from - left, top], [to + right.max(*left), bottom]],
            };
        }
    }

    let mut places = pictures.iter().peekable();
    let (mut rounds, mut since, mut left) = (Vec::new(), [const { Vec::<Seen>::new() }; BANDS], COMPARED);
    for (at, one) in seen.iter().enumerate() {
        while places.next_if(|picture| picture.instead.end < at).is_some() {}
        let picture = places.peek().filter(|picture| picture.instead.start <= at);
        let beside = since.get(one.bands()).unwrap_or_default();
        let compared = beside.iter().map(Vec::len).sum();
        let still = left.checked_sub(compared).filter(|_| !beside.iter().flatten().any(|picture| picture.meets(one)));
        left = still.unwrap_or(COMPARED);
        if still.is_none() {
            // A picture and what is instead of it stay together.
            rounds.push(picture.map_or(at, |picture| picture.instead.start));
            since.iter_mut().for_each(Vec::clear);
        }
        if picture.is_some_and(|picture| picture.instead.end == at) {
            since.get_mut(one.bands()).into_iter().flatten().for_each(|band| band.push(*one));
        }
    }
    rounds
}

/// Where `quad` is, with what its slant has beside its rectangle.
fn covers(&Quad { rect: [[left, top], [right, bottom]], slant: [across, down], .. }: &Quad) -> Rect {
    [[left + across.min(0.0), top + down.min(0.0)], [right + across.max(0.0), bottom + down.max(0.0)]]
}

/// How far from where they are laid out beside each other something `on` what stands out, if
/// anything, and what is on nothing or on what is less high may be seen: either may have the focus,
/// or have just lost it.
fn aside(on: Option<&Raised>) -> f32 {
    let height = on.map_or(0.0, |on| on.height - on.out + on.rest) + height::FOCUS;
    let [[left, top], [right, bottom]] = on.filter(|on| on.middle.is_some()).map_or([[0.0; 2]; 2], |on| on.rect);
    ASIDE * height + (right - left).max(bottom - top) / 2.0 * height::FOCUS * LARGER
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use s4_rui::view;

    use super::*;
    use crate::view::testing::*;

    thread_local! {
        /// How often two were held against each other.
        pub(super) static MET: Cell<usize> = const { Cell::new(0) };
    }

    fn quad(rect: Rect) -> Quad {
        Quad { rect, slant: [0.0; 2], uv: SOLID, color: [255; 4] }
    }

    fn square([left, top]: [f32; 2]) -> Rect {
        [[left, top], [left + 50.0, top + 50.0]]
    }

    /// A level with this ink, of which those at `places` are pictures with one more before each
    /// instead of it.
    fn level(ink: &[Quad], places: &[usize]) -> Level {
        let of = PictureRef { digest: [7; 32], width: 9, height: 9 };
        let pictured = |&at: &usize| Pictured { of, instead: at - 1..at, size: [50.0; 2], radius: 0.0 };
        Level { ink: ink.to_vec(), pictures: places.iter().map(pictured).collect(), ..Level::default() }
    }

    /// Ink over a picture begins a round, as another picture over it does, with what is instead of
    /// that. A picture over ink doesn't, nor does what is only beside one.
    #[test]
    fn a_round_begins_where_something_goes_over_a_picture() {
        let at = |left| quad(square([left, 0.0]));
        assert_eq!(rounds(&level(&[at(0.0), at(0.0), at(0.0)], &[])), []);
        // Under it, it, beside it, over it, over that, and a second picture over that.
        let ink = [at(0.0), at(0.0), at(0.0), at(50.0), at(49.0), at(0.0), at(20.0), at(20.0), at(200.0)];
        assert_eq!(rounds(&level(&ink, &[2])), [4]);
        assert_eq!(rounds(&level(&ink, &[2, 7])), [4]);
        assert_eq!(rounds(&level(&[at(0.0), at(0.0), at(0.0), at(60.0), at(20.0)], &[1, 4])), [2]);
        // The picture is over the one before, and what is instead of it is not.
        assert_eq!(rounds(&level(&[at(0.0), at(0.0), at(60.0), at(20.0)], &[1, 3])), [2]);
        let slanted = Quad { slant: [-20.0, 0.0], ..at(60.0) };
        assert_eq!(rounds(&level(&[at(0.0), at(0.0), slanted], &[1])), [2]);
    }

    /// What moves goes over all it may come over in its box, and what stands out over what is a
    /// little beside it, but not over what is on it with it.
    #[test]
    fn what_moves_or_stands_out_goes_over_what_is_near() {
        let page = level(&[square([0.0; 2]), square([0.0; 2]), square([60.0, 0.0])].map(quad), &[1]);
        assert_eq!(rounds(&page), []);
        let moving = |motion, left| Moving { solid: 0..0, ink: 2..3, motion, left, right: 0.0 };
        for (motion, left, begins) in
            [(Motion::Turns, 0.0, true), (Motion::Swings, 9.0, false), (Motion::Swings, 11.0, true)]
        {
            let page = Level { moving: vec![moving(motion, left)], ..page.clone() };
            assert_eq!(rounds(&page), if begins { vec![2] } else { vec![] }, "{motion:?} {left}");
        }
        let near = level(&[square([0.0; 2]), square([0.0; 2]), square([53.0, 0.0])].map(quad), &[1]);
        let raised = |ink| Raised {
            solid: 0..0,
            ink,
            rect: square([0.0; 2]),
            height: height::PRESS,
            shade: 0,
            middle: None,
            target: None,
            out: height::PRESS,
            rest: height::PRESS,
            most: height::PRESS,
        };
        for (ink, begins) in [(2..3, true), (0..2, true), (0..3, false)] {
            let page = Level { raised: vec![raised(ink.clone())], ..near.clone() };
            assert_eq!(rounds(&page), if begins { vec![2] } else { vec![] }, "{ink:?}");
        }
    }

    /// A row of tall narrow pictures, each with a text beside it that nothing goes over, costs so
    /// much a round, not the square of their number.
    #[test]
    fn a_round_ends_when_much_was_compared() {
        let tall = |at: usize| quad([[4.0 * at as f32, 0.0], [4.0 * at as f32 + 2.0, 800.0]]);
        let letter = |at: usize| quad([[4.0 * at as f32 + 2.0, 0.0], [4.0 * at as f32 + 4.0, 16.0]]);
        let ink: Vec<_> = (0..300).flat_map(|at| [vec![tall(at); 2], vec![letter(at); 8]].concat()).collect();
        let places: Vec<_> = (0..300).map(|at| 10 * at + 1).collect();
        let level = level(&ink, &places);
        MET.set(0);
        let rounds = rounds(&level);
        assert!(MET.get() <= (rounds.len() + 1) * COMPARED, "{} compared in {} rounds", MET.get(), rounds.len() + 1);
        assert!((5..30).contains(&rounds.len()), "{} rounds", rounds.len());
        // None parts a picture from what is instead of it.
        assert!(rounds.iter().all(|at| at % 10 != 1), "{rounds:?}");
    }

    /// A page of cards with a picture, its name and a button each is drawn in one round, whichever
    /// has the focus.
    #[test]
    fn a_page_of_pictures_is_one_round() {
        let picture = png([400, 300]);
        let card = |name: &'static str| {
            let what = view::column().gap(0.5).child(view::image(name, &picture).height_units(3.0));
            view::card().body(what.text(name).button("Sow", ()).build()).build()
        };
        let row = view::row().gap(1.0).child(card("Beans")).child(card("Peas")).child(card("Leek"));
        let layout = Layout::new(&document(view::column().child(row)), SHELL);
        let mut kept = Kept::default();
        let targets: Vec<_> = layout.draw(&mut kept).targets().iter().map(|&(target, _)| target).collect();
        assert_eq!(targets.len(), 3);
        for focus in [None].into_iter().chain(targets.into_iter().map(Some)) {
            let view = redrawn(&layout, focus, &mut kept);
            let level = &view.levels()[0];
            assert_eq!((level.pictures.len(), &level.rounds[..]), (3, &[][..]), "{focus:?}");
        }
    }
}
