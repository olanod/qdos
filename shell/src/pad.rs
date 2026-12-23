//! Keys on the screen, to type with the head and the glasses' button alone. They are the
//! shell's own, drawn over an app's view, and the app is told nothing of them: one that is
//! pressed types in the field as the same key of a keyboard does.
//!
//! They open as the glasses' select begins the typing in a field while there is no keyboard,
//! and close as the typing ends, or a keyboard is used after all. They stand under the field,
//! or above it if there is no room, on a level in front of all the view's, and stay there
//! unless the field comes under them: of one of many lines, the line typed on. What is pressed
//! is the key nearest to the look, which has the ring, so that none is missed by a little. A
//! press that misses them all by no more than a key does nothing, nor is it the view's.
//!
//! They are a document that the shell writes itself (`Page::keys`), laid out and drawn by `panels`
//! as an app's is, in a viewport of their own (`scene::PAD`): each key is a button, and `does` says
//! what each does, in the order of the layout's targets. So a pixel is counted from the corner of
//! the panel, where the look and the view are, or of the room for the keys, where they are laid
//! out: `Pad::point` goes there, and `Pad::level` back. Their surface goes `MARGIN` beyond the room.
//!
//! Which key is pressed is never logged. An app may draw keys that look like these, and gains
//! nothing by it: these type only in its own fields.

use std::time::Duration;

use panels::{Kept, Key, Layout, Quad, Rect, Role, Target, View};
use rustix::time::ClockId;
use s4_conduit::{
    s4_protocol::{CrossAlign, Document, Route},
    s4_rui::{self, Node, view},
};

use crate::{
    clock,
    keymap::{Keymap, shifted},
    scene::{Level, PAD, VIEWPORT, Went},
};

/// The room for the keys, in pixels.
const SIZE: [f32; 2] = [PAD.pixel_width as f32, PAD.pixel_height as f32];
/// How wide a key is that types a character, one that has a name, and Space, and how
/// far they are apart, in `ch`; and how high a row is, and how far they are apart, in lines.
/// `scene::PAD` is as wide as the widest row, and as high as five of them.
const KEY: f64 = 5.0;
const NAMED: f64 = 7.75;
const SPACE: f64 = 29.75;
const APART: f64 = 0.5;
const ROW: f64 = 2.0;
const ROWS_APART: f64 = 0.25;
/// How far the surface goes beyond that room, as `panels` draws it, and how far it is from the
/// field, in pixels.
const MARGIN: f32 = 24.0;
const CLEAR: f32 = 14.0;
/// How far around the room what the user looks at is the keys', not the view's: a key's width
/// beyond the surface.
const AROUND: f32 = MARGIN + KEY as f32 * SIZE[0] / PAD.columns as f32;
/// Half of the surface.
const HALF: [f32; 2] = [SIZE[0] / 2.0 + MARGIN, SIZE[1] / 2.0 + MARGIN];
/// How much nearer than the key with the ring another is to be to take it, in pixels of the
/// look: a press shakes the head a little.
const HOLDS: f32 = 12.0;

/// What pressing a key does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Types(Key),
    /// Shifts the next character, or not after all.
    Shift,
    /// Shows the digits and signs, or the letters again.
    Signs,
}

/// Which keys there are.
#[derive(Clone, Default, PartialEq)]
struct Page {
    keymap: Keymap,
    signs: bool,
    shift: bool,
    /// Whether something came over the field.
    covered: bool,
    /// How far in front of the panel what they are over is.
    on: f32,
}

pub struct Pad {
    page: Page,
    /// Where the room for the keys rests on the panel, its middle.
    middle: [f32; 2],
    /// When they opened.
    since: Duration,
    /// Where the user looked last.
    gaze: Option<[f32; 2]>,
    /// What each key does, in the order of the targets.
    does: Vec<Does>,
    layout: Layout,
    kept: Kept,
    view: View,
}

