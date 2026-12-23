use alloc::{borrow::ToOwned, format, vec};

use super::*;

const MANY: &str = "more of something than there may be, or of a kind not known";
const REST: Pose = Pose { at: [0.0; 3], turn: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };

fn corner(at: [f32; 3]) -> Corner {
    Corner { at, normal: [0.0, 0.0, 1.0], color: [200, 120, 40], open: 255 }
}

/// A rectangle 40 cm wide and 20 high, 10 cm in front of its part.
fn sheet() -> Group {
    let corners = [[-0.2, 0.1, 0.1], [-0.2, -0.1, 0.1], [0.2, -0.1, 0.1], [0.2, 0.1, 0.1]].map(corner);
    Group { corners: corners.to_vec(), triangles: vec![[0, 1, 2], [0, 2, 3]] }
}

/// A body with a head and an eye, a screen on its front, and a clip in which it nods.
fn model() -> Model {
    let group = name(&sheet().write().unwrap());
    let part = |parent, role| Part { parent, rest: REST, role };
    let placed = |part, material, detail| Placed { group, part, material, detail };
    let nod = |at, x: f32| Key { at, pose: Pose { turn: [x, 0.0, 0.0, (1.0 - x * x).sqrt()], ..REST } };
    let nods = Track { part: 1, keys: vec![nod(0, 0.0), nod(15, 0.2), nod(30, 0.0)] };
    Model {
        parts: vec![
            part(None, None),
            part(Some(0), Some(Role::Head { turns: 0.5 })),
            part(Some(1), Some(Role::Lid { shut: Pose { scale: [1.0, 0.1, 1.0], ..REST } })),
        ],
        groups: vec![
            placed(0, Material::Satin, Detail::High),
            placed(0, Material::Screen(0), Detail::High),
            placed(0, Material::Metal, Detail::Low),
        ],
        screens: vec![Screen {
            name: "front".to_owned(),
            corner: [-0.2, 0.1, 0.1],
            across: [0.4, 0.0, 0.0],
            down: [0.0, -0.2, 0.0],
        }],
        clips: vec![Clip { name: "nod".to_owned(), length: 40, repeats: true, tracks: vec![nods] }],
    }
}

/// What [`Group::read`] says of the sheet as `broken`.
fn group_as(broken: impl FnOnce(&mut Group)) -> Result<Group> {
    let mut group = sheet();
    broken(&mut group);
    let read = Group::read(&encode(&group).unwrap());
    assert_eq!(group.write().err(), read.as_ref().err().copied(), "written as it would be read");
    read
}

/// What [`Model::read`] says of the model as `broken`.
fn model_as(broken: impl FnOnce(&mut Model)) -> Result<Model> {
    let mut model = model();
    broken(&mut model);
    let read = Model::read(&encode(&model).unwrap());
    assert_eq!(model.write().err(), read.as_ref().err().copied(), "written as it would be read");
    read
}

#[test]
fn what_is_written_is_read() {
    let (group, model) = (sheet(), model());
    let bytes = group.write().unwrap();
    // The version, two lengths, and corners as plain as this.
    assert_eq!(bytes.len(), 1 + 1 + 4 * 28 + 1 + 2 * 3);
    assert_eq!(bytes[..6], [1, 4, 0xcd, 0xcc, 0x4c, 0xbe]);
    assert_eq!(Group::read(&bytes).unwrap(), group);
    assert_eq!(name(&bytes), model.groups[0].group);
    assert_eq!(Model::read(&model.write().unwrap()).unwrap(), model);
    model.check(&[&group, &group, &group]).unwrap();
}

/// The bytes a version 1 file has, which later code has to read as well.
#[test]
fn the_format_stays() {
    let hex = |bytes: &[u8]| name(bytes).iter().take(8).map(|byte| format!("{byte:02x}")).collect::<String>();
    assert_eq!(hex(&sheet().write().unwrap()), "0cfd3a66f81a76e9");
    assert_eq!(hex(&model().write().unwrap()), "d27d3cf66e75b87a");
}

