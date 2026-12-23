//! `s4.chart`. A line chart is its series as lines, on a grid with values, under their names
//! and marks. A bar chart is its first series as bars, each with its value, or on a grid if
//! they have no room for theirs. A sparkline is its first series as a line alone, one line
//! high and 16 `ch` wide unless the app says otherwise, and its name is dropped: what is
//! beside it says what it is.
//!
//! S4 has no names for points, no units, and nothing to press.

use s4_protocol::{Length, Value, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, FlexWrap, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Form, Item, Metrics, Plot, Series, Shape, Tree, What},
};

/// How high a chart's plot is and how wide a sparkline, with nothing to say so, in lines and
/// in `ch`.
const HIGH: f32 = 8.0;
const SPARK: f32 = 16.0;
/// How high a chart is at least, unless the app gives it a height, and its plot under its
/// names, in lines.
const LEAST: f32 = 3.0;
const LEAST_PLOT: f32 = 1.0;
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
        let (wide, high, least) = if form == Form::Bare { (SPARK, 1.0, 0.0) } else { (WIDE, HIGH, LEAST_PLOT) };
        let mut whole = Style {
            flex_direction: FlexDirection::Column,
            gap: gap(0.0, ABOVE * line),
            min_size: Size::zero(),
            ..self.style(node.layout, at)
        };
        if node.layout.height == Length::Auto {
            whole.min_size.height = Dimension::length(high.min(LEAST) * line);
        }
        let inside = self.add(Item::new(Some(node.id), What::Clip), whole, at)?;
        if form != Form::Bare && names.iter().any(|name| !name.is_empty()) {
            let row = Style {
                flex_wrap: FlexWrap::Wrap,
                gap: gap(GAP * ch, 0.0),
                min_size: Size::zero(),
                ..Style::default()
            };
            let row = self.add(Item::new(None, What::Clip), row, inside)?;
            for (name, one) in names.into_iter().zip(&series) {
                let style =
                    Style { gap: gap(ICON_GAP * em, 0.0), align_items: Some(AlignItems::CENTER), ..Style::default() };
                let entry = self.group(style, row)?;
                if series.len() > 1 {
                    let mark = Series { points: vec![0.0], role: one.role, shape: one.shape };
                    self.icon(What::Plot(Plot { form: Form::Bare, series: vec![mark], size }), size, entry)?;
                }
                let name = self.text(name, size, Role::Muted);
                self.add(Item::new(None, name), Style::default(), entry)?;
            }
        }
        // As wide as there is room, and as high; where there is little, it gives way before the
        // names do, down to its least.
        let across = Style {
            size: Size { width: Dimension::auto(), height: Dimension::length(high * line) },
            min_size: Size::from_lengths(0.0, least * line),
            flex_grow: 1.0,
            flex_shrink: 1e3,
            ..Style::default()
        };
        let across = self.group(across, inside)?;
        let style = Style {
            size: Size { width: Dimension::length(wide * ch), height: Dimension::auto() },
            min_size: Size::zero(),
            flex_grow: 1.0,
            ..Style::default()
        };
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
    let role = tone_of(text("tone")).map_or(role, |(_, role)| role);
    (text("label"), Series { points: points.collect(), role, shape })
}

#[cfg(test)]
mod tests {
    use s4_protocol::{CrossAlign, Viewport};
    use s4_rui::{ChartKind, ChartSeries, Node, Tone, view};

    use super::*;
    use crate::{Kept, Layout, Level, Quad, ROUND, Rect, SOLID, View, kept::Scrolled, view::testing::*};

    fn chart(kind: ChartKind, series: &[&[f32]]) -> Node<()> {
        let series = (0..).zip(series).map(|(n, points)| ChartSeries::new(format!("Bed {n}"), points.to_vec()));
        view::chart(kind, series.collect())
    }

    /// The solid quads of `view` in the colour of `role`, from left to right.
    fn solid(view: &View, role: Role) -> Vec<Rect> {
        let quads = level(view).solid.iter().filter(|quad| quad.color == role.color());
        quads.map(|quad| quad.rect).collect()
    }

