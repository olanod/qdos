//! A chart's values drawn, as lines or as bars: on a grid of round values, where there is
//! room for its labels, or alone. Of lines' points closer together than [`CLOSE`], the
//! lowest and the highest of every few are drawn, and of bars the longest.

use super::*;
use crate::{CELL, DISC, LINE_HEIGHT, measure};

/// How wide a series' line is, the radius of what marks its points, and how far apart
/// marks are at least; and how wide a grid's lines are; all in pixels.
const WIDE: f32 = 3.0;
const MARK: f32 = 6.0;
const APART: f32 = 40.0;
const HAIRLINE: f32 = 2.0;
/// The most steps a grid has, how high each is at least, in lines of its labels, and the
/// most of the plot's width that these take.
const STEPS: f32 = 4.0;
const STEP: f32 = 1.1;
const LABELS: f32 = 0.3;
/// How much of its room a bar takes, and how much of it is around its value, in ems.
const BAR: f32 = 0.7;
const AROUND: f32 = 0.6;
/// How far apart points are drawn at least, in pixels, and how many of them at most, in all.
const CLOSE: f32 = 3.0;
const MAX_POINTS: usize = 1024;

/// The values of a chart.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plot {
    pub form: Form,
    pub series: Vec<Series>,
    /// The em of its labels, in pixels.
    pub size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Form {
    /// A line for each series, over each other, on a grid.
    Lines,
    /// The first series' bars, from zero: with their values, or on a grid.
    Bars,
    /// Lines alone, marked where they end.
    Bare,
}

impl Plot {
    /// The points of the series it shows.
    fn points(&self) -> impl Iterator<Item = &f32> {
        let shown = if self.form == Form::Bars { 1 } else { usize::MAX };
        self.series.iter().take(shown).flat_map(|series| &series.points)
    }
}

/// Points evenly apart, and how they look.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Series {
    pub points: Vec<f32>,
    pub role: Role,
    pub shape: Shape,
}

/// What marks points, so that series are told apart by more than their colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shape {
    Disc,
    Square,
    Ring,
}

/// Where values are drawn: `low` at the bottom of `rect`, `high` at its top.
struct Scale {
    rect: Rect,
    low: f64,
    high: f64,
}

impl Scale {
    fn y(&self, value: f64) -> f32 {
        let [[_, top], [_, bottom]] = self.rect;
        bottom - ((value - self.low) / (self.high - self.low)) as f32 * (bottom - top)
    }
}

impl Pen {
    /// Draws `plot` in `rect`, on what is filled with `ground`: a line at its bottom if it
    /// has no points, and nothing where not even a mark fits. None once the view is full.
    pub(super) fn plot(&mut self, plot: &Plot, rect: Rect, ground: Role) -> Option<()> {
        let [[left, _], [right, bottom]] = rect;
        if visible(inset(rect, MARK)).is_none() {
            return Some(());
        }
        self.goes_over(rect);
        match plot.form {
            _ if plot.points().next().is_none() => self.rule([left, right], bottom - HAIRLINE / 2.0, Role::Line),
            Form::Bars => self.bars(plot, rect),
            Form::Lines | Form::Bare => self.lines(plot, rect, ground),
        }?;
        self.inked.extend(visible(intersect(rect, self.clip)));
        Some(())
    }

    fn lines(&mut self, plot: &Plot, rect: Rect, ground: Role) -> Option<()> {
        let scale = self.grid(plot, rect)?;
        let [[left, _], [right, _]] = scale.rect;
        let (left, right) = (left + MARK, right - MARK);
        let count = plot.series.len().max(1);
        let longest = plot.series.iter().map(|series| series.points.len()).max().unwrap_or(0);
        let apart = (right - left) / longest.saturating_sub(1) as f32;
        let at = |(n, value): (usize, f32)| {
            // A point alone is in the middle.
            let x = if longest > 1 { left + n as f32 * apart } else { (left + right) / 2.0 };
            [x, scale.y(value.into())]
        };
        let most = (((right - left) / CLOSE) as usize).min(MAX_POINTS / count);
        let points = |series: &Series| thinned(&series.points, most).into_iter().map(at).collect();
        let lines: Vec<Vec<_>> = plot.series.iter().map(points).collect();
        for (series, points) in plot.series.iter().zip(&lines) {
            points.windows(2).try_for_each(|ends| self.stroke(ends, self.color(series.role)))?;
        }
        // Where not each point has room for a mark, some have one, others for each series;
        // and none if there is but one.
        for (nth, (series, points)) in plot.series.iter().zip(&lines).enumerate() {
            let last = points.len().saturating_sub(1);
            let across = last as f32 * APART / (series.points.len().saturating_sub(1) as f32 * apart);
            let every = across.ceil().max(1.0) as usize;
            let first = match plot.form {
                Form::Bare => last,
                _ if every > 1 && count == 1 => points.len(),
                _ => nth * every / count,
            };
            points.iter().skip(first).step_by(every).try_for_each(|&at| self.mark_point(at, series, ground))?;
        }
        Some(())
    }