#[test]
fn a_broken_group_is_refused() {
    let says = |broken: fn(&mut Group)| group_as(broken).unwrap_err().0;
    assert_eq!(says(|group| group.triangles.clear()), "a group without a triangle");
    assert_eq!(says(|group| group.triangles[1][2] = 4), "a triangle with a corner that the group doesn't have");
    for wrong in [f32::NAN, f32::INFINITY, -20.1] {
        let far = group_as(|group| group.corners[2].at[1] = wrong);
        assert_eq!(far.unwrap_err().0, "a corner too far away, or nowhere");
    }
    for wrong in [[0.0; 3], [f32::NAN, 0.0, 1.0], [0.0, 1.0, 1.0], [f32::MAX; 3]] {
        let long = group_as(|group| group.corners[0].normal = wrong);
        assert_eq!(long.unwrap_err().0, "a normal that is not of unit length");
    }
}

#[test]
fn a_broken_model_is_refused() {
    type Case = (fn(&mut Model), &'static str);
    const TURNS: &str = "a part that turns by itself further than to its side";
    const SHUT: Pose = Pose { scale: [0.0; 3], ..REST };
    let cases: &[Case] = &[
        (|m| m.parts[1].parent = Some(1), "a part that is not after its parent"),
        (|m| m.parts[1].parent = Some(200), "a part that is not after its parent"),
        (|m| m.parts[0].role = Some(Role::Head { turns: 0.0 }), "a second head"),
        (|m| m.parts[0].role = Some(Role::Eye { turns: 1.6 }), TURNS),
        (|m| m.parts[0].role = Some(Role::Eye { turns: f32::NAN }), TURNS),
        (|m| m.parts[0].role = Some(Role::Lid { shut: SHUT }), "a part too small or too large"),
        (|m| m.parts[0].rest.at[0] = f32::NAN, "a part too far away, or nowhere"),
        (|m| m.parts[0].rest.turn = [0.0; 4], "a turn that is not of unit length"),
        (|m| m.parts[0].rest.scale[2] = 101.0, "a part too small or too large"),
        (|m| m.parts[0].rest.scale[2] = -1.0, "a part too small or too large"),
        (|m| m.groups[2].part = 3, "a part that the model doesn't have"),
        (|m| m.groups[2].material = Material::Screen(1), "a screen that the model doesn't have"),
        (|m| m.screens[0].corner[0] = f32::NAN, "a screen too far away, too large, or nowhere"),
        (|m| m.screens[0].across = [21.0, 0.0, 0.0], "a screen too far away, too large, or nowhere"),
        (|m| m.screens[0].down = [0.0; 3], "a screen with a side under a centimetre"),
        (|m| m.screens[0].down[0] = 0.01, "a screen whose sides are not at right angles"),
        (|m| m.screens[0].name.clear(), "a name too long, or none"),
        (|m| m.screens.push(m.screens[0].clone()), "a name twice"),
        (|m| m.clips.push(m.clips[0].clone()), "a name twice"),
        (|m| m.clips[0].name = "a".repeat(limits::NAME + 1), "a name too long, or none"),
        (|m| m.clips[0].name = "No d".to_owned(), "a name not of small letters, digits and dashes"),
        (|m| m.clips[0].length = 0, "a clip too long, or of no length"),
        (|m| m.clips[0].length = limits::LENGTH + 1, "a clip too long, or of no length"),
        (|m| m.clips[0].length = 29, "a part without a key, or one after the end"),
        (|m| m.clips[0].tracks[0].keys.clear(), "a part without a key, or one after the end"),
        (|m| m.clips[0].tracks[0].keys.swap(0, 1), "keys out of order, or two at once"),
        (|m| m.clips[0].tracks[0].keys[1].at = 0, "keys out of order, or two at once"),
        (|m| m.clips[0].tracks[0].keys[1].pose.turn[3] = 2.0, "a turn that is not of unit length"),
        (|m| m.clips[0].tracks[0].part = 3, "a part that the model doesn't have"),
        (|m| m.clips[0].tracks = vec![m.clips[0].tracks[0].clone(); 2], "a clip's parts out of order, or twice"),
    ];
    for (n, (broken, says)) in cases.iter().enumerate() {
        assert_eq!(model_as(broken).unwrap_err().0, *says, "case {n}");
    }
}

/// A later version's material, say, is not taken for one of these.
#[test]
fn an_unknown_kind_is_refused() {
    let written = |material| {
        let placed = Placed { group: [0; 32], part: 0, material, detail: Detail::Low };
        let parts = vec![Part { parent: None, rest: REST, role: None }];
        encode(&Model { parts, groups: vec![placed], screens: vec![], clips: vec![] }).unwrap()
    };
    let mut bytes = written(Material::Lit);
    let differ = bytes.iter().zip(written(Material::Metal)).position(|(lit, metal)| *lit != metal).unwrap();
    Model::read(&bytes).unwrap();
    bytes[differ] = 4;
    assert_eq!(Model::read(&bytes).unwrap_err().0, MANY);
}

/// As much of each thing as there may be, and one more.
#[test]
fn limits_hold() {
    let group = |[corners, triangles]: [usize; 2]| Group {
        corners: vec![corner([0.0; 3]); corners],
        // The last corners' numbers take the most bytes.
        triangles: vec![[corners as u16 - 1; 3]; triangles],
    };
    let [corners, triangles] = limits::GROUP;
    let full = group(limits::GROUP);
    assert_eq!(Group::read(&full.write().unwrap()).unwrap(), full);
    assert_eq!(group([corners + 1, 1]).write(), Err(Error(MANY)));
    assert_eq!(group([1, triangles + 1]).write(), Err(Error(MANY)));
    assert_eq!(Group::read(&vec![VERSION; limits::GROUP_BYTES + 1]), Err(Error("a group of too many bytes")));

    type Fill = fn(&mut Model, usize);
    let fills: [(Fill, usize); 5] = [
        (|m, n| m.parts = vec![Part { parent: None, rest: REST, role: None }; n], limits::PARTS),
        (|m, n| m.groups = vec![m.groups[0]; n], limits::GROUPS),
        (
            |m, n| m.screens = (0..n).map(|n| Screen { name: format!("{n}"), ..m.screens[0].clone() }).collect(),
            limits::SCREENS,
        ),
        (|m, n| m.clips = (0..n).map(|n| Clip { name: format!("{n}"), ..m.clips[0].clone() }).collect(), limits::CLIPS),
        (
            |m, n| {
                let keys = (0..n).map(|at| Key { at: at as u16, pose: REST }).collect();
                m.clips[0].length = limits::LENGTH;
                m.clips[0].tracks[0].keys = keys;
            },
            usize::from(limits::LENGTH) + 1,
        ),
    ];
    for (n, (fill, most)) in fills.into_iter().enumerate() {
        assert_eq!(model_as(|model| fill(model, most)).err(), None, "case {n}");
        assert_eq!(model_as(|model| fill(model, most + 1)).unwrap_err().0, MANY, "case {n}");
    }

    let row = |n: usize| {
        let part = |n: usize| Part { parent: n.checked_sub(1).map(|n| n as u8), rest: REST, role: None };
        model_as(|model| model.parts = (0..n).map(part).collect())
    };
    row(limits::DEPTH).unwrap();
    assert_eq!(row(limits::DEPTH + 1).unwrap_err().0, "parts too many in a row");

    // Every clip as long as one may be, for each part.
    let long = model_as(|model| {
        let keys: Vec<_> = (0..=limits::LENGTH).map(|at| Key { at, pose: REST }).collect();
        let tracks: Vec<_> = (0..3).map(|part| Track { part, keys: keys.clone() }).collect();
        let clip = |n| Clip { name: format!("{n}"), length: limits::LENGTH, repeats: false, tracks: tracks.clone() };
        model.clips = (0..limits::CLIPS).map(clip).collect();
    });
    assert_eq!(long.unwrap_err().0, "a model of too many bytes");
}

/// What a model's groups are together, which its own file doesn't tell.
#[test]
fn groups_make_up_their_model() {
    let (model, sheet) = (model(), sheet());
    let says = |groups: &[&Group]| model.check(groups).unwrap_err().0;
    assert_eq!(says(&[&sheet; 2]), "not as many groups as the model names");
    let sized = |corners, triangles| Group {
        corners: vec![corner([0.0, 0.0, 0.1]); corners],
        triangles: vec![[0; 3]; triangles],
    };
    let [corners, triangles] = limits::LOW;
    model.check(&[&sheet, &sheet, &sized(corners, triangles)]).unwrap();
    assert_eq!(says(&[&sheet, &sheet, &sized(corners + 1, 1)]), "a model of too many corners");
    assert_eq!(says(&[&sheet, &sheet, &sized(1, triangles + 1)]), "a model of too many triangles");
    let half = sized(1, limits::HIGH[1] / 2);
    model.check(&[&half, &half, &sheet]).unwrap();
    assert_eq!(says(&[&half, &sized(1, limits::HIGH[1] / 2 + 1), &sheet]), "a model of too many triangles");
    for (axis, off) in [(0, -0.01), (1, 0.01), (2, 0.002), (2, -0.002)] {
        let mut moved = sheet.clone();
        moved.corners[0].at[axis] += off;
        assert_eq!(says(&[&sheet, &moved, &sheet]), "a screen's group that is not flat within its rectangle");
        model.check(&[&moved, &sheet, &moved]).unwrap();
    }
}

#[test]
fn a_view_is_laid_over_its_screen() {
    let screen = &model().screens[0];
    let close = |at, [x, y]: [f32; 2]| {
        let [across, down] = screen.place(at);
        assert!((across - x).abs() < 1e-6 && (down - y).abs() < 1e-6, "{at:?} at {across} and {down}");
    };
    close([-0.2, 0.1, 0.1], [0.0, 0.0]);
    close([0.2, 0.1, 0.1], [1.0, 0.0]);
    close([0.0, -0.05, 0.1], [0.5, 0.75]);
}

/// Reads `bytes` as both files: what is read is as good as what was written.
fn read_both(bytes: &[u8]) -> usize {
    let group = Group::read(bytes).map(|group| assert_eq!(Group::read(&group.write().unwrap()), Ok(group)));
    let model = Model::read(bytes).map(|model| {
        assert_eq!(Model::read(&model.write().unwrap()).unwrap(), model);
        // Of any group, and of a model that names none.
        _ = model.check(&vec![&sheet(); model.groups.len()]);
    });
    usize::from(group.is_ok()) + usize::from(model.is_ok())
}

#[test]
fn a_file_cut_short_or_too_long_is_refused() {
    for file in [sheet().write().unwrap(), model().write().unwrap()] {
        for end in 0..file.len() {
            assert_eq!(read_both(&file[..end]), 0, "the first {end} bytes");
        }
        let longer = [&file[..], &[0]].concat();
        assert_eq!(read_both(&longer), 0);
        assert_eq!(read_both(&[&[VERSION + 1], &file[1..]].concat()), 0);
    }
    assert_eq!(Group::read(&[1, 0, 0, 0]), Err(Error("more after its end")));
    // Lists that say they are longer than any memory.
    let endless = [&[VERSION][..], &[0xff; 9], &[1]].concat();
    assert_eq!(read_both(&endless), 0);
}

/// Each byte of each file with each of its bits changed, and all or none set.
#[test]
fn a_changed_byte_harms_nothing() {
    let mut read = [0; 2];
    for (n, file) in [sheet().write().unwrap(), model().write().unwrap()].into_iter().enumerate() {
        for at in 0..file.len() {
            let mut changed = file.clone();
            for to in (0..8).map(|bit| file[at] ^ (1 << bit)).chain([0, 255]) {
                changed[at] = to;
                read[n] += read_both(&changed);
            }
        }
        // A colour is as good as another, but a turn is not.
        assert!((1..file.len() * 10).contains(&read[n]), "{read:?} read");
    }
}

/// Random bytes, and files with some of theirs made random, or cut out, or doubled.
#[test]
fn random_bytes_harm_nothing() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let files = [sheet().write().unwrap(), model().write().unwrap()];
    for _ in 0..20_000 {
        let mut bytes: Vec<u8> = (0..random(200)).map(|_| random(256) as u8).collect();
        bytes.insert(0, VERSION);
        read_both(&bytes);
        let mut file = files[random(2)].clone();
        for _ in 0..=random(4) {
            let (at, len) = (random(file.len()), random(8));
            let end = (at + len).min(file.len());
            match random(3) {
                0 => file[at] = random(256) as u8,
                1 => drop(file.drain(at..end)),
                _ => drop(file.splice(at..at, file[at..end].to_vec())),
            }
            if file.is_empty() {
                break;
            }
        }
        read_both(&file);
    }
}