impl Pad {
    /// The letters of `keymap`, by the `field` in a view.
    pub fn new(keymap: Keymap, field: Rect) -> Pad {
        let page = Page { keymap, ..Page::default() };
        let (does, layout) = page.keys();
        let mut kept = Kept::default();
        let view = layout.draw(&mut kept);
        let (middle, since) = (beside(field), clock(ClockId::Monotonic));
        Pad { page, middle, since, gaze: None, does, layout, kept, view }
    }

    /// Keeps the keys in front of `view`, and off the `field` typed in, if that shows.
    pub fn keep_up(&mut self, view: &View, field: Option<Rect>) {
        if let Some(field) = field.filter(|&field| self.covers(field)) {
            self.middle = beside(field);
        }
        let on = view.levels().last().map_or(0.0, |level| level.height);
        self.show(Page { covered: field.is_none(), on, ..self.page.clone() });
    }

    /// Shows the keys of `page`, if those are others.
    fn show(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            (self.does, self.layout) = self.page.keys();
            self.view = self.layout.draw(&mut self.kept);
            self.look(self.gaze);
        }
    }

    /// Whether the surface covers any of `rect`, on the panel.
    pub fn covers(&self, [from, to]: Rect) -> bool {
        (0..2).all(|i| from[i] < self.middle[i] + HALF[i] && to[i] > self.middle[i] - HALF[i])
    }

    /// Whether the user looks at the keys, or so near them that they may mean one.
    pub fn holds(&self, gaze: [f32; 2]) -> bool {
        let point = self.point(gaze);
        (0..2).all(|i| (-AROUND..SIZE[i] + AROUND).contains(&point[i]))
    }

    /// Where the user looks, in the room for the keys.
    fn point(&self, gaze: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|i| gaze[i] - self.middle[i] + SIZE[i] / 2.0)
    }

    /// Puts the ring on the key the user looks at, if any: whether it moved.
    pub fn look(&mut self, gaze: Option<[f32; 2]>) -> bool {
        self.gaze = gaze;
        self.kept.focus_on(gaze.and_then(|gaze| self.nearest(gaze)));
        let moved = self.kept.changed();
        if moved {
            self.view = self.layout.draw(&mut self.kept);
        }
        moved
    }

    /// Presses the key the user looks at, if any: the key to give the view, if it types.
    pub fn press(&mut self, gaze: [f32; 2]) -> Option<Key> {
        self.look(Some(gaze));
        let on = self.kept.focus().and_then(|on| self.view.targets().iter().position(|&(target, _)| target == on));
        let does = *self.does.get(on?)?;
        let shift = match does {
            Does::Shift => !self.page.shift,
            Does::Types(Key::Backspace) => self.page.shift,
            _ => false,
        };
        let signs = self.page.signs != (does == Does::Signs);
        self.show(Page { shift, signs, ..self.page.clone() });
        if let Does::Types(key) = does { Some(key) } else { None }
    }

    /// What they look like, on `panel`.
    pub fn level(&self, panel: usize) -> Level {
        let Some(level) = self.view.levels().first() else { return Level::default() };
        let on_panel = |at: [f32; 2]| std::array::from_fn(|i| at[i] + self.middle[i] - SIZE[i] / 2.0);
        // Their surface is not of the colour of the panel, which it is over.
        let color = |color| if color == Role::Panel.color() { Role::Surface.color() } else { color };
        let moved = |quads: &[Quad]| {
            let moved = |&quad: &Quad| Quad { rect: quad.rect.map(on_panel), color: color(quad.color), ..quad };
            quads.iter().map(moved).collect()
        };
        let mut level = level.clone();
        (level.solid, level.ink) = (moved(&level.solid), moved(&level.ink));
        level.rect = [[-MARGIN; 2], SIZE.map(|side| side + MARGIN)].map(on_panel);
        for raised in &mut level.raised {
            (raised.rect, raised.middle) = (raised.rect.map(on_panel), raised.middle.map(on_panel));
        }
        let rose = Went { from: -level.height, since: self.since };
        Level { rose, ..Level::new(panel, &level) }
    }

    /// The key nearest to where the user looks, or the one with the ring if it is about as
    /// near; none where there is no key near.
    fn nearest(&self, gaze: [f32; 2]) -> Option<Target> {
        let point = self.point(gaze);
        let keys = self.view.targets().iter().filter_map(|&(target, shown)| {
            let [from, to] = shown?;
            let [across, down] = std::array::from_fn(|i| (from[i] - point[i]).max(point[i] - to[i]).max(0.0));
            let holds = if self.kept.focus() == Some(target) { HOLDS } else { 0.0 };
            Some((target, across.hypot(down)))
                .filter(|&(_, far)| far <= MARGIN)
                .map(|(target, far)| (target, far - holds))
        });
        keys.min_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(target, _)| target)
    }
}

