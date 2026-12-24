//! What the demo has in its world: a globe on a foot, of two groups in each detail.

use std::f32::consts::{PI, TAU};

use s4_conduit::{
    models::{self, Corner, Detail, Group, Material, Model, Part, Placed, Pose, name},
    world::Body,
};

/// How high it is, in metres.
const HIGH: f32 = 0.6;
/// The globe's radius, and that of its foot.
const BALL: f32 = 0.2;
const FOOT: f32 = 0.14;
const SEA: [u8; 3] = [46, 108, 150];
const LAND: [u8; 3] = [122, 158, 84];
const BRASS: [u8; 3] = [206, 160, 84];

/// The globe, which stands on its origin.
pub fn globe() -> models::Result<Body> {
    let mut groups = Vec::new();
    for (detail, sides) in [(Detail::High, 48), (Detail::Low, 12)] {
        let ball: Vec<_> = (0..=sides / 2).map(|n| PI * n as f32 / (sides / 2) as f32).collect();
        let ball = ball.iter().map(|angle| [BALL * angle.sin(), HIGH - BALL - BALL * angle.cos()]).collect::<Vec<_>>();
        // Land where waves round it and up it meet: enough to see it turn.
        let lands = |round: f32, high: f32| (3.0 * round).sin() + (9.0 * high + 2.0 * round).cos() > 0.6;
        let sea =
            turned(&ball, Some(HIGH - BALL), sides, |round, high| if lands(round, high / BALL) { LAND } else { SEA });
        let foot = [[0.0, 0.0], [FOOT, 0.0], [FOOT, 0.02], [0.02, 0.05], [0.02, HIGH - 2.0 * BALL + 0.01], [0.0, 0.25]];
        groups.push((sea, Material::Satin, detail));
        groups.push((turned(&foot, None, sides, |_, _| BRASS), Material::Metal, detail));
    }
    let placed = |(group, material, detail): &(Group, Material, Detail)| {
        Ok(Placed { group: name(&group.write()?), part: 0, material: *material, detail: *detail })
    };
    let parts = vec![Part { parent: None, rest: Pose::IDENTITY, role: None }];
    let model = Model {
        parts,
        groups: groups.iter().map(placed).collect::<models::Result<_>>()?,
        screens: Vec::new(),
        clips: Vec::new(),
    };
    Body::new(&model, &groups.iter().map(|(group, ..)| group).collect::<Vec<_>>())
}

/// What an `outline`, points at so far from the axis and so high, from the bottom up, sweeps in a turn
/// round it of so many `sides`. It is a ball about a `middle` so high, or flat from each point to the
/// next. Its `color` goes by how far round a corner is, and how high.
fn turned(outline: &[[f32; 2]], middle: Option<f32>, sides: u16, color: impl Fn(f32, f32) -> [u8; 3]) -> Group {
    let (mut corners, mut triangles) = (Vec::new(), Vec::new());
    for ends in outline.windows(2) {
        let &[[out, low], [far, high]] = ends else { continue };
        let long = (far - out).hypot(high - low);
        let first = corners.len() as u16;
        for side in 0..=sides {
            let round = TAU * f32::from(side) / f32::from(sides);
            let (sin, cos) = round.sin_cos();
            corners.extend([[out, low], [far, high]].map(|at @ [across, up]| {
                let faces = match middle {
                    Some(middle) => [across / BALL, (up - middle) / BALL],
                    None => [(high - low) / long, (out - far) / long],
                };
                let [at, normal] = [at, faces].map(|[across, up]| [across * sin, up, across * cos]);
                Corner { at, normal, color: color(round, up), open: 255 }
            }));
        }
        for side in 0..sides {
            let [low, high] = [first + 2 * side, first + 2 * side + 1];
            triangles.extend([[low, low + 2, high + 2], [low, high + 2, high]]);
        }
    }
    Group { corners, triangles }
}