    fn bars(&mut self, plot: &Plot, rect: Rect) -> Option<()> {
        let Some(Series { points, role, .. }) = plot.series.first() else { return Some(()) };
        let ([[left, top], [right, bottom]], line) = (rect, LINE_HEIGHT * plot.size);
        let [low, high] = range(plot);
        // Three digits of the largest, and as many decimals of the others: none if there is
        // room for no digit.
        let finest = 10f64.powf(high.max(-low).log10().floor() - 2.0);
        let room = (right - left) / points.len() as f32;
        let values = points.iter().take_while(|_| room > plot.size).map(|&value| short(&figure(value.into(), finest)));
        let values: Vec<String> = values.collect();
        let widest = values.iter().map(|value| measure(value)).reduce(f32::max);
        let valued = bottom - top >= 3.0 * line && widest.is_some_and(|widest| (widest + AROUND) * plot.size <= room);
        let scale = if valued {
            let below = if low < 0.0 { line } else { HAIRLINE };
            Scale { rect: [[left, top + line], [right, bottom - below]], low, high }
        } else {
            self.grid(plot, rect)?
        };
        let ([[left, _], [right, _]], zero) = (scale.rect, scale.y(0.0));
        let most = (((right - left) / CLOSE) as usize).clamp(1, MAX_POINTS);
        let bars = points.chunks(points.len().div_ceil(most).max(1)).map(farthest);
        let room = (right - left) / bars.len() as f32;
        for (n, value) in bars.enumerate() {
            let (from, end) = (left + (n as f32 + (1.0 - BAR) / 2.0) * room, scale.y(value.into()));
            self.solid([[from, zero.min(end)], [from + BAR * room, zero.max(end)]], self.color(*role))?;
            if let Some(text) = values.get(n).filter(|_| valued) {
                let x = from + (BAR * room - measure(text) * plot.size) / 2.0;
                self.label(text, plot.size, [x, if value < 0.0 { end } else { end - line }], Role::Text)?;
            }
        }
        self.rule([left, right], zero, Role::Line)
    }

    /// Draws `plot`'s grid in `rect`, as far as there is room: lines at round values, from
    /// below its lowest to above its highest, each with its label at its left. They are faint,
    /// but for zero's, so that the values are what is seen. The scale to draw it by.
    fn grid(&mut self, plot: &Plot, rect: Rect) -> Option<Scale> {
        let ([[left, top], [right, bottom]], line) = (rect, LINE_HEIGHT * plot.size);
        let [low, high] = range(plot);
        let steps = ((bottom - top - line) / (STEP * line)).floor().min(STEPS);
        let alone = Scale { rect: [[left, top + MARK], [right, bottom - MARK]], low, high };
        if plot.form == Form::Bare || steps < 2.0 {
            return Some(alone);
        }
        let (step, [first, last]) = round(low, high, steps.into());
        let width = |label: &str| measure(label) * plot.size;
        let labels: Vec<_> =
            (first as i64..=last as i64).map(|n| n as f64 * step).map(|t| (t, figure(t, step))).collect();
        let widest = labels.iter().map(|(_, label)| width(label)).fold(0.0, f32::max);
        if widest > LABELS * (right - left) {
            return Some(alone);
        }
        let from = left + widest + AROUND * plot.size;
        let rect = [[from, top + line / 2.0], [right, bottom - line / 2.0]];
        let scale = Scale { rect, low: first * step, high: last * step };
        for (value, label) in labels {
            let y = scale.y(value);
            self.rule([from, right], y, if value == 0.0 { Role::Line } else { Role::Raised })?;
            self.label(&label, plot.size, [left + widest - width(&label), y - line / 2.0], Role::Muted)?;
        }
        Some(scale)
    }

    /// Draws a line of a grid, its middle at `y`.
    fn rule(&mut self, [left, right]: [f32; 2], y: f32, role: Role) -> Option<()> {
        self.solid([[left, y - HAIRLINE / 2.0], [right, y + HAIRLINE / 2.0]], self.color(role))
    }

    /// Draws `text`, a line of it, its top left `at`.
    fn label(&mut self, text: &str, size: f32, at: [f32; 2], role: Role) -> Option<()> {
        quads(text, size, at, self.color(role)).try_for_each(|glyph| self.ink(glyph))
    }

