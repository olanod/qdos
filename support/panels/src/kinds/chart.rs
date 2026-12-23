//! `s4.chart`: its series as lines, on a grid with values; the first as bars, with their
//! values, or a grid where they have no room; or the first as a line alone, a sparkline, as
//! large as a text's line, whose name is dropped: what is beside it says what it is. Over
//! the others are the names of their series, each with its mark if there are several.
//!
//! S4 has no names for points, no units, and nothing to press.

use s4_protocol::{Value, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, FlexWrap, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Tree, What},
    view::plot::{Form, Plot, Series, Shape},
};

/// How high a chart's plot is and how wide a sparkline, with nothing to say so, in lines and
/// in `ch`.
const HIGH: f32 = 8.0;
const SPARK: f32 = 16.0;
/// What is between the names, in `ch`, and between them and the plot, in lines.
const GAP: f32 = 2.0;
const ABOVE: f32 = 0.4;
/// The largest value S4 lets a point have.
const MOST: f64 = 1e6;

impl Tree {
    pub(super) fn chart(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let form = match node.text("kind") {
            Some("bar") => Form::Bars,
            Some("sparkline") => Form::Bare,
            _ => Form::Lines,
        };
        let shown = if form == Form::Lines { usize::MAX } else { 1 };
        let (names, series): (Vec<_>, Vec<_>) = (0..).zip(node.list("series")).take(shown).map(read).unzip();
        let size = SMALL * em;
        let (wide, high) = if form == Form::Bare { (SPARK, 1.0) } else { (WIDE, HIGH) };
        let whole =
            Style { flex_direction: FlexDirection::Column, gap: gap(0.0, ABOVE * line), ..self.style(node.layout, at) };
        let whole = Style { min_size: Size::zero(), ..whole };
        let inside = self.add(Item::new(Some(node.id), ROOM), whole, at)?;
        if form != Form::Bare && names.iter().any(|name| !name.is_empty()) {
            let row =
                Style { flex_wrap: FlexWrap::Wrap, gap: gap(GAP * ch, 0.0), flex_shrink: 0.0, ..Style::default() };
            let row = self.group(row, inside)?;
            for (name, series) in names.into_iter().zip(&series) {
                let style =
                    Style { gap: gap(ICON_GAP * em, 0.0), align_items: Some(AlignItems::CENTER), ..Style::default() };
                let entry = self.group(style, row)?;
                if shown > 1 && node.list("series").len() > 1 {
                    let mark = Series { points: vec![0.0], role: series.role, shape: series.shape };
                    self.icon(What::Plot(Plot { form: Form::Bare, series: vec![mark], size }), size, entry)?;
                }
                let name = self.text(name, size, Role::Muted);
                self.add(Item::new(None, name), Style::default(), entry)?;
            }
        }
        // As wide as there is room, and as high.
        let high = Size { width: Dimension::auto(), height: Dimension::length(high * line) };
        let across = Style { size: high, min_size: Size::zero(), flex_grow: 1.0, ..Style::default() };
        let across = self.group(across, inside)?;
        let wide = Size { width: Dimension::length(wide * ch), height: Dimension::auto() };
        let style = Style { size: wide, min_size: Size::zero(), flex_grow: 1.0, ..Style::default() };
        self.add(Item::new(None, What::Plot(Plot { form, series, size })), style, across).map(drop)
    }
}

/// The name of a chart's series, the `nth`, and its points: marked otherwise than its
/// neighbours, and coloured by its tone, or else so that nine in a row differ.
fn read((nth, series): (usize, &Value)) -> (&str, Series) {
    let get = |name| if let Value::Map(series) = series { series.get(name) } else { None };
    let text = |name| if let Some(Value::Text(text)) = get(name) { text } else { "" };
    let points = if let Some(Value::Array(points)) = get("points") { points.as_slice() } else { &[] };
    let points = points.iter().filter_map(|point| match point {
        Value::Float(point) => Some(point.get().clamp(-MOST, MOST) as f32),
        _ => None,
    });
    let shape = match nth % 3 {
        0 => Shape::Disc,
        1 => Shape::Square,
        _ => Shape::Ring,
    };
    let role = match (nth + nth / 3) % 3 {
        0 => Role::Accent,
        1 => Role::Text,
        _ => Role::Muted,
    };
    let role = toned(text("tone")).map_or(role, |(_, role)| role);
    (text("label"), Series { points: points.collect(), role, shape })
}

#[cfg(test)]
mod tests {
    use s4_protocol::CrossAlign;
    use s4_rui::{ChartKind, ChartSeries, Node, Tone, view};