    /// The lines between points on `level`: each, and where it starts and ends, from left to
    /// right.
    fn strokes(level: &Level) -> impl Iterator<Item = (&Quad, [[f32; 2]; 2])> {
        level.ink.iter().filter_map(|quad| {
            let &Quad { rect, slant: [right_by, down_by], uv: [from, to], .. } = quad;
            let [[left, top], [right, bottom]] = rect;
            let [middle_x, middle_y] = [(left + right) / 2.0, (top + bottom) / 2.0];
            // Only a line is a single column of the atlas, or a single row.
            let ends = match [from[0] == to[0], from[1] == to[1]] {
                [true, false] => [[left, middle_y], [right, middle_y + down_by]],
                [false, true] if right_by < 0.0 => [[middle_x + right_by, bottom], [middle_x, top]],
                [false, true] => [[middle_x, top], [middle_x + right_by, bottom]],
                _ => return None,
            };
            Some((quad, ends))
        })
    }

    fn lines(view: &View, role: Role) -> Vec<[[f32; 2]; 2]> {
        strokes(level(view)).filter(|(quad, _)| quad.color == role.color()).map(|(_, ends)| ends).collect()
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
        // A line shows where zero is.
        let [[[_, over], [_, under]]] = solid(&view, Role::Line)[..] else { panic!("{view:?}") };
        assert!((over..under).contains(&a[1][1]));
        let (_, _, above) = shown(chart(ChartKind::Bar, &[&[4.0, 5.0]]));
        let [four, five] = solid(&above, Role::Accent)[..] else { panic!("{above:?}") };
        assert!(near(5.0 * long(four), 4.0 * long(five)), "{four:?} {five:?}");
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
        let meet = |[[_, a], [b, _]]: &[[[f32; 2]; 2]; 2]| (a[0] - b[0]).abs() < 0.1 && (a[1] - b[1]).abs() < 0.1;
        assert!(lines.array_windows().all(meet), "{lines:?}");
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
        // Three give way for what is under them.
        let three = [(); 3].map(|()| line()).into_iter().fold(view::column(), |column, line| column.child(line));
        let layout = laid_out(&document(three.button("Under them", ())));
        assert!(rect_of(&layout, "Under them")[1][1] <= HEIGHT);
    }

    /// A chart with no height of its own keeps some. What it has no room for isn't drawn over
    /// what is next, and the view says so; its values keep some room beside its names.
    #[test]
    fn a_chart_keeps_to_its_room() {
        let plots = |layout: &Layout| -> Vec<Rect> {
            let plots = layout.items.iter().filter(|item| matches!(item.what, What::Plot(_)));
            plots.map(|item| item.rect).filter(|[[left, _], [right, _]]| right - left > 100.0).collect()
        };
        let bed = |n| ChartSeries::new(format!("The bed by the wall, number {n}"), vec![1.0, 2.0]);
        let many = || view::chart(ChartKind::Line, (0..16).map(bed).collect());
        let (layout, _, view) = shown((0..3).fold(view::column(), |column, _| column.child(many())));
        assert!(view.cut());
        assert!(plots(&layout).iter().all(|[[_, top], [_, bottom]]| bottom - top > 0.9 * LINE));
        let names = layout.items.iter().filter(|item| item.what == What::Clip && item.node.is_none());
        assert!(names.zip(plots(&layout)).all(|(names, plot)| names.rect[1][1] < plot[0][1]));

        let line = || chart(ChartKind::Line, &[&[1.0, 2.0]]);
        let column = || (0..30).fold(view::column(), |column, _| column.child(line()));
        for root in [column(), view::scroll().child(column())] {
            let (layout, _, _) = shown(root);
            assert!(plots(&layout).iter().all(|[[_, top], [_, bottom]]| bottom - top > 1.5 * LINE));
        }

        let cut = |chart: Node<()>, high| shown(view::column().child(chart.height_units(high))).2.cut();
        let nameless = |kind| view::chart(kind, vec![ChartSeries::new("", vec![1.0])]);
        assert!(cut(nameless(ChartKind::Bar), 0.5) && cut(nameless(ChartKind::Sparkline), 0.0));
        assert!(!cut(view::chart(ChartKind::Sparkline, vec![]), 0.0));
    }