    /// Marks a point of `series`, its middle `at`.
    fn mark_point(&mut self, at: [f32; 2], series: &Series, ground: Role) -> Option<()> {
        let [color, ground] = [series.role, ground].map(|role| self.color(role));
        let mark = |radius: f32, uv, color| Quad { rect: inset([at; 2], -radius), slant: [0.0; 2], uv, color };
        match series.shape {
            Shape::Disc => self.ink(mark(MARK, ROUND, color)),
            Shape::Ring => {
                self.ink(mark(MARK, ROUND, color))?;
                self.ink(mark(MARK - WIDE, ROUND, ground))
            }
            // As large as a disc.
            Shape::Square => self.ink(mark(0.9 * MARK, SOLID, color)),
        }
    }

    /// Draws a line between `ends`, as much of it as is in the clip: the middle of the
    /// atlas's disc, drawn out, so that its edges are as smooth as a text's.
    fn stroke(&mut self, ends: &[[f32; 2]], color: Color) -> Option<()> {
        let &[from, to] = ends else { return Some(()) };
        let Some([[x, y], [to_x, to_y]]) = between([from, to], inset(self.clip, WIDE)) else { return Some(()) };
        let (across, down) = (to_x - x, to_y - y);
        let half = WIDE / 2.0 * CELL * across.hypot(down) / across.max(down.abs());
        let [[u, v], [to_u, to_v]] = DISC;
        let [middle_u, middle_v] = [(u + to_u) / 2.0, (v + to_v) / 2.0];
        // Its ends are cut down or across, whichever is nearer to square.
        let (rect, slant, uv) = if across >= down.abs() {
            ([[x, y - half], [to_x, y + half]], [0.0, down], [[middle_u, v], [middle_u, to_v]])
        } else {
            let [top, bottom] = [y.min(to_y), y.max(to_y)];
            let (from, across) = if down > 0.0 { (x, across) } else { (to_x, -across) };
            ([[from - half, top], [from + half, bottom]], [across, 0.0], [[u, middle_v], [to_u, middle_v]])
        };
        self.ink(Quad { rect, slant, uv, color })
    }
}

/// The lowest and the highest of `plot`'s values, and zero if they are bars; apart, if they
/// are all the same.
fn range(plot: &Plot) -> [f64; 2] {
    let bars = plot.form == Form::Bars;
    let points = plot.points().copied().map(f64::from).chain(bars.then_some(0.0));
    let [low, high] = points.fold([f64::MAX, f64::MIN], |[low, high], point| [low.min(point), high.max(point)]);
    if high - low > 1e-6 * high.abs().max(low.abs()) {
        return [low, high];
    }
    let half = if high == 0.0 { 1.0 } else { high.abs() / 2.0 };
    [if bars { 0.0 } else { low - half }, high + half]
}

/// The least step, of 1, 2 or 5 times a power of ten, whose multiples go from `low` or below
/// to `high` or above in at most `steps`, 2 or more; and the first and the last multiple.
fn round(low: f64, high: f64, steps: f64) -> (f64, [f64; 2]) {
    let power = 10f64.powf(((high - low) / steps).log10().floor());
    // A value that is one but for its last digits is one.
    let ends = |step: f64| [(low / step + 1e-4).floor(), (high / step - 1e-4).ceil()];
    let mut round = [1.0, 2.0, 5.0, 10.0].into_iter().map(|times| times * power);
    let step = round.find(|&step| ends(step)[1] - ends(step)[0] <= steps).unwrap_or(20.0 * power);
    (step, ends(step))
}

/// `value` to as many decimals as `step` has, in thousands if it is as much.
fn figure(value: f64, step: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let (value, step, unit) = if step >= 1000.0 { (value / 1000.0, step / 1000.0, "k") } else { (value, step, "") };
    let decimals = (-step.log10() - 1e-9).ceil().max(0.0) as usize;
    format!("{value:.decimals$}{unit}").replace('-', "−")
}

/// `figure` without the zeros that end its decimals.
fn short(figure: &str) -> String {
    let short = if figure.contains('.') { figure.trim_end_matches('0').trim_end_matches('.') } else { figure };
    if short == "−0" { "0".into() } else { short.into() }
}

