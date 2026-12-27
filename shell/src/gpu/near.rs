//! Whether something of a world is nearer than the panels. These are drawn over all of it, however near that is, which
//! two eyes can't make sense of: so the panels come nearer then ([`Nearer`](crate::scene::Nearer)).

use models::{Detail, Pose};

use super::{moves::Place, world::Thing};
use crate::scene::RADIUS;

/// How far glasses show to each side, and up and down, for each metre ahead: about 20° and 12°.
const SEES: [f32; 2] = [0.37, 0.21];
/// From how far on it counts, in metres.
const FROM: f32 = 0.1;

/// Whether any of these `things`, at rest, whose world's origin is `seen` there, is before the panels as one looks
/// straight ahead. That is what counts, for the panels not to go to and fro as the head turns.
pub fn is_near(things: &[Thing], seen: &Pose) -> bool {
    things.iter().any(|thing| {
        let from = Place::new(if thing.in_sky { &Pose::IDENTITY } else { seen });
        let parts = &thing.model.parts;
        let places = from.all(&thing.pose, parts, parts.iter().map(|part| part.rest));
        // In low detail it is about as large, and sooner looked through.
        let detail = if thing.groups_in(Detail::Low).next().is_some() { Detail::Low } else { Detail::High };
        thing.groups_in(detail).any(|(placed, group)| {
            let place = places[usize::from(placed.part)];
            let corners: Vec<_> = group.corners.iter().map(|corner| place.at(corner.at)).collect();
            group.triangles.iter().any(|triangle| is_before(triangle.map(|corner| corners[usize::from(corner)])))
        })
    })
}

/// Whether some of a triangle is before the panels. A large one may be, though none of its corners is in view.
fn is_before(triangle: [[f32; 3]; 3]) -> bool {
    // How far on the inner side it is of each plane around what is.
    let sides = |[x, y, z]: [f32; 3]| {
        let [wide, high] = SEES.map(|sees| -sees * z);
        [-z - FROM, RADIUS + z, wide - x, wide + x, high - y, high + y]
    };
    // Most are all outside of one of them, which is found in a tenth of the time.
    if (0..6).any(|side| triangle.iter().all(|&at| sides(at)[side] < 0.0)) {
        return false;
    }
    let mut left = triangle.to_vec();
    for side in 0..6 {
        let next = left.iter().cycle().skip(1);
        let cut = left.iter().zip(next).flat_map(|(&a, &b)| {
            let [of_a, of_b] = [a, b].map(|at| sides(at)[side]);
            let part = of_a / (of_a - of_b);
            let between = ((of_a >= 0.0) != (of_b >= 0.0)).then(|| [0, 1, 2].map(|n| a[n] + part * (b[n] - a[n])));
            [(of_a >= 0.0).then_some(a), between]
        });
        left = cut.flatten().collect();
        if left.is_empty() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use models::Material;

    use super::*;
    use crate::gpu::world::tests::{cube, thing};

    /// What is in view and nearer than the panels is before them, wherever its world is seen from; and not what is
    /// farther, behind the eye or beside the view. What is in the sky doesn't go with its world.
    #[test]
    fn what_is_before_the_panels() {
        let (model, group) = cube(Material::Satin, Detail::High);
        // Its cube is 1 m wide, and its middle 1 m over where it stands.
        let is = |middle: [f32; 3], seen: [f32; 3], in_sky| {
            let pose = Pose { at: [middle[0], middle[1] - 1.0, middle[2]], ..Pose::IDENTITY };
            is_near(&[Thing { in_sky, ..thing(&model, &[&group], pose) }], &Pose { at: seen, ..Pose::IDENTITY })
        };
        let here = [0.0; 3];
        for (middle, near) in [
            ([0.0, 0.0, -2.9], true),
            ([0.0, 0.0, -3.1], false),
            ([0.0, 0.0, 2.0], false),
            ([1.3, 0.0, -2.5], true),
            ([1.6, 0.0, -2.5], false),
            ([0.0, -0.9, -2.5], true),
            ([0.0, -1.2, -2.5], false),
        ] {
            assert_eq!(is(middle, here, false), near, "{middle:?}");
        }
        assert!(is([0.0, 0.0, -4.0], [0.0, 0.0, 2.0], false) && !is([0.0, 0.0, -4.0], [0.0, 0.0, 2.0], true));
        assert!(!is([0.0, 0.0, -2.0], [0.0, 0.0, -2.0], false));
    }

    /// Of a thing that has both details the low one counts.
    #[test]
    fn a_thing_counts_in_low_detail() {
        let (mut model, group) = cube(Material::Satin, Detail::High);
        model.groups.push(models::Placed { detail: Detail::Low, ..model.groups[0] });
        let none = models::Group { triangles: vec![], ..group.clone() };
        for (groups, near) in [([&group, &none], false), ([&none, &group], true)] {
            let one = thing(&model, &groups, Pose { at: [0.0, -1.0, -2.0], ..Pose::IDENTITY });
            assert_eq!(is_near(&[one], &Pose::IDENTITY), near);
        }
    }

    /// A triangle larger than the view counts by what of it is in view: a wall does, and the ground under the feet
    /// does not.
    #[test]
    fn a_large_triangle_counts_by_what_is_in_view() {
        let wall = |away: f32| [[-50.0, -50.0, -away], [50.0, -50.0, -away], [0.0, 90.0, -away]];
        assert!(is_before(wall(2.4)) && !is_before(wall(2.6)));
        let ground = |down: f32| [[-50.0, -down, 50.0], [50.0, -down, 50.0], [0.0, -down, -90.0]];
        assert!(is_before(ground(0.5)) && !is_before(ground(0.55)));
        assert!(!is_before([[f32::NAN; 3]; 3]));
    }
}