    use super::*;
    use crate::{Layout, Quad, ROUND, Rect, View, view::testing::*};

    fn chart(kind: ChartKind, series: &[&[f32]]) -> Node<()> {
        let series = (0..).zip(series).map(|(n, points)| ChartSeries::new(format!("Bed {n}"), points.to_vec()));
        view::chart(kind, series.collect())
    }

    /// The solid quads of `view` in the colour of `role`, from left to right.
    fn solid(view: &View, role: Role) -> Vec<Rect> {
        let quads = level(view).solid.iter().filter(|quad| quad.color == role.color());
        quads.map(|quad| quad.rect).collect()
    }

    /// The slanting lines of `view` in the colour of `role`: where each starts and ends, from
    /// left to right.
    fn lines(view: &View, role: Role) -> Vec<[[f32; 2]; 2]> {
        let slants = |quad: &&Quad| quad.color == role.color() && quad.slant != [0.0; 2];
        let ends = |quad: &Quad| {
            let ([[left, top], [right, bottom]], [right_by, down_by]) = (quad.rect, quad.slant);
            if down_by != 0.0 {
                let middle = (top + bottom) / 2.0;
                [[left, middle], [right, middle + down_by]]
            } else {
                let middle = (left + right) / 2.0;
                let ends = [[middle, top], [middle + right_by, bottom]];
                if right_by > 0.0 { ends } else { [ends[1], ends[0]] }
            }
        };
        level(view).ink.iter().filter(slants).map(ends).collect()
    }

    /// Bars stand on zero, or hang from it, each as long as its value; and each says it where
    /// there is room.
    #[test]
    fn bars_are_as_long_as_their_values() {
        let (_, _, view) = shown(chart(ChartKind::Bar, &[&[2.0, -1.0, 4.0]]));
        let [a, b, c] = solid(&view, Role::Accent)[..] else { panic!("{view:?}") };
        let long = |[[_, top], [_, bottom]]: Rect| bottom - top;
        assert!(near(long(a), 2.0 * long(b)) && near(long(c), 2.0 * long(a)), "{a:?} {b:?} {c:?}");
        assert!(near(a[1][1], b[0][1]) && near(a[1][1], c[1][1]));
        assert!(a[1][0] < b[0][0] && b[1][0] < c[0][0]);
        // A glyph each, but two for −1, over its bar, or under it.
        let values: Vec<Rect> =
            level(&view).ink.iter().filter(|quad| quad.color == Role::Text.color()).map(|quad| quad.rect).collect();
        let [over_a, minus, one, over_c] = values[..] else { panic!("{values:?}") };
        let middle = |[[left, top], [right, bottom]]: Rect| [(left + right) / 2.0, (top + bottom) / 2.0];
        assert!(middle(over_a)[1] < a[0][1] && middle(over_c)[1] < c[0][1] && middle(one)[1] > b[1][1]);
        assert!(
            [(over_a, a), (minus, b), (one, b), (over_c, c)]
                .iter()
                .all(|(value, bar)| (bar[0][0]..bar[1][0]).contains(&middle(*value)[0]))
        );
    }

    /// Lines go from point to point, all over the same places, and higher for more: between
    /// the lines of a grid.
    #[test]
    fn lines_go_through_their_points() {
        let (_, _, view) = shown(chart(ChartKind::Line, &[&[1.0, 3.0, 2.0], &[2.0, 1.0, 9.0]]));
        let [[a, b], [c, d]] = lines(&view, Role::Accent)[..] else { panic!("{view:?}") };
        assert!(near(b[0], c[0]) && near(b[1], c[1]) && near(b[0] - a[0], d[0] - c[0]), "{a:?} {b:?} {c:?} {d:?}");
        assert!((a[1] - b[1] - 2.0 * (d[1] - b[1])).abs() < 0.1);
        let [[from, _], _] = lines(&view, Role::Text)[..] else { panic!("{view:?}") };
        assert!(near(from[0], a[0]) && (from[1] - d[1]).abs() < 0.1);
        let grid = solid(&view, Role::Raised);
        let [zero] = solid(&view, Role::Line)[..] else { panic!("{view:?}") };
        assert!((1..4).contains(&grid.len()) && grid.iter().any(|line| line[1][1] < b[1]));
        assert!(zero[0][1] > a[1] && grid.iter().all(|line| line[1][1] < zero[0][1]));

        let steep: Vec<f32> = (0..60).map(|n| (n * 7 % 11) as f32).collect();
        let (_, _, view) = shown(chart(ChartKind::Line, &[&steep]));
        let lines = lines(&view, Role::Accent);
        assert_eq!(lines.len(), 59);
        let meet = |[[_, a], [b, _]]: [[[f32; 2]; 2]; 2]| (a[0] - b[0]).abs() < 0.1 && (a[1] - b[1]).abs() < 0.1;
        assert!(lines.windows(2).all(|pair| meet([pair[0], pair[1]])), "{lines:?}");
    }