    /// Where a grid's labels would take much of a chart's width, it has none.
    #[test]
    fn a_narrow_chart_has_no_grid() {
        let grid = |width| {
            let chart = chart(ChartKind::Line, &[&[1e6, 5e5]]).width_units(width);
            solid(&shown(view::column().align(CrossAlign::Start).child(chart)).2, Role::Raised).len()
        };
        assert!(grid(8.0) == 0 && grid(30.0) > 0);
        // Nor where they would leave its line no room, though they are short: it still rises.
        let small =
            Viewport { pixel_width: VIEWPORT.pixel_width / 2, pixel_height: VIEWPORT.pixel_height / 2, ..VIEWPORT };
        for tenths in 1..80 {
            let line = view::chart(ChartKind::Line, vec![ChartSeries::new("", vec![1.0, 5.0])]);
            let line = view::column().align(CrossAlign::Start).child(line.width_units(f64::from(tenths) / 10.0));
            let view = drawn(&Layout::new(&document(line), small), None);
            let rises = |(_, [from, to]): (&Quad, [[f32; 2]; 2])| from[1] > to[1];
            assert!(view.cut() || strokes(level(&view)).any(rises), "{tenths}");
        }
    }

    /// One as wide as a mark, but for rounding, has no room for its lines: the view says so.
    #[test]
    fn a_chart_as_wide_as_a_mark_is_cut() {
        let lines = chart(ChartKind::Line, &[&[1.0, 2.0, 3.0, 4.0][..]; 3]);
        let lines = lines.width_units(0.7708968818187714).height_units(8.0);
        let page = view::column().padding(1.75000013).align(CrossAlign::Start).child(lines);
        assert!(drawn(&Layout::new(&document(page), SHELL), None).cut());
    }

    /// With no points there is nothing to see: a line alone would look like a separator.
    #[test]
    fn a_chart_of_nothing_is_empty() {
        for kind in [ChartKind::Line, ChartKind::Bar, ChartKind::Sparkline] {
            let (_, _, view) = shown(view::chart(kind, vec![ChartSeries::new("", vec![])]));
            assert_eq!(all(&view), all(&shown(view::column()).2), "{kind:?}");
        }
    }

    /// A chart over a text hides it: its bars are ink too then, which is over the solid.
    #[test]
    fn a_chart_over_text_is_over_it() {
        let solid_bars = |high| {
            // A button that is higher than its column goes on under what comes next.
            let under = view::column().button("Under it", ()).build().height_units(high);
            let (_, _, view) = shown(view::column().child(under).child(chart(ChartKind::Bar, &[&[1.0]])));
            solid(&view, Role::Accent).len()
        };
        assert_eq!([solid_bars(3.0), solid_bars(0.0)], [1, 0]);
    }

    /// The pill of a scroll hides what of a chart is under it: it is ink too then.
    #[test]
    fn a_pill_is_over_a_chart() {
        let high = chart(ChartKind::Line, &[&[1.0, 3.0, 2.0]]).height_units(20.0);
        let (_, _, view) = shown(view::scroll().child(high));
        let pill = |quad: &Quad| quad.color == Role::Border.color();
        assert!(level(&view).ink.iter().any(pill) && !level(&view).solid.iter().any(pill));
    }

