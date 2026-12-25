//! The pictures of the world behind the shell's panels, computed as it is made: the hexagons of
//! its floor, the shade of leaves on it, its sky and the clouds there, each going on from edge to
//! edge where it repeats; and what its light does to the things in it. All in colours as the
//! display takes them.

use std::thread;

use pictures::Pixel;

/// The sky at the horizon, which far things fade into.
pub const HORIZON: [f32; 3] = [0.90, 0.915, 0.865];
/// How far up and down the sky's picture reaches, in radians.
pub const LOWEST: f32 = -0.14;
pub const HIGHEST: f32 = 1.2;
/// How far up the hills in it reach at the most.
pub const HILLS: f32 = 0.21;
/// The columns of hexagons in the floor's picture, 1 m from middle to corner, and how many are
/// in each; and so how wide and deep it is, in metres.
const HEXAGONS: [i32; 2] = [8, 7];
pub const TILES: [f32; 2] = [1.5 * HEXAGONS[0] as f32, 1.732_050_8 * HEXAGONS[1] as f32];
/// How many levels a picture that repeats has: its own, then each of half the last's size.
const LEVELS: usize = 8;
/// Where the light comes from, as the eye sees it: from the left, above and behind.
const LIGHT: [f32; 3] = [-0.451, 0.731, 0.511];

/// A picture, `size` wide and high, its pixels, then those of smaller and smaller levels.
pub struct Texture {
    pub size: [u32; 2],
    pub levels: Vec<Vec<Pixel>>,
}

/// All of them.
pub struct Textures {
    pub tiles: Texture,
    pub leaves: Texture,
    pub sky: Texture,
    pub clouds: Texture,
    /// What the light does to a surface by how it faces the eye: four balls side by side as the
    /// eye sees them, of satin, of metal, of what shows its own colour, and of what is glazed. The
    /// colours are half what the surface's own is multiplied by, and the alpha is how much white is
    /// added.
    pub light: Texture,
}

impl Textures {
    /// Computes them, on every core: about a second on a laptop. That is with this crate and
    /// `pictures` at `opt-level = 3`, and over ten times as long at 0 or "z": a program from another
    /// workspace sets it in a profile of its own, as this one's `Cargo.toml` does.
    pub fn compute() -> Textures {
        Textures {
            tiles: texture([2048, 2048], LEVELS, tiles()),
            leaves: texture([256, 256], LEVELS, leaves()),
            sky: texture([2048, 512], LEVELS, sky()),
            clouds: texture([1024, 512], LEVELS, clouds()),
            // Smaller, a ball would run into the next.
            light: texture([512, 128], 1, light),
        }
    }
}

type Rgba = [f32; 4];

/// The picture of what `colour` gives for each pixel's middle, from 0 to 1 across and down, in so
/// many levels; made by as many threads as there are cores.
fn texture(size: [u32; 2], count: usize, colour: impl Fn([f32; 2]) -> Rgba + Sync) -> Texture {
    let colour = &colour;
    let [width, height] = size.map(|side| side as usize);
    let mut first = vec![[0; 4]; width * height];
    let rows = height.div_ceil(thread::available_parallelism().map_or(1, usize::from));
    thread::scope(|scope| {
        for (part, pixels) in first.chunks_mut(rows * width).enumerate() {
            scope.spawn(move || {
                for (n, pixel) in pixels.iter_mut().enumerate() {
                    let at = [n % width, part * rows + n / width].map(|c| c as f32 + 0.5);
                    *pixel = colour([at[0] / width as f32, at[1] / height as f32]).map(|c| (255.0 * c + 0.5) as u8);
                }
            });
        }
    });
    Texture { size, levels: pictures::levels(first, width).take(count).collect() }
}

fn mix(a: [f32; 3], b: [f32; 3], part: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + part * (b[i] - a[i]))
}