    /// Series of the same tone are told apart by their marks, on the lines and by the names;
    /// one alone has none by its name, and a sparkline no name.
    #[test]
    fn series_are_told_apart() {
        let marks = |kind, names: &[&str]| {
            let series = names.iter().map(|&name| ChartSeries::new(name, vec![1.0, 2.0]).tone(Tone::Success)).collect();
            let layout = laid_out(&document(view::chart(kind, series)));
            let mut shapes = Vec::new();
            for item in &layout.items {
                match &item.what {
                    What::Plot(plot) => shapes.push(plot.series.iter().map(|series| series.shape).collect()),
                    What::Text(text) => assert!(names.contains(&&*text.text)),
                    _ => {}
                }
            }
            (shapes, layout.items.iter().filter(|item| item.what.text().is_some()).count())
        };
        let [disc, square, ring] = [Shape::Disc, Shape::Square, Shape::Ring];
        let three = vec![vec![disc], vec![square], vec![ring], vec![disc, square, ring]];
        assert_eq!(marks(ChartKind::Line, &["Oak", "Birch", "Yew"]), (three, 3));
        assert_eq!(marks(ChartKind::Line, &["Oak"]), (vec![vec![disc]], 1));
        assert_eq!(marks(ChartKind::Sparkline, &["Oak"]), (vec![vec![disc]], 0));
    }

    /// A chart takes the width there is, and the height the app gives it; and one in a row
    /// has some of its own.
    #[test]
    fn a_chart_has_its_room() {
        let plot = |root: Node<()>| {
            let layout = laid_out(&document(root));
            layout.items.iter().rev().find(|item| matches!(item.what, What::Plot(_))).unwrap().rect
        };
        let line = || chart(ChartKind::Line, &[&[1.0, 2.0]]);
        let [[left, _], [right, bottom]] = plot(view::column().child(line().height_units(5.0)).into());
        assert!(near(left, 0.0) && near(right, WIDTH) && near(bottom, 5.0 * LINE));
        let [[left, _], [right, _]] = plot(view::row().text("Water").child(line()).text("Now").into());
        assert!(near(right - left, WIDE * 16.0), "{left} {right}");
        let [[_, top], [_, bottom]] = plot(view::column().child(chart(ChartKind::Sparkline, &[&[1.0, 2.0]])).into());
        assert!(near(bottom - top, LINE));
        // It grows with its row, as any chart does.
        let beside = view::row().child(chart(ChartKind::Sparkline, &[&[1.0, 2.0]])).button("Water", ());
        let [[_, top], [_, bottom]] = plot(view::column().child(beside).into());
        assert!(near(bottom - top, ROW));
        // Three give way for what is under them, and a narrow one has no labels.
        let three = [(); 3].map(|()| line()).into_iter().fold(view::column(), |column, line| column.child(line));
        let layout = laid_out(&document(three.button("Under them", ())));
        assert!(rect_of(&layout, "Under them")[1][1] <= HEIGHT);
        let narrow = |width| {
            let chart = chart(ChartKind::Line, &[&[1e6, 5e5]]).width_units(width);
            solid(&shown(view::column().align(CrossAlign::Start).child(chart)).2, Role::Raised).len()
        };
        assert!(narrow(8.0) == 0 && narrow(30.0) > 0);
    }

    /// A chart over text hides it.
    #[test]
    fn a_chart_over_text_is_over_it() {
        let mut layout = laid_out(&document(view::column().text("Under it").child(chart(ChartKind::Bar, &[&[1.0]]))));
        let plot = layout.items.iter_mut().find(|item| matches!(item.what, What::Plot(_))).unwrap();
        plot.content[0] = [0.0; 2];
        assert!(solid(&drawn(&layout, None), Role::Accent).is_empty());
    }