/// Where the middle of the keys rests by `field`: under it, or above it if there is no room, as
/// near its middle as the panel has it.
fn beside([[left, top], [right, bottom]]: Rect) -> [f32; 2] {
    let [width, height] = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
    let off = CLEAR + HALF[1];
    let (under, over) = (bottom + off, top - off);
    let y = if under + HALF[1] <= height { under } else { over.max(HALF[1]) };
    [((left + right) / 2.0).clamp(HALF[0], width - HALF[0]), y]
}

impl Page {
    /// What its keys do, and their layout.
    fn keys(&self) -> (Vec<Does>, Layout) {
        let &Page { keymap, signs, shift, covered, on } = self;
        let mut does = Vec::new();
        let mut key = |label: &str, what, wide| {
            does.push(what);
            view::button(label, ()).selected(what == Does::Shift && shift).padding_x(0.5).build().width_units(wide)
        };
        let row = || view::row().gap(APART).align(CrossAlign::Center);
        let over = if covered { row().text("Something came over the field. Done shows it.") } else { row() };
        let mut rows = view::column().gap(ROWS_APART).align(CrossAlign::Center).child(over.build().height_units(ROW));
        for (n, characters) in keymap.page(signs).into_iter().enumerate() {
            let mut keys = row();
            if n == 2 {
                keys = keys.child(key("Shift", Does::Shift, NAMED));
            }
            for c in characters.chars().map(|c| if shift { shifted(c) } else { c }) {
                keys = keys.child(key(c.encode_utf8(&mut [0; 4]), Does::Types(Key::Char(c)), KEY));
            }
            if n == 2 {
                keys = keys.child(key("Delete", Does::Types(Key::Backspace), NAMED));
            }
            rows = rows.child(keys);
        }
        let last = [
            (if signs { "abc" } else { "123" }, Does::Signs, NAMED),
            ("Space", Does::Types(Key::Char(' ')), SPACE),
            ("Enter", Does::Types(Key::Enter), NAMED),
            ("Done", Does::Types(Key::Escape), NAMED),
        ];
        let last = last.into_iter().fold(row(), |keys, (label, what, wide)| keys.child(key(label, what, wide)));
        let root: Node<()> = rows.child(last).into();
        let root = Box::new(s4_rui::View::new(root).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        (does, Layout::new(&document, PAD).over(on))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Where the user looks at `point`, of the room for the keys.
    pub(crate) fn towards(pad: &Pad, point: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|i| point[i] - SIZE[i] / 2.0 + pad.middle[i])
    }

    /// The middle of the key `label` of `pad`, in the room for the keys.
    fn middle(pad: &Pad, label: &str) -> [f32; 2] {
        let does = match label {
            "Shift" => Does::Shift,
            "123" | "abc" => Does::Signs,
            "Delete" => Does::Types(Key::Backspace),
            "Enter" => Does::Types(Key::Enter),
            "Done" => Does::Types(Key::Escape),
            "Space" => Does::Types(Key::Char(' ')),
            _ => Does::Types(Key::Char(label.chars().next().unwrap())),
        };
        let key = pad.does.iter().position(|&key| key == does).unwrap_or_else(|| panic!("no {label}"));
        let [from, to] = pad.view.targets()[key].1.unwrap();
        std::array::from_fn(|i| (from[i] + to[i]) / 2.0)
    }

    /// Where the user looks at the middle of the key `label` of `pad`.
    pub(crate) fn at(pad: &Pad, label: &str) -> [f32; 2] {
        towards(pad, middle(pad, label))
    }

    /// A field a line high, its top at `top`.
    fn field(top: f32) -> Rect {
        [[40.0, top], [500.0, top + 62.0]]
    }

    fn pad(top: f32) -> Pad {
        Pad::new(Keymap::default(), field(top))
    }

    /// On either page, of either layout, every key shows whole, none smaller than a button is
    /// high; and between them they type each character ASCII prints.
    #[test]
    fn every_character_has_a_key() {
        for keymap in [Keymap::default(), Keymap::default().other()] {
            let mut typed = Vec::new();
            for (signs, shift) in [(false, false), (false, true), (true, false), (true, true)] {
                let page = Page { keymap, signs, shift, ..Page::default() };
                let (does, layout) = page.keys();
                let view = layout.draw(&mut Kept::default());
                assert_eq!((view.cut(), view.levels().len(), view.targets().len()), (false, 1, does.len()));
                for &(_, shown) in view.targets() {
                    let [[left, top], [right, bottom]] = shown.unwrap();
                    assert!(right - left >= 61.0 && bottom - top >= 61.0, "{shown:?}");
                    assert!(left >= -0.5 && top >= -0.5 && right <= SIZE[0] + 0.5 && bottom <= SIZE[1] + 0.5);
                }
                typed.extend(does.iter().filter_map(|does| match does {
                    Does::Types(Key::Char(c)) => Some(*c),
                    _ => None,
                }));
            }
            assert!((' '..='~').all(|c| typed.contains(&c)), "{typed:?}");
        }
    }

    /// Wherever the field is, the keys leave it in sight however the head turns, under it if they
    /// can; the look reaches them all on the panel; and they stay, unless the field comes under
    /// them.
    #[test]
    fn the_keys_stand_by_the_field() {
        let size = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
        for top in (0..=(size[1] - 62.0) as usize).map(|top| top as f32) {
            let pad = pad(top);
            assert!(!pad.covers(field(top)), "{top}");
            for point in [[0.0; 2], SIZE] {
                let gaze = towards(&pad, point);
                assert!((0..2).all(|i| (0.0..size[i]).contains(&gaze[i])), "{top}: {gaze:?}");
            }
        }
        let mut pad = pad(100.0);
        assert!(pad.middle[1] > 162.0);
        for (now, stays) in [(Some(field(120.0)), false), (None, true), (Some(field(0.0)), true)] {
            let was = pad.middle;
            pad.keep_up(&View::default(), now);
            assert_eq!((pad.middle == was, pad.page.covered), (stays, now.is_none()));
        }
    }

    /// While something is over the field they say so, and what shows it, in a line that fits.
    #[test]
    fn what_came_over_the_field_is_told() {
        let line = "Something came over the field. Done shows it.";
        let line: Vec<_> = panels::quads(line, 1.0, [0.0; 2], Role::Text.color()).map(|quad| quad.uv).collect();
        let mut pad = pad(100.0);
        for shown in [Some(field(100.0)), None, Some(field(100.0))] {
            pad.keep_up(&View::default(), shown);
            let ink: Vec<_> = pad.view.levels()[0].ink.iter().map(|quad| quad.uv).collect();
            let told = ink.windows(line.len()).any(|ink| ink == line);
            assert_eq!((told, pad.view.cut()), (shown.is_none(), false));
        }
    }

    /// They are in front of what they are over, and of them the key looked at, but nothing nearer
    /// than is pleasant.
    #[test]
    fn the_keys_are_in_front_but_not_too_near() {
        for (on, is) in [(0.0, 2.7), (5.4, 8.1), (8.4, 9.5), (9.5, 9.5)] {
            let mut pad = pad(100.0);
            pad.show(Page { on, ..Page::default() });
            pad.look(Some(at(&pad, "g")));
            let surfaces = pad.level(0).surfaces;
            let heights: Vec<_> = surfaces.iter().map(|&(_, height)| height).collect();
            let most = heights.iter().copied().fold(0.0, f32::max);
            assert!((heights[0] - is).abs() < 1e-4 && most <= 9.5, "{on}: {heights:?}");
            assert!(on > 5.4 || most > heights[0] + 1.0, "{on}: {heights:?}");
        }
    }

    /// A press that misses the outer keys, on any side, is still theirs up to a key's width beyond
    /// their surface, but presses none, and changes nothing.
    #[test]
    fn a_near_miss_presses_nothing() {
        let mut pad = pad(100.0);
        pad.press(at(&pad, "Shift"));
        for (i, side, out) in [(0, 0.0, -1.0), (0, SIZE[0], 1.0), (1, 0.0, -1.0), (1, SIZE[1], 1.0)] {
            for (far, holds) in [(MARGIN + 6.0, true), (MARGIN + 77.0, true), (MARGIN + 79.0, false)] {
                let mut point = SIZE.map(|side| side / 2.0);
                point[i] = side + out * far;
                let gaze = towards(&pad, point);
                assert_eq!((pad.holds(gaze), pad.press(gaze)), (holds, None), "{point:?}");
                assert!(pad.page.shift);
            }
        }
    }

    /// Each key types what is written on it.
    #[test]
    fn a_key_types_its_label() {
        let mut pad = pad(100.0);
        for signs in [false, true] {
            pad.show(Page { signs, ..pad.page.clone() });
            let characters = if signs { "1234567890-=[];'`\\,./" } else { "abcdefghijklmnopqrstuvwxyz" };
            for c in characters.chars() {
                let [glyph] = panels::quads(c.encode_utf8(&mut [0; 4]), 1.0, [0.0; 2], Role::Text.color())
                    .map(|quad| quad.uv)
                    .collect::<Vec<_>>()[..]
                else {
                    panic!("{c} is not one glyph")
                };
                let ink = pad.view.levels()[0].ink.iter().find(|quad| quad.uv == glyph).unwrap();
                let middle = std::array::from_fn(|i| (ink.rect[0][i] + ink.rect[1][i]) / 2.0);
                assert_eq!(pad.press(towards(&pad, middle)), Some(Key::Char(c)));
            }
        }
    }

    /// Between two keys the nearest has the ring, and keeps it a little into the next; where no
    /// key is near, none has.
    #[test]
    fn the_nearest_key_is_looked_at() {
        let mut pad = pad(100.0);
        let [_, top] = middle(&pad, "q");
        for y in (top as usize..SIZE[1] as usize + 20).step_by(7) {
            for x in (100..SIZE[0] as usize - 100).step_by(7) {
                pad.look(Some(towards(&pad, [x as f32, y as f32])));
                assert!(pad.kept.focus().is_some(), "{x} {y}");
            }
        }
        let (f, g) = (middle(&pad, "f"), middle(&pad, "g"));
        let mut on = |part: f32| {
            pad.look(Some(towards(&pad, [f[0] + part * (g[0] - f[0]), f[1]])));
            pad.kept.focus()
        };
        let (on_f, late, on_g, back) = (on(0.0), on(0.55), on(0.8), on(0.45));
        assert!(on_f == late && on_f != on_g && on_g == back);
        pad.look(Some(towards(&pad, [SIZE[0] / 2.0, 20.0])));
        assert!(pad.kept.focus().is_none(), "over the keys");
    }
}
