//! A glyph's outline, flattened into straight segments in texels, y down. Its own
//! file, for the crate's tests to check it too.

use ttf_parser::OutlineBuilder;

/// The farthest a flattened curve strays from the curve, in texels.
pub const TOLERANCE: f32 = 0.05;

pub type Point = [f32; 2];

pub struct Flatten {
    /// Texels to a unit of the outline.
    scale: f32,
    pub segments: Vec<[Point; 2]>,
    start: Point,
    pen: Point,
}

impl Flatten {
    pub fn new(scale: f32) -> Flatten {
        Flatten { scale, segments: Vec::new(), start: [0.0; 2], pen: [0.0; 2] }
    }

    fn point(&self, x: f32, y: f32) -> Point {
        [x * self.scale, -y * self.scale]
    }

    fn to(&mut self, point: Point) {
        if point != self.pen {
            self.segments.push([self.pen, point]);
        }
        self.pen = point;
    }
}

impl OutlineBuilder for Flatten {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.point(x, y);
        self.pen = self.start;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let point = self.point(x, y);
        self.to(point);
    }

    /// In n segments, which stray from the curve at most a quarter of the length of
    /// `from - 2 control + to` over n².
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (from, control, to) = (self.pen, self.point(x1, y1), self.point(x, y));
        let [bx, by] = [0, 1].map(|k| from[k] - 2.0 * control[k] + to[k]);
        let n = ((bx * bx + by * by).sqrt() / (4.0 * TOLERANCE)).sqrt().ceil().max(1.0);
        for i in 1..=n as usize {
            let (t, u) = (i as f32 / n, 1.0 - i as f32 / n);
            self.to([0, 1].map(|k| u * u * from[k] + 2.0 * u * t * control[k] + t * t * to[k]));
        }
    }

    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        unreachable!("a TrueType outline has no cubic curves");
    }

    fn close(&mut self) {
        self.to(self.start);
    }
}