    /// Whatever its values, and however little room it has, a chart is drawn whole, and within
    /// that room, scrolled or not.
    #[test]
    fn any_values_are_drawn() {
        let wild: Vec<f32> = (0..4096).map(|n| if n % 3 == 0 { 1e6 } else { n as f32 * -200.0 }).collect();
        let same = [5.0; 40];
        let tiny = [1e-30, 2e-30, 0.0];
        let cases: [&[&[f32]]; 8] =
            [&[], &[&[]], &[&[7.0]], &[&[0.0]], &[&same], &[&tiny], &[&wild[..]; 16], &[&[], &[3.0], &same]];
        for kind in [ChartKind::Line, ChartKind::Bar, ChartKind::Sparkline] {
            for series in cases {
                for high in [0.0, 0.5, 1.0, 2.5, 4.0, 10.0] {
                    let (_, _, view) = shown(view::column().child(chart(kind, series).height_units(high)));
                    // But for as many lines as may be, all up and down the panel, which are
                    // more ink than a view has.
                    let full = kind == ChartKind::Line && series.len() == 16;
                    assert!(!view.cut() || full, "{kind:?} {high} {}", series.len());
                    assert_in_panel(&view);
                }
                // Its top out of the panel, and then its bottom.
                let tall = || chart(kind, series).height_units(14.0);
                let scroll = view::scroll().button("Over it", ()).child(tall()).button("Under it", ());
                let layout = laid_out(&document(scroll));
                for button in ["Over it", "Under it"] {
                    assert_in_panel(&drawn(&layout, around(&layout, button).target()));
                }
            }
        }
    }

    /// Of more points than there is room for, those marked are still on their line.
    #[test]
    fn marks_are_on_their_line() {
        let noise = |by: usize| (0..4096).map(|n| (n * by % 101) as f32).collect::<Vec<_>>();
        let (_, _, view) = shown(chart(ChartKind::Line, &[&noise(37), &noise(61)]));
        let lines = lines(&view, Role::Accent);
        let discs = level(&view).ink.iter().filter(|quad| quad.uv == ROUND && quad.color == Role::Accent.color());
        let middles: Vec<_> =
            discs.map(|Quad { rect: [from, to], .. }| [0, 1].map(|k| (from[k] + to[k]) / 2.0)).collect();
        assert!(middles.len() > 5);
        let on =
            |[x, y]: [f32; 2]| lines.iter().flatten().any(|end| (end[0] - x).abs() < 0.1 && (end[1] - y).abs() < 0.1);
        // The first is its name's.
        assert!(middles[1..].iter().all(|&middle| on(middle)), "{middles:?}");
    }

    /// As many points as may be are no more quads than a view has, and bars can be told from
    /// each other.
    #[test]
    fn many_points_are_drawn() {
        let wave: Vec<f32> = (0..4096).map(|n| (n as f32 / 200.0).sin()).collect();
        for kind in [ChartKind::Line, ChartKind::Bar] {
            let view = drawn(&Layout::new(&document(chart(kind, &[&wave[..]; 16])), SHELL), None);
            assert!(!view.cut());
            assert!(solid(&view, Role::Accent).iter().all(|[[left, _], [right, _]]| right - left > 2.0));
        }
    }

    /// Its values, its names and its lines can be read, whatever their tones.
    #[test]
    fn a_chart_can_be_read() {
        let series = |tone| ChartSeries::new("Bed", vec![1.0, 4.5, 2.25]).tone(tone);
        for kind in [ChartKind::Line, ChartKind::Bar, ChartKind::Sparkline] {
            assert_readable(view::chart(kind, TONES.map(series).to_vec()));
        }
        assert_readable(view::card().body(view::chart(ChartKind::Line, vec![series(Tone::Warn)])).build());
    }

    /// A line that lies on one of the grid is still seen, whatever its tone.
    #[test]
    fn a_line_is_seen_on_the_grid() {
        for tone in TONES {
            let series = ChartSeries::new("Bed", vec![1.0, 2.0, 2.0, 3.0]).tone(tone);
            let (_, _, view) = shown(view::chart(ChartKind::Line, vec![series]));
            let flat = |quad: &&Quad| quad.slant == [0.0; 2] && quad.rect[1][0] - quad.rect[0][0] > 100.0;
            let line = level(&view).ink.iter().find(flat).unwrap();
            let y = (line.rect[0][1] + line.rect[1][1]) / 2.0;
            let grid = level(&view).solid.iter().rfind(|quad| (quad.rect[0][1]..quad.rect[1][1]).contains(&y));
            let ground = grid.unwrap().color;
            assert_ne!(ground, Role::Panel.color());
            assert!(contrast(line.color, ground) >= 3.0, "{tone:?} on {ground:?}");
        }
    }
}
