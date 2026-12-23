//! `s4.slider`: a track of cells between a − and a +, each of which lights or puts out one.
//! A press goes one `step`, or as many as there are in a twentieth of the way: a gaze
//! presses once at a time, and is not to press a hundred times. The values between are for
//! the keys, whose ↑ and ↓ go one `step`. Nothing is lit at the least value, unless it is
//! above 0 and there is a cell for each: at 5, from 1 to 8, five are.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, Style};

use super::{HAIRLINE, Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::Step,
};

/// The most cells a track has. It is as wide as a bar whatever they are, so that those of
/// a form end together.
const CELLS: u8 = 20;
/// What is between two cells, in `ch`, and how high one is, in lines.
const CELL_GAP: f32 = 0.25;
const CELL_HEIGHT: f32 = 0.5;

impl Tree {
    pub(super) fn slider(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let disabled = node.flag("disabled") == Some(true);
        let [value, min, max, step] = ["value", "min", "max", "step"].map(|name| node.number(name).unwrap_or_default());
        let way = (max - min).max(0.0);
        let least = way / f64::from(CELLS);
        let every = if step > 0.0 { (least / step - Step::NEAR).ceil().max(1.0) * step } else { least };
        // The last may be a shorter step than the others.
        let steps = ((way / every - Step::NEAR).ceil() as u8).min(CELLS);
        // The least value has a cell too, always lit, if it is above 0 and there is one for each.
        let first = if min > 0.0 && every == step && steps < CELLS { 0 } else { 1 };
        let last = steps.max(1);
        let fine = Some(if step > 0.0 { step } else { every });
        let step = Step { by: "s4.value", min, max, every, fine, whole: false };
        let root = Item { value: Some((step.by, Some(value))), ..Item::new(Some(node.id), ROOM) };
        // Its cells are no narrower than a line.
        let narrowest = f32::from(last - first + 1) * (HAIRLINE + CELL_GAP * ch);
        let inside = self.add(root, self.stepped_row(narrowest, node.layout, at), at)?;
        self.stepped(node.id, step, [Icon::Minus, Icon::Plus], disabled, inside, |tree| {
            let mut style = Style { gap: gap(CELL_GAP * ch, 0.0), ..Style::default() };
            style.min_size.width = Dimension::length(0.0);
            style.size.width = Dimension::length(WIDE * ch);
            let track = tree.group(style, inside)?;
            let look = |role| What::Box(Surface { fill: Some(role), border: None, radius: CELL_HEIGHT / 4.0 * line });
            let [unlit, lit] = [Role::Line, if disabled { Role::Faint } else { Role::Accent }].map(look);
            let mut style = Style { flex_grow: 1.0, ..Style::default() };
            style.size.height = Dimension::length(CELL_HEIGHT * line);
            (first..=last).try_for_each(|stop| {
                let [from, to] = [f64::from(stop) - 1.0, f64::from(stop)].map(|stop| (min + stop * every).min(max));
                let cell = Item::turned(unlit.clone(), lit.clone(), (from + to) / 2.0..=f64::INFINITY);
                tree.add(cell, style.clone(), track).map(drop)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{UiEvent, Value};
    use s4_rui::{Node, view};

    use super::*;
    use crate::{Kept, Key, Part, Target, View, view::testing::*};

    fn slider(value: f64, max: f64, step: f64) -> Used<f64> {
        slider_from(0.0, value, max, step)
    }

    fn slider_from(min: f64, value: f64, max: f64, step: f64) -> Used<f64> {
        Used::new(move || -> Node<f64> { view::slider(min, max, value, step, |value| value) })
    }

    /// How many cells are lit.
    fn lit(view: &View) -> usize {
        discs(view, Role::Accent)
    }

    /// − and + go down and up a step from what the slider shows, whether or not the app has
    /// confirmed it, and light or put out a cell. At an end nothing is sent, though what was
    /// pressed is still a target.
    #[test]
    fn a_press_goes_a_step() {
        let [less, more] = [0, 1];
        let mut app = slider(0.4, 1.0, 0.2);
        assert_eq!(lit(&app.view()), 2);
        for (target, value, cells) in [(more, 0.6, 3), (more, 0.8, 4), (less, 0.6, 3), (more, 0.8, 4), (more, 1.0, 5)] {
            let sent = app.press(target).unwrap();
            assert!((sent - value).abs() < 1e-9, "{sent} {value}");
            assert_eq!(lit(&app.view()), cells);
        }
        assert_eq!((app.press(more), lit(&app.view()), app.view().targets().len()), (None, 5, 2));
    }

    /// The whole way is no more than 20 presses, on multiples of the step; a value between
    /// them goes to the next one, and the ends are reached though no step falls on them.
    #[test]
    fn small_steps_are_taken_many_at_a_time() {
        let [less, more] = [0, 1];
        let mut app = slider(63.0, 100.0, 1.0);
        assert_eq!([more, more, less].map(|target| app.press(target)), [65.0, 70.0, 65.0].map(Some));
        let mut app = slider(0.0, 10.0, 3.0);
        for (nth, value) in [Some(3.0), Some(6.0), Some(9.0), Some(10.0), None].into_iter().enumerate() {
            assert_eq!((lit(&app.view()), app.press(more)), (nth, value));
        }
        assert_eq!((app.press(less), app.press(less)), (Some(9.0), Some(6.0)));
        let mut app = slider(0.0, 1.0, 0.0);
        assert_eq!((0..30).map_while(|_| app.press(more)).count(), 20);
    }

    /// ↑ and ↓ go one step on either of them, to the values that a press goes past.
    #[test]
    fn the_keys_reach_every_value() {
        let document = document(view::slider(0.0, 100.0, 63.0, 1.0, |_| ()));
        let (layout, store) = (laid_out(&document), stored(&document, 1, 0));
        for part in [Part::Less, Part::More] {
            let mut kept = Kept::default();
            let target = Some(Target { node: document.root.id, part });
            let mut sent = |key| {
                let view = redrawn(&layout, target, &mut kept);
                let event = layout.key(&view, &mut kept, key).unwrap();
                kept.sent(&event, 1, &store);
                assert_eq!(kept.focus(), target);
                let UiEvent::Action { value, .. } = event else { panic!("{event:?}") };
                value
            };
            assert_eq!(
                [Key::Up, Key::Up, Key::Down].map(&mut sent),
                [64.0, 65.0, 64.0].map(|to| Value::float(to).unwrap())
            );
        }
    }

    /// In a scroll too ↑ and ↓ go a step and scroll nothing, but once the slider is scrolled
    /// away they scroll, and send nothing.
    #[test]
    fn the_keys_step_only_what_shows() {
        let slider = view::slider(0.0, 100.0, 63.0, 1.0, |_| ());
        let (layout, mut kept, view) = shown(more_lines(view::scroll().child(slider), 60));
        let scroll = layout.items[0].node.unwrap();
        kept.focus_on(Some(view.targets()[1].0));
        assert!(layout.key(&view, &mut kept, Key::Down).is_some());
        assert_eq!(scrolled(&layout, &kept, scroll), 0.0);
        typed(&layout, &mut kept, &[Key::PageDown; 2]);
        let before = scrolled(&layout, &kept, scroll);
        typed(&layout, &mut kept, &[Key::Down]);
        assert!(scrolled(&layout, &kept, scroll) > before);
    }

    /// The user's value shows until the app has answered the last press, and then the app's:
    /// here it refuses them all.
    #[test]
    fn a_press_shows_until_the_app_answers() {
        let mut app = slider(1.0, 5.0, 1.0);
        assert_eq!([1; 3].map(|more| app.press(more)), [2.0, 3.0, 4.0].map(Some));
        assert_eq!([2, 3].map(|events| (app.refuse(events), lit(&app.view())).1), [4, 1]);
        assert_eq!(app.press(1), Some(2.0));
    }

    /// From 1, as many cells are lit as the value says, if there is one for each; of more
    /// values, as much as the value is of the way.
    #[test]
    fn a_few_values_have_a_cell_each() {
        let [less, more] = [0, 1];
        let mut app = slider_from(1.0, 5.0, 8.0, 1.0);
        assert_eq!(lit(&app.view()), 5);
        assert_eq!([more; 4].map(|target| app.press(target)), [Some(6.0), Some(7.0), Some(8.0), None]);
        assert_eq!(lit(&app.view()), 8);
        assert_eq!((0..9).map_while(|_| app.press(less)).last(), Some(1.0));
        assert_eq!(lit(&app.view()), 1);
        assert_eq!([1.0, 100.0].map(|value| lit(&slider_from(1.0, value, 100.0, 1.0).view())), [0, 20]);
    }

    /// − and + are as far apart whatever is between them, but where there is less room: then
    /// all the cells show all the same.
    #[test]
    fn sliders_line_up() {
        let ends = |view: &View| [0, 1].map(|target| view.targets()[target].1.unwrap());
        let [few, many] = [0.5, 0.0].map(|step| ends(&slider(1.0, 1.0, step).view()));
        assert_eq!(few, many);
        // The cells not lit are a track's.
        assert_eq!(filled_with(&slider(0.0, 1.0, 0.5).layout, Role::Line).len(), 2);
        let narrow = || view::column().child(view::slider(0.0, 1.0, 1.0, 0.0, |_| ()).width_units(12.0));
        let view = Used::new(narrow).view();
        let ([less, more], [from, to]) = (ends(&view), accented(&view));
        assert!(lit(&view) == 20 && less[1][0] < from[0] && to[0] < more[0][0], "{from:?} {to:?}");
        assert!(more[1][0] < many[1][1][0] && near(more[1][0] - more[0][0], ROW), "{more:?}");
    }

    /// A disabled one has no target.
    #[test]
    fn a_disabled_slider_is_not_pressed() {
        let mut root = s4_rui::View::new(view::slider(0.0, 1.0, 0.5, 0.1, |_| ())).into_protocol();
        root.props.insert("disabled".into(), Value::Bool(true));
        let view = drawn(&laid_out(&committed(root)), None);
        assert_eq!((view.targets().len(), lit(&view)), (0, 0));
    }

    /// Numbers that make no sense, which S4 would not let through, are drawn and pressed all
    /// the same.
    #[test]
    fn senseless_numbers_are_drawn() {
        for [value, min, max, step] in [
            [0.5, 1.0, 0.0, 0.1],
            [7.0, 3.0, 3.0, 1.0],
            [0.0, f64::MIN, f64::MAX, f64::MIN_POSITIVE],
            [f64::MAX, 0.0, 1.0, f64::MAX],
            [0.0, 0.0, 1.0, -1.0],
        ] {
            let mut document = document(view::slider(0.0, 1.0, 0.0, 0.1, |_| ()));
            for (name, number) in [("value", value), ("min", min), ("max", max), ("step", step)] {
                document.root.props.insert(name.into(), Value::float(number).unwrap());
            }
            let (layout, mut kept) = (laid_out(&document), Kept::default());
            for target in [Part::Less, Part::More].map(|part| Target { node: document.root.id, part }) {
                let view = redrawn(&layout, Some(target), &mut kept);
                assert_in_panel(&view);
                for key in [Key::Enter, Key::Up, Key::Down] {
                    layout.key(&view, &mut kept, key);
                }
            }
        }
    }

    /// − and + can be read, at an end too.
    #[test]
    fn a_slider_can_be_read() {
        let column = [0.0, 0.5, 1.0].into_iter();
        assert_readable(column.fold(view::column(), |c, value| c.child(view::slider(0.0, 1.0, value, 0.1, |_| ()))));
    }
}