    /// Under a dialog all of a chart is dimmed, and in one it is as bright as on the panel.
    #[test]
    fn a_chart_under_a_dialog_is_dimmed() {
        let lines = || chart(ChartKind::Line, &[&[1.0, 3.0, 2.0], &[2.0, 1.0, 9.0], &[4.0, 4.0, 5.0]]);
        let page = || view::column().child(lines()).child(chart(ChartKind::Bar, &[&[1.0, 2.0]]));
        let colors = |level: &Level| level.solid.iter().chain(&level.ink).map(|quad| quad.color).collect::<Vec<_>>();
        let (_, _, alone) = shown(page());
        let (_, _, view) = shown(page().child(view::dialog().body(lines()).build()));
        let [under, dialog] = view.levels() else { panic!("{view:?}") };
        let dimmed: Vec<_> = colors(level(&alone)).into_iter().map(|[r, g, b, a]| [r / 3, g / 3, b / 3, a]).collect();
        assert_eq!(colors(under), dimmed);
        let of = |level| strokes(level).map(|(quad, _)| quad.color).collect::<Vec<_>>();
        assert!(of(dialog).len() == 6 && of(dialog) == of(level(&alone)));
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
                    // But where it has next to no room, and for as many lines as may be, all up
                    // and down the panel, which are more ink than a view has.
                    let full = kind == ChartKind::Line && series.len() == 16;
                    assert!(!view.cut() || full || high < 4.0, "{kind:?} {high} {}", series.len());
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

    /// A line is as thick whichever way it goes, and only where the scroll it is in shows it.
    #[test]
    fn a_line_is_as_thick_all_along() {
        let points = [1.0, 9.0, 8.0, 2.0, 2.0, 3.5];
        // A quad covers as much however it slants.
        let thick = |(quad, [from, to]): (&Quad, [[f32; 2]; 2])| {
            let [[left, top], [right, bottom]] = quad.rect;
            (right - left) * (bottom - top) / (to[0] - from[0]).hypot(to[1] - from[1])
        };
        let (_, _, view) = shown(chart(ChartKind::Line, &[&points]));
        let widths: Vec<f32> = strokes(level(&view)).map(thick).collect();
        assert!(widths.len() == 5 && widths.iter().all(|&wide| near(wide, widths[0])), "{widths:?}");

        for high in [0.15, 3.0] {
            let scroll = view::scroll().child(chart(ChartKind::Line, &[&points])).height_units(high);
            let layout = laid_out(&document(view::column().child(scroll)));
            let node = layout.items.iter().find(|item| item.what == What::Scroll).unwrap().node.unwrap();
            for past in 0..200 {
                let mut kept = Kept::default();
                kept.scrolls.insert(node, Scrolled { past: past.into(), ..Scrolled::default() });
                let view = layout.draw(&mut kept);
                let ends = |(quad, _): (&Quad, _)| [quad.rect[0][1], quad.rect[1][1]].map(|y| [y, y + quad.slant[1]]);
                let mut ends = strokes(level(&view)).flat_map(ends).flatten();
                assert!(ends.all(|y| (0.0..=high as f32 * LINE).contains(&y)), "{high} {past}");
            }
        }
    }

    /// Of more points than there is room for, those marked are still on their line, and not
    /// where another line's are.
    #[test]
    fn marks_are_on_their_line() {
        let noise = |by: usize| (0..4096).map(|n| (n * by % 101) as f32).collect::<Vec<_>>();
        let (_, _, view) = shown(chart(ChartKind::Line, &[&noise(37), &noise(61)]));
        let marks = |role: Role, uv| -> Vec<[f32; 2]> {
            let marks = level(&view).ink.iter().filter(|quad| quad.uv == uv && quad.color == role.color());
            // The first is its name's.
            marks.skip(1).map(|Quad { rect: [from, to], .. }| [0, 1].map(|k| (from[k] + to[k]) / 2.0)).collect()
        };
        let (discs, squares) = (marks(Role::Accent, ROUND), marks(Role::Text, SOLID));
        assert!(discs.len() > 5 && squares.len() > 5);
        let lines = lines(&view, Role::Accent);
        let on =
            |[x, y]: [f32; 2]| lines.iter().flatten().any(|end| (end[0] - x).abs() < 0.1 && (end[1] - y).abs() < 0.1);
        assert!(discs.iter().all(|&disc| on(disc)), "{discs:?}");
        let apart = |disc: &[f32; 2]| squares.iter().all(|square| (disc[0] - square[0]).abs() > 12.0);
        assert!(discs.iter().all(apart), "{discs:?} {squares:?}");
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
        // Each bar of several values goes from the lowest to the highest.
        let both: Vec<f32> = (0..2000).map(|n| if n % 2 == 0 { 5.0 } else { -6.0 }).collect();
        let (_, _, view) = shown(chart(ChartKind::Bar, &[&both]));
        let zero = solid(&view, Role::Line)[0][0][1] + 1.0;
        let bars = solid(&view, Role::Accent);
        assert!(bars.iter().all(|[from, to]| (6.0 * (zero - from[1]) - 5.0 * (to[1] - zero)).abs() < 0.1));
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
            let (line, [[_, y], _]) = strokes(level(&view)).find(|(_, [from, to])| from[1] == to[1]).unwrap();
            let grid = level(&view).solid.iter().rfind(|quad| (quad.rect[0][1]..quad.rect[1][1]).contains(&y));
            let ground = grid.unwrap().color;
            assert_ne!(ground, Role::Panel.color());
            assert!(contrast(line.color, ground) >= 3.0, "{tone:?} on {ground:?}");
        }
    }
}