/// `points`, each with its place; or if there are more than `most`, the first, the last, and
/// the lowest and the highest of every few.
fn thinned(points: &[f32], most: usize) -> Vec<(usize, f32)> {
    let points: Vec<_> = points.iter().copied().enumerate().collect();
    if points.len() <= most {
        return points;
    }
    let few = points.chunks(points.len().div_ceil((most / 2).max(1)));
    let mut thinned: Vec<_> = few
        .flat_map(|few| {
            let by = |a: &&(usize, f32), b: &&(usize, f32)| a.1.total_cmp(&b.1);
            [few.iter().min_by(by), few.iter().max_by(by)].into_iter().flatten().copied()
        })
        .chain([points.first(), points.last()].into_iter().flatten().copied())
        .collect();
    thinned.sort_unstable_by_key(|&(n, _)| n);
    thinned.dedup();
    thinned
}

/// The one of `points` farthest from zero.
fn farthest(points: &[f32]) -> f32 {
    points.iter().copied().fold(0.0, |farthest, point| if point.abs() > farthest.abs() { point } else { farthest })
}

/// What of the line from `[x, y]` to `[to_x, to_y]` is in `clip`, if any is.
fn between([[x, y], [to_x, to_y]]: [[f32; 2]; 2], clip: Rect) -> Option<[[f32; 2]; 2]> {
    let ([[left, top], [right, bottom]], across, down) = (clip, to_x - x, to_y - y);
    let (mut from, mut to) = (0.0f32, 1.0f32);
    for [a, b] in [[(left - x) / across, (right - x) / across], [(top - y) / down, (bottom - y) / down]] {
        (from, to) = (from.max(a.min(b)), to.min(a.max(b)));
    }
    (from < to && (across, down) != (0.0, 0.0)).then(|| [from, to].map(|t| [x + t * across, y + t * down]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid's lines are few, and go from below the lowest value to above the highest, by a
    /// step that reads well.
    #[test]
    fn a_grid_holds_its_values() {
        let ends = [-1e6, -431.0, -1.0, -0.3, 0.0, 1e-3, 0.7, 5.0, 12.5, 1000.0, 1e6];
        for (low, high) in
            ends.into_iter().flat_map(|low| ends.map(|high| (low, high))).filter(|(low, high)| low < high)
        {
            for steps in [2.0, 3.0, 4.0] {
                let (step, [first, last]) = round(low, high, steps);
                let slack = 1e-3 * step;
                assert!(first * step <= low + slack && last * step >= high - slack, "{low}..{high} by {step}");
                assert!(last - first <= steps && last - first > steps / 5.0, "{low}..{high} by {step}, {steps}");
                assert!(["1", "2", "5"].contains(&&*figure(step, step).replace(['0', '.', 'k'], "")), "{step}");
            }
        }
    }

    #[test]
    fn values_are_short() {
        let figures = [(0.0, 5.0), (-20.0, 10.0), (0.30000001, 0.1), (15000.0, 5000.0), (0.002, 0.001)];
        assert_eq!(figures.map(|(value, step)| figure(value, step)), ["0", "−20", "0.3", "15k", "0.002"]);
        assert_eq!(["12.50", "100", "3.00", "−0.0", "20k"].map(short), ["12.5", "100", "3", "0", "20k"]);
    }

    /// Of many points as many are drawn as there is room for, in order, the lowest and the
    /// highest among them.
    #[test]
    fn many_points_keep_their_extremes() {
        let points: Vec<f32> = (0..4096).map(|n| if n == 1234 { 99.0 } else { (n % 7) as f32 }).collect();
        let thinned = thinned(&points, 100);
        assert!((50..=102).contains(&thinned.len()) && thinned.is_sorted_by_key(|&(n, _)| n));
        assert!(thinned.contains(&(1234, 99.0)) && thinned.iter().any(|&(_, value)| value == 0.0));
        assert!(thinned.first() == Some(&(0, points[0])) && thinned.last() == Some(&(4095, points[4095])));
        assert_eq!(super::thinned(&points[..100], 100).len(), 100);
    }

    /// A line is cut where it leaves its clip, still on its way.
    #[test]
    fn a_line_is_cut_to_its_clip() {
        let clip = [[0.0, 0.0], [10.0, 10.0]];
        assert_eq!(between([[-10.0, 5.0], [20.0, 5.0]], clip), Some([[0.0, 5.0], [10.0, 5.0]]));
        assert_eq!(between([[-10.0, 5.0], [5.0, -10.0]], clip), None);
        assert_eq!(between([[2.0, -10.0], [4.0, 10.0]], clip), Some([[3.0, 0.0], [4.0, 10.0]]));
        assert_eq!(between([[2.0, 3.0], [4.0, 5.0]], clip), Some([[2.0, 3.0], [4.0, 5.0]]));
        assert_eq!(between([[2.0, 3.0], [2.0, 3.0]], clip), None);
    }
}