/// From 0 at `from` to 1 at `to`, without a corner at either.
fn smooth(from: f32, to: f32, at: f32) -> f32 {
    let t = ((at - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A number from 0 to 1 for each point, as good as random; others for each kind `of` them.
fn hash(x: i32, y: i32, of: u32) -> f32 {
    let mut h =
        (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ of.wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995);
    h = (h ^ (h >> 15)).wrapping_mul(0x27d4_eb2d);
    (h ^ (h >> 16)) as f32 / u32::MAX as f32
}

/// Noise that repeats after 1 each way.
struct Noise(Vec<Octave>);

/// So many numbers across and down, between which it is smooth.
struct Octave {
    cells: [usize; 2],
    points: Vec<f32>,
}

impl Noise {
    /// Noise of `octaves`, the first of `cells`, and each of twice as many as the last, and half
    /// as strong. One of another kind `of` it is another.
    fn new(cells: [usize; 2], octaves: usize, of: u32) -> Noise {
        let octaves = (0..octaves).map(|octave| {
            let cells = cells.map(|n| n << octave);
            let points = (0..cells[0] * cells[1]).map(|n| (n % cells[0], n / cells[0]));
            let points = points.map(|(x, y)| hash(x as i32, y as i32, of + octave as u32)).collect();
            Octave { cells, points }
        });
        Noise(octaves.collect())
    }

    /// It at a point from 0 to 1 across and down: from 0 to 1.
    fn at(&self, at: [f32; 2]) -> f32 {
        let (mut sum, mut all, mut share) = (0.0, 0.0, 1.0);
        for Octave { cells, points } in &self.0 {
            let at = [0, 1].map(|i| at[i] * cells[i] as f32);
            let from = at.map(|at| at as usize);
            let [x, y] = [0, 1].map(|i| [from[i], if from[i] + 1 < cells[i] { from[i] + 1 } else { 0 }]);
            let [s, t] = [0, 1].map(|i| at[i] - from[i] as f32).map(|t| t * t * (3.0 - 2.0 * t));
            let [above, below] = y.map(|y| {
                let [left, right] = x.map(|x| points[y * cells[0] + x]);
                left + s * (right - left)
            });
            sum += share * (above + t * (below - above));
            all += share;
            share *= 0.5;
        }
        sum / all
    }
}

/// The floor: hexagons of pale stone, lines of brass between them, some set with moss and some
/// with solar cells.
fn tiles() -> impl Fn([f32; 2]) -> Rgba {
    let [grain, broad] = [([48; 2], 4, 3), ([6; 2], 3, 9)].map(|(cells, octaves, of)| Noise::new(cells, octaves, of));
    let moss = Noise::new([90; 2], 3, 21);
    move |at| {
        let [u, v] = at;
        let (x, y, high) = (TILES[0] * u, TILES[1] * v, TILES[1] / HEXAGONS[1] as f32);
        // The nearest middle of a hexagon: how far from it, and which it is.
        let mut nearest = (f32::MAX, [0.0; 2], [0; 2]);
        let column = (x / 1.5 + 0.5) as i32;
        for i in column - 1..=column + 1 {
            let shift = if i % 2 == 0 { 0.0 } else { 0.5 };
            let j = (y / high - shift + 0.5) as i32;
            let from = [x - 1.5 * i as f32, y - high * (j as f32 + shift)];
            let far = from[0] * from[0] + from[1] * from[1];
            if far < nearest.0 {
                nearest = (far, from, [i.rem_euclid(HEXAGONS[0]), j % HEXAGONS[1]]);
            }
        }
        let (_, [dx, dy], [i, j]) = nearest;
        // How far in from the edge.
        let inside = high / 2.0 - dy.abs().max(0.5 * dy.abs() + high / 2.0 * dx.abs());
        let kind = hash(i, j, 77);
        let uneven = 0.05 * (grain.at(at) + broad.at(at) - 1.0);
        let stone = mix([0.90, 0.83, 0.74], [0.85, 0.785, 0.70], hash(i, j, 5)).map(|c| c + uneven);
        let colour = if kind < 0.62 {
            // A line a little way in.
            mix(stone, [0.76, 0.70, 0.58], 0.45 * smooth(0.012, 0.004, (inside - 0.11).abs()))
        } else if kind < 0.88 {
            let moss = mix([0.53, 0.64, 0.47], [0.69, 0.76, 0.58], moss.at(at));
            mix(stone, moss, smooth(0.10, 0.13, inside))
        } else {
            // Cells of 24 cm, thin wires between them.
            let off = |at: f32| ((at / 0.24).rem_euclid(1.0) - 0.5).abs() * 0.24;
            let wire = smooth(0.112, 0.118, off(dx).max(off(dy)));
            let shade = 0.05 * hash((dx / 0.24).floor() as i32, (dy / 0.24).floor() as i32, 31);
            let cells = mix([0.17 + shade, 0.36 + shade, 0.36 + shade], [0.62, 0.58, 0.42], 0.55 * wire);
            mix(stone, cells, smooth(0.09, 0.10, inside))
        };
        // A groove, then the brass set in it.
        let colour = mix(colour, [0.60, 0.53, 0.42], 0.55 * smooth(0.034, 0.018, inside));
        let [r, g, b] = mix(colour, [0.80, 0.64, 0.40], smooth(0.022, 0.012, inside));
        [r, g, b, 1.0]
    }
}

/// The soft shade of leaves far above, in warm light: what the floor is multiplied by.
fn leaves() -> impl Fn([f32; 2]) -> Rgba {
    let (broad, fine) = (Noise::new([3; 2], 3, 41), Noise::new([16; 2], 2, 47));
    move |at| {
        let there = broad.at(at) + 0.12 * (fine.at(at) - 0.5);
        let [r, g, b] = mix([0.77, 0.785, 0.82], [1.0, 1.0, 0.985], smooth(0.40, 0.50, there));
        [r, g, b, 1.0]
    }
}

/// The sky, once round from behind the viewer, and up from `LOWEST` to `HIGHEST`: pale at the
/// horizon, hills in haze there; and, as its alpha, how much room it has for clouds.
fn sky() -> impl Fn([f32; 2]) -> Rgba {
    // From the farthest ridge to the nearest, each lower, greener and less in haze. The farther
    // two are mountains, with sharper tops, and the nearer have trees. None goes up to `HILLS`.
    let ridges = [
        (0, 4, 0.075, 0.150, [0.60, 0.76, 0.86]),
        (1, 7, 0.045, 0.110, [0.55, 0.73, 0.76]),
        (2, 11, 0.020, 0.075, [0.55, 0.72, 0.55]),
        (3, 17, 0.002, 0.045, [0.47, 0.65, 0.42]),
    ];
    let ridges = ridges.map(|(nth, cells, base, high, green)| {
        (nth, Noise::new([cells, 1], 4, 80 + nth), Noise::new([180, 1], 2, 90 + nth), base, high, green)
    });
    move |[u, v]| {
        let up = LOWEST + (1.0 - v) * (HIGHEST - LOWEST);
        let mut colour = mix(HORIZON, [0.67, 0.87, 0.91], smooth(0.0, 0.32, up));
        colour = mix(colour, [0.44, 0.77, 0.89], smooth(0.15, 1.1, up));
        for (nth, shape, trees, base, high, green) in ridges.iter().filter(|_| up < HILLS) {
            let shape = shape.at([u, 0.0]);
            let top = if *nth < 2 {
                base + 1.4 * high * (0.62 - (2.0 * shape - 1.0).abs())
            } else {
                base + high * (shape - 0.35) + 0.006 * trees.at([u, 0.0])
            };
            let near = mix(HORIZON, *green, 0.35 + 0.65 * smooth(0.06, 0.0, top - up));
            colour = mix(colour, near, smooth(-0.0015, 0.0015, top - up));
        }
        // Down to where the floor ends.
        let [r, g, b] = mix(colour, HORIZON, smooth(0.012, -0.012, up));
        // So that what is rounded away does not show as bands.
        let grain = (hash((u * 2048.0) as i32, (v * 512.0) as i32, 7) - 0.5) / 255.0;
        [r + grain, g + grain, b + grain, smooth(0.10, 0.22, up) * smooth(0.95, 0.5, up)]
    }
}

/// Clouds, long and flat: how much there is of them.
fn clouds() -> impl Fn([f32; 2]) -> Rgba {
    let (broad, fine) = (Noise::new([5, 9], 5, 120), Noise::new([24, 40], 4, 140));
    move |at| {
        let there = broad.at(at) + 0.16 * (fine.at(at) - 0.5);
        let cloud = 0.85 * smooth(0.52, 0.72, there);
        [cloud, cloud, cloud, 1.0]
    }
}

/// The light's balls, each of 0.94 of its square; what is beside one is as its edge.
fn light([u, v]: [f32; 2]) -> Rgba {
    let [x, y] = [(4.0 * u).fract() - 0.5, 0.5 - v].map(|at| at / 0.47);
    let out = x.hypot(y).max(1.0);
    let [x, y] = [x / out, y / out];
    let facing = [x, y, (1.0 - x * x - y * y).max(0.0).sqrt()];
    let [r, g, b, white] = match (4.0 * u) as u32 {
        0 => satin(facing),
        1 => metal(facing),
        2 => [1.0, 1.0, 1.0, 0.0],
        _ => glazed(facing),
    };
    [0.5 * r, 0.5 * g, 0.5 * b, white]
}

/// Lit warmly by the sun and coolly beside it, with a soft shine, a pale edge, and below what the
/// floor throws back.
fn satin(facing: [f32; 3]) -> Rgba {
    let [_, up, out] = facing;
    let (sun, edge) = (dot(facing, LIGHT), 1.0 - out);
    let shine = dot(facing, [-0.353, 0.529, 0.771]).max(0.0).powi(8);
    let below = (-up).max(0.0).powi(2);
    let tint = mix([0.95, 0.99, 1.06], [1.05, 1.01, 0.94], smooth(-0.6, 0.7, sun));
    let [r, g, b] = tint.map(|c| c * (0.77 + 0.27 * sun + 0.05 * up));
    let white = 0.10 * shine + 0.055 * shine * shine + 0.035 * sun.max(0.0) + edge * edge * (0.28 + 0.06 * edge);
    [r + 0.10 * below, g + 0.06 * below, b, white]
}

/// Its colour under clear glass, and over that what the glass mirrors: the sky, down to a sharp horizon,
/// and more of it at a flat angle; little of the floor; and the sun, small and clear.
fn glazed(facing: [f32; 3]) -> Rgba {
    let [_, up, out] = facing;
    let (sun, seen) = (dot(facing, LIGHT), mirrored(facing));
    let mirrors = 0.08 + 0.72 * (1.0 - out).powi(2);
    let sky = 0.12 + 0.88 * smooth(-0.04, 0.04, seen[1]);
    let tint = mix([0.90, 0.95, 1.04], [1.05, 1.01, 0.94], smooth(-0.6, 0.7, sun));
    let [r, g, b] = tint.map(|c| c * (0.78 + 0.27 * sun + 0.05 * up) * (1.0 - mirrors));
    let toward = dot(seen, LIGHT);
    [r, g, b, mirrors * sky + 0.75 * smooth(0.978, 0.990, toward) + 0.18 * toward.max(0.0).powi(12)]
}

/// It mirrors a bright sky, a dark line at the horizon, a warm floor, the sun, and a second, soft
/// light on the right.
fn metal(facing: [f32; 3]) -> Rgba {
    let seen = mirrored(facing);
    let sky = mix([1.42, 1.40, 1.30], [1.02, 1.08, 1.10], smooth(0.05, 0.9, seen[1]));
    let floor = mix([0.50, 0.42, 0.33], [0.98, 0.88, 0.72], smooth(0.05, 0.8, -seen[1]));
    let [r, g, b] = mix(floor, sky, smooth(-0.10, 0.10, seen[1]));
    let sun = dot(seen, LIGHT).max(0.0).powi(26);
    let side = dot(seen, [0.796, 0.478, 0.372]).max(0.0).powi(14);
    [r, g, b, 0.62 * sun + 0.20 * side + 0.10 * (1.0 - facing[2]).powi(3)]
}

/// Which way the eye sees by what faces it so.
fn mirrored([x, up, out]: [f32; 3]) -> [f32; 3] {
    [2.0 * out * x, 2.0 * out * up, 2.0 * out * out - 1.0]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether just before an edge a picture is as it is just after the other, `ways` across, 0,
    /// or down, 1.
    fn goes_on(colour: impl Fn([f32; 2]) -> Rgba, ways: &[usize]) -> bool {
        ways.iter().flat_map(|way| (0..500).map(move |n| (way, (n as f32 + 0.5) / 500.0))).all(|(way, along)| {
            let [before, after] =
                [1.0 - 1e-5, 1e-5].map(|edge| colour(if *way == 0 { [edge, along] } else { [along, edge] }));
            before.iter().zip(after).all(|(a, b)| (a - b).abs() < 0.03)
        })
    }

    #[test]
    fn what_repeats_goes_on_over_its_edges() {
        assert!(goes_on(tiles(), &[0, 1]));
        assert!(goes_on(leaves(), &[0, 1]));
        assert!(goes_on(clouds(), &[0, 1]));
        assert!(goes_on(sky(), &[0]) && !goes_on(sky(), &[1]));
    }

    /// The balls are in the order said: metal shows a horizon at its middle, satin none, and the third
    /// leaves a colour as it is; what is glazed shows the sun, with an edge, and satin doesn't. And what is
    /// beside a ball is as its edge.
    #[test]
    fn the_light_has_four_balls() {
        let at = |ball: f32, x: f32, y: f32| light([(ball + 0.5 + 0.47 * x) / 4.0, 0.5 - 0.47 * y]);
        let horizon = [0.0, 1.0].map(|ball| (at(ball, 0.0, 0.1)[0] - at(ball, 0.0, -0.1)[0]).abs());
        assert!(horizon[0] < 0.05 && horizon[1] > 0.2, "{horizon:?}");
        assert_eq!(at(2.0, -0.6, 0.6), [0.5, 0.5, 0.5, 0.0]);
        // Where the sun is, and just beside it.
        let sun = [0.0, 3.0].map(|ball| at(ball, -0.26, 0.42)[3] - at(ball, -0.46, 0.42)[3]);
        assert!(sun[0] < 0.05 && sun[1] > 0.5, "{sun:?}");
        for ball in [0.0, 1.0, 3.0] {
            let [edge, beside] = [1.0, 1.05].map(|out| at(ball, 0.8 * out, 0.6 * out));
            assert!(edge.iter().zip(beside).all(|(a, b)| (a - b).abs() < 1e-2), "{edge:?} {beside:?}");
        }
    }

    /// Each level is half as wide and high as the last, and what it shows is that one's mean.
    #[test]
    fn levels_are_halves() {
        let Texture { levels, .. } =
            texture([256, 128], LEVELS, |[u, _]| [if u < 0.5 { 0.2 } else { 0.6 }, 0.4, 0.0, 1.0]);
        for (nth, level) in levels.iter().enumerate() {
            assert_eq!(level.len(), (256 >> nth) * (128 >> nth));
            assert_eq!([level[0], level[level.len() - 1]], [[51, 102, 0, 255], [153, 102, 0, 255]]);
        }
    }
}
