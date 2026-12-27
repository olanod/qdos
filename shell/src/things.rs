//! What stands in an app's world: its document names the files of each thing, and these come one by one.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    sync::Arc,
};

use models::{Group, Model, Name};
use s4_conduit::{
    AHEAD_BYTES, Bytes, WORLD_BYTES,
    s4_protocol::{CoreWidget, NodeId, PictureRef, WidgetInstance},
    world::{Named, World},
};

use crate::gpu::{GIVEN, Glass, Seen, Thing, Things, in_order};

/// Why a thing is not drawn whose files were to come before it.
const NO_ROOM: &str = "its files were named ahead, and there was no room for them";

/// The world of a view, as far as its files came.
#[derive(Default)]
pub struct Stands {
    /// As the document has it, if it has a world.
    named: Option<World>,
    /// Those that the document names or that show still, as they were read, and how many bytes each was.
    files: BTreeMap<Name, (File, usize)>,
    /// What shows, each as the document named it then.
    shows: Vec<(Named, Thing)>,
    /// The same, as given last.
    given: Option<Things>,
    /// The first of these whose screen is to show a view that is more than a picture.
    glass: Option<(NodeId, Glass)>,
}

enum File {
    Model(Arc<Model>),
    Group(Arc<Group>),
    Refused(String),
}

impl Stands {
    /// Takes in what the document names now, or that it has no world: the things to show.
    pub fn named(&mut self, named: Option<World>) -> Option<Things> {
        if named.is_none() {
            *self = Stands::default();
        }
        self.named = named;
        self.things()
    }

    /// Takes in the file called `name`, if the document names it still: the things to show.
    pub fn came(&mut self, name: Name, Bytes(bytes): &Bytes) -> Option<Things> {
        let Some(world) = &self.named else { return None };
        let is_model = world.bodies().any(|files| files.first() == Some(&name));
        let mut ahead: BTreeSet<_> = world.ahead.iter().flatten().copied().collect();
        let needed: BTreeSet<_> = world.things.iter().flat_map(|thing| &thing.files).copied().collect();
        ahead.retain(|name| !needed.contains(name));
        let is_ahead = ahead.contains(&name);
        let is_new = matches!(self.files.get(&name), None | Some((File::Refused(_), _)));
        if is_new && (is_ahead || needed.contains(&name)) {
            // The conduit keeps what comes ahead to its own room, and it takes none of the things'.
            let has_room = |files: &BTreeMap<Name, (File, usize)>| {
                let others = files.iter().filter(|(name, _)| !ahead.contains(*name));
                is_ahead || others.map(|(_, (_, bytes))| bytes).sum::<usize>() + bytes.len() <= WORLD_BYTES as usize
            };
            if !has_room(&self.files) {
                // What shows only until another body has come goes first.
                let stays = |name: &Name| needed.contains(name) || ahead.contains(name);
                self.shows.retain(|(shown, _)| shown.files.iter().all(stays));
                self.files.retain(|name, _| stays(name));
            }
            let all: usize = self.files.values().map(|(_, bytes)| bytes).sum();
            if !is_ahead && has_room(&self.files) && all + bytes.len() > (WORLD_BYTES + AHEAD_BYTES) as usize {
                // More than comes ahead: things that went, and may come back.
                self.files.extend(ahead.iter().map(|name| (*name, (File::Refused(NO_ROOM.into()), 0))));
            }
            let file = if !has_room(&self.files) {
                Err(format!("the world has files of over {WORLD_BYTES} bytes"))
            } else if is_model {
                Model::read(bytes).map(|model| File::Model(Arc::new(model))).map_err(|e| e.to_string())
            } else {
                let group = Group::read(bytes).map(|mut group| {
                    in_order(&mut group);
                    File::Group(Arc::new(group))
                });
                group.map_err(|e| e.to_string())
            };
            let bytes = if file.is_ok() { bytes.len() } else { 0 };
            self.files.insert(name, (file.unwrap_or_else(File::Refused), bytes));
        }
        self.things()
    }

    /// The view that shows on a thing's screen, and that thing, if one does. A picture alone is none.
    pub fn screen(&self) -> Option<(NodeId, &Glass, &WidgetInstance)> {
        let (node, glass) = self.glass.as_ref()?;
        let mut things = self.named.iter().flat_map(|world| &world.things);
        let (_, view) = things.find(|thing| thing.node == *node)?.screen.as_ref()?;
        Some((*node, glass, view))
    }

    /// The pictures that fill things' screens: of which thing, and on its screen of which name.
    pub fn pictures(&self) -> impl Iterator<Item = (NodeId, &str, PictureRef)> {
        self.named.iter().flat_map(|world| &world.things).filter_map(|thing| {
            let (screen, view) = thing.screen.as_ref()?;
            Some((thing.node, &**screen, picture(view)?))
        })
    }

    /// Takes in that the file called `name`, of a body that is named ahead, does not come: the things to show.
    pub fn no_room(&mut self, name: Name) -> Option<Things> {
        self.files.entry(name).or_insert_with(|| (File::Refused(NO_ROOM.into()), 0));
        self.things()
    }

    /// The things to show: each as it is named once all its files are there, and until then as its node
    /// showed last and in what it played, but where it is to be now. They are those given last, unless
    /// something differs but what they play and from where they are seen. That is as before too until all are whole.
    fn things(&mut self) -> Option<Things> {
        let world @ World { floor, seen, things, .. } = self.named.as_ref()?;
        let (floor, mut shows, mut refused) = (*floor, Vec::new(), Vec::new());
        let mut waits = false;
        if things.len() > GIVEN {
            refused.push(format!("the world has {} things: none past {GIVEN} is drawn", things.len()));
        }
        for (nth, named) in things.iter().enumerate().take(GIVEN) {
            match self.whole(nth, named) {
                Some(Ok(thing)) => shows.push((named.clone(), thing)),
                Some(Err(e)) => refused.push(format!("thing {nth} of the world is not drawn: {e}")),
                None => {
                    waits = true;
                    let last = self.shows.iter().find(|(shown, _)| shown.node == named.node);
                    let there = |((shown, last), pose): (&(Named, Thing), _)| {
                        (shown.clone(), Thing { nth, pose, in_sky: named.in_sky, ..last.clone() })
                    };
                    shows.extend(last.zip(named.pose).map(there));
                }
            }
        }
        let last = || self.given.as_ref().and_then(|given| given.seen.clone());
        let seen = match seen.as_ref().map(Seen::checked) {
            Some(_) if floor => {
                refused.push("the world is not seen from elsewhere: the shell's floor is in it".into());
                None
            }
            Some(Err(why)) => {
                refused.push(format!("the world is not seen from elsewhere: {why}"));
                last()
            }
            Some(Ok(seen)) if waits => last().or(Some(seen)),
            seen => seen.and_then(Result::ok),
        };
        self.glass = None;
        let mut has_view = false;
        for (nth, named) in things.iter().enumerate() {
            let Some((name, view)) = &named.screen else { continue };
            let is_picture = picture(view).is_some();
            if !is_picture && mem::replace(&mut has_view, true) {
                continue;
            }
            let Some((_, thing)) = shows.iter().find(|(shown, _)| shown.node == named.node) else { continue };
            if is_picture {
                if thing.model.screens.iter().all(|screen| screen.name != *name) {
                    refused.push(format!("thing {nth} of the world has no screen {name:?}"));
                }
                continue;
            }
            self.glass = Glass::of(&thing.model, &thing.groups, name, named.columns).map(|glass| (named.node, glass));
            if self.glass.is_none() {
                refused.push(format!("thing {nth} of the world has no screen {name:?} with room for a line"));
            }
        }
        self.shows = shows;
        let used: BTreeSet<_> =
            world.bodies().chain(self.shows.iter().map(|(shown, _)| &shown.files)).flatten().collect();
        self.files.retain(|name, _| used.contains(name));
        let same = |given: &Things| {
            let as_many = given.floor == floor && given.len() == self.shows.len() && *given.refused == refused;
            as_many && given.iter().zip(&self.shows).all(|(given, (_, thing))| given.is(thing))
        };
        if !self.given.as_ref().is_some_and(same) {
            let shows = self.shows.iter().map(|(_, thing)| thing.clone());
            let mut given = Things::new(floor, shows);
            given.refused = refused.into();
            self.given = Some(given);
        }
        let given = self.given.as_mut()?;
        let plays: Vec<_> = self.shows.iter().map(|(named, _)| (named.node, named.plays.clone())).collect();
        if *given.plays != plays {
            given.plays = plays.into();
        }
        given.seen = seen;
        Some(given.clone())
    }

    /// The `nth` thing, if all its files are there, or why it will never be drawn.
    fn whole(&self, nth: usize, &Named { node, ref files, pose, in_sky, .. }: &Named) -> Option<Result<Thing, &str>> {
        let (Some((model, names)), Some(pose)) = (files.split_first(), pose) else {
            return Some(Err("the document has no files for it, or no pose"));
        };
        let model = match &self.files.get(model)?.0 {
            File::Model(model) => model.clone(),
            File::Group(_) => return Some(Err("its first file is no model")),
            File::Refused(why) => return Some(Err(why)),
        };
        if !model.groups.iter().map(|placed| &placed.group).eq(names) {
            return Some(Err("its files are not those that its model names"));
        }
        let group = |name| match &self.files.get(name)?.0 {
            File::Group(group) => Some(Ok(group.clone())),
            File::Model(_) => Some(Err("a model is among its groups")),
            File::Refused(why) => Some(Err(why.as_str())),
        };
        let groups = names.iter().map(group).collect::<Option<Result<_, _>>>()?;
        Some(groups.map(|groups| Thing { node, nth, model, groups, pose, in_sky }))
    }
}

/// The picture that this view is, if it is nothing else.
fn picture(view: &WidgetInstance) -> Option<PictureRef> {
    let is_image = CoreWidget::from_type(&view.kind) == Some(CoreWidget::Image) && view.children.is_empty();
    PictureRef::all_in(view).pop().filter(|_| is_image)
}

#[cfg(test)]
mod tests {
    use models::{Clip, Detail, Material, Pose, name};
    use s4_conduit::{
        s4_protocol::{CORE_MAJOR, Identifier, NodeId, TypeRef},
        world::{self, Plays},
    };
    use std::time::Duration;

    use super::*;
    use crate::gpu::{board, cube};

    /// The files of a cube of this material: its model's, and its group's, which all have.
    fn files(material: Material) -> [Vec<u8>; 2] {
        let (model, group) = cube(material, Detail::High);
        model.files(&[&group]).unwrap().try_into().unwrap()
    }

    /// The thing of `node`, of these files, so far to the right.
    fn thing(node: NodeId, files: &[Vec<u8>], right: f32) -> Named {
        let pose = Some(Pose { at: [right, 0.0, -3.0], ..Pose::IDENTITY });
        Named {
            node,
            files: files.iter().map(|file| name(file)).collect(),
            pose,
            in_sky: false,
            plays: Plays::default(),
            screen: None,
            columns: *world::ACROSS.start(),
        }
    }

    /// Of each thing that shows: which it is, its material, and how far to the right it is.
    fn shows(things: Option<Things>) -> Vec<(usize, Material, f32)> {
        things.unwrap().iter().map(|thing| (thing.nth, thing.model.groups[0].material, thing.pose.at[0])).collect()
    }

    fn refused(stands: &Stands) -> Vec<String> {
        stands.given.as_ref().unwrap().refused.to_vec()
    }

    fn world(things: Vec<Named>) -> Option<World> {
        Some(World { floor: true, seen: None, pulled: false, things, ahead: vec![] })
    }

    fn came(stands: &mut Stands, file: &[u8]) -> Vec<(usize, Material, f32)> {
        shows(stands.came(name(file), &Bytes(file.to_vec())))
    }

    /// A place so high up.
    fn to(up: f32) -> Pose {
        Pose { at: [0.0, up, 0.0], ..Pose::IDENTITY }
    }

    /// A thing shows once all its files are there, in whatever order they come. As it is to look
    /// otherwise it shows as before until those files are there, but at its new place.
    #[test]
    fn a_thing_shows_once_it_is_whole() {
        use Material::{Metal, Satin};
        let [satin, metal] = [Satin, Metal].map(files);
        let mut stands = Stands::default();
        assert!(shows(stands.named(world(vec![thing(7, &satin, 0.0), thing(8, &metal, 1.0)]))).is_empty());
        assert!(came(&mut stands, &metal[1]).is_empty());
        assert_eq!(came(&mut stands, &metal[0]), [(1, Metal, 1.0)]);
        assert_eq!(came(&mut stands, &satin[0]), [(0, Satin, 0.0), (1, Metal, 1.0)]);
        stands.named(world(vec![thing(7, &satin, 0.0)]));
        assert_eq!(shows(stands.named(world(vec![thing(7, &metal, 2.0)]))), [(0, Satin, 2.0)]);
        assert_eq!(came(&mut stands, &metal[0]), [(0, Metal, 2.0)]);
        assert!(stands.named(None).is_none());
        // One that was on its way as the world went.
        assert!(stands.came(name(&metal[1]), &Bytes(metal[1].clone())).is_none());
        assert!(shows(stands.named(world(vec![thing(7, &metal, 2.0)]))).is_empty(), "nothing is kept of a world gone");
    }

    /// It stands in the sky from when its app says so, also while it still shows as before, and no longer.
    #[test]
    fn a_thing_goes_to_the_sky_and_back() {
        let [satin, metal] = [Material::Satin, Material::Metal].map(files);
        let mut stands = Stands::default();
        stands.named(world(vec![thing(7, &satin, 1.0)]));
        satin.iter().for_each(|file| _ = came(&mut stands, file));
        for (files, in_sky) in [(&satin, true), (&metal, true), (&satin, false)] {
            let things = stands.named(world(vec![Named { in_sky, ..thing(7, files, 1.0) }])).unwrap();
            assert_eq!(things.iter().map(|thing| thing.in_sky).collect::<Vec<_>>(), [in_sky]);
        }
    }

    /// One that is nowhere for a while keeps its files, which no app sends again, and comes back as it is
    /// somewhere.
    #[test]
    fn a_thing_that_is_nowhere_comes_back() {
        let satin = files(Material::Satin);
        let somewhere = thing(7, &satin, 1.0);
        let nowhere = Named { pose: None, ..somewhere.clone() };
        for begins in [&somewhere, &nowhere] {
            let mut stands = Stands::default();
            stands.named(world(vec![begins.clone()]));
            satin.iter().for_each(|file| _ = came(&mut stands, file));
            assert!(shows(stands.named(world(vec![nowhere.clone()]))).is_empty() && refused(&stands).len() == 1);
            assert_eq!(shows(stands.named(world(vec![somewhere.clone()]))), [(0, Material::Satin, 1.0)]);
        }
    }

    /// A world without the shell's floor, seen from so high up, that names the bodies of these files ahead.
    fn with_ahead(things: Vec<Named>, ahead: &[&[Vec<u8>]], up: f32) -> Option<World> {
        let seen = world::Seen { way: vec![(Some(to(up)), Duration::from_secs(1))], fades: false };
        let ahead = ahead.iter().map(|files| files.iter().map(|file| name(file)).collect()).collect();
        Some(World { floor: false, seen: Some(seen), pulled: false, things, ahead })
    }

    fn is_seen(things: &Things) -> Pose {
        things.seen.as_ref().unwrap().way[0].0
    }

    /// The files of a body that is named ahead come and stay, and nothing else comes of that until a thing has it,
    /// which then shows at once and holds up no way.
    #[test]
    fn a_body_named_ahead_is_there_as_a_thing_needs_it() {
        let [satin, metal] = [Material::Satin, Material::Metal].map(files);
        let mut stands = Stands::default();
        let one = || vec![thing(7, &satin, 0.0)];
        stands.named(with_ahead(one(), &[], 0.0));
        satin.iter().for_each(|file| _ = came(&mut stands, file));
        let first = stands.named(with_ahead(one(), &[&metal], 1.0)).unwrap();
        assert_eq!(is_seen(&first), to(1.0));
        for file in &metal {
            assert!(first.are(&stands.came(name(file), &Bytes(file.clone())).unwrap()));
        }
        let both = vec![thing(7, &satin, 0.0), thing(8, &metal, 1.0)];
        let next = stands.named(with_ahead(both, &[], 2.0)).unwrap();
        assert_eq!((next.len(), is_seen(&next)), (2, to(2.0)));
        stands.named(with_ahead(one(), &[], 2.0));
        assert_eq!(stands.files.len(), 2, "nothing is kept of what is named no longer");
    }

    /// One for which there is no room, or that can't be read, makes no other world. A thing that has it is not drawn,
    /// which is said, and holds up no way. It is once the files came after all.
    #[test]
    fn a_body_named_ahead_may_not_come() {
        let [satin, metal] = [Material::Satin, Material::Metal].map(files);
        let mut stands = Stands::default();
        let one = || vec![thing(7, &satin, 0.0)];
        stands.named(with_ahead(one(), &[], 0.0));
        satin.iter().for_each(|file| _ = came(&mut stands, file));
        let first = stands.named(with_ahead(one(), &[&metal, &[vec![9; 10]]], 0.0)).unwrap();
        assert!(first.are(&stands.came(name(&[9; 10]), &Bytes(vec![9; 10])).unwrap()));
        for file in &metal {
            assert!(first.are(&stands.no_room(name(file)).unwrap()));
        }
        let both = || vec![thing(7, &satin, 0.0), thing(8, &metal, 1.0)];
        let next = stands.named(with_ahead(both(), &[], 1.0)).unwrap();
        assert_eq!((next.len(), is_seen(&next)), (1, to(1.0)));
        assert_eq!(refused(&stands), [format!("thing 1 of the world is not drawn: {NO_ROOM}")]);
        stands.named(with_ahead(one(), &[], 1.0));
        stands.named(with_ahead(both(), &[], 1.0));
        metal.iter().for_each(|file| _ = came(&mut stands, file));
        assert_eq!(stands.given.as_ref().unwrap().len(), 2);
    }

    /// The things have as much room beside what is ahead as without it, and none goes for that. Of things that went
    /// more may be ahead than what comes so, and that makes room for others.
    #[test]
    fn what_is_ahead_keeps_nothing_out() {
        let [satin, metal, glazed] = [Material::Satin, Material::Metal, Material::Glazed].map(files);
        let [room, more] = [WORLD_BYTES, AHEAD_BYTES].map(|bytes| bytes as usize);
        for (ahead, stays) in [(more, true), (more + 1, false)] {
            let mut stands = Stands::default();
            stands.named(with_ahead(vec![thing(7, &satin, 0.0)], &[], 0.0));
            satin.iter().for_each(|file| _ = came(&mut stands, file));
            // The group, which all have, takes all the room of the things but for one model, and that shows until another
            // has come.
            let model = glazed[0].len();
            stands.files.get_mut(&name(&satin[1])).unwrap().1 = room - model;
            stands.files.get_mut(&name(&satin[0])).unwrap().1 = model;
            stands.named(with_ahead(vec![thing(7, &glazed, 0.0)], &[&metal], 0.0));
            assert_eq!(came(&mut stands, &metal[0]), [(0, Material::Satin, 0.0)]);
            stands.files.get_mut(&name(&metal[0])).unwrap().1 = ahead;
            assert_eq!(came(&mut stands, &glazed[0]), [(0, Material::Glazed, 0.0)]);
            // One that there is no room for takes none from what is ahead.
            let other = [vec![9; 10]];
            stands.named(with_ahead(vec![thing(7, &glazed, 0.0), thing(9, &other, 0.0)], &[&metal], 0.0));
            assert_eq!(came(&mut stands, &other[0]), [(0, Material::Glazed, 0.0)]);
            let both = vec![thing(7, &glazed, 0.0), thing(8, &metal, 0.0)];
            assert_eq!(stands.named(with_ahead(both, &[], 0.0)).unwrap().len(), 1 + usize::from(stays));
        }
    }

    /// They are the same things, for which no other world is made, unless something differs.
    #[test]
    fn things_that_stay_are_the_same() {
        let satin = files(Material::Satin);
        let mut stands = Stands::default();
        let named = |right| world(vec![thing(7, &satin, right)]);
        stands.named(named(0.0));
        stands.came(name(&satin[0]), &Bytes(satin[0].clone()));
        let first = stands.came(name(&satin[1]), &Bytes(satin[1].clone())).unwrap();
        // A file that nothing names, too.
        let other = stands.came([0; 32], &Bytes(vec![])).unwrap();
        assert!(first.are(&stands.named(named(0.0)).unwrap()) && first.are(&other));
        assert!(!first.are(&stands.named(named(0.1)).unwrap()));
        let without = named(0.1).map(|world| World { floor: false, ..world });
        assert!(!stands.named(without).unwrap().floor);
    }

    /// They are the same things too as they are seen from elsewhere, once all are there. It has to be a way of places,
    /// and a world without the shell's floor: else it is seen as before, and that is said.
    #[test]
    fn things_are_the_same_from_everywhere() {
        let satin = files(Material::Satin);
        let mut stands = Stands::default();
        let to = |up| (Some(to(up)), Duration::from_secs(1));
        let seen =
            |things: Things| things.seen.map(|seen| seen.way.iter().map(|(pose, _)| pose.at[1]).collect::<Vec<_>>());
        let mut named = |floor, way: &[_], things: &[Named]| {
            let seen = Some(world::Seen { way: way.to_vec(), fades: false });
            stands.named(Some(World { floor, seen, pulled: false, things: things.to_vec(), ahead: vec![] })).unwrap()
        };
        let one = [thing(7, &[], 0.0)];
        let first = named(false, &[to(-1.0)], &one);
        let second = named(false, &[to(-3.0), to(-2.0)], &one);
        assert!(second.are(&first) && seen(first) == Some(vec![-1.0]) && seen(second) == Some(vec![-3.0, -2.0]));
        // One whose files are to come.
        let two = [one[0].clone(), thing(8, &satin, 0.0)];
        assert_eq!(seen(named(false, &[to(-4.0)], &two)), Some(vec![-3.0, -2.0]));
        for (way, why) in [
            (vec![], "no place"),
            (vec![to(-1.0), (None, Duration::ZERO), to(-1.0)], "no number"),
            (vec![to(-1.0), to(-1e3), to(-1.0)], "too far"),
            (vec![to(-1.0); 9], "too many"),
        ] {
            let things = named(false, &way, &one);
            assert!(things.refused.iter().any(|refused| refused.contains(why)), "{:?}", things.refused);
            assert_eq!(seen(things), Some(vec![-3.0, -2.0]));
        }
        let floor = named(true, &[to(-1.0)], &one);
        assert!(floor.seen.is_none() && floor.refused.iter().any(|refused| refused.contains("floor")));
        named(false, &[to(-3.0)], &two);
        satin.iter().for_each(|file| _ = came(&mut stands, file));
        let way = vec![to(-4.0)];
        let last = stands.named(Some(World {
            floor: false,
            seen: Some(world::Seen { way, fades: true }),
            pulled: false,
            things: two.to_vec(),
            ahead: vec![],
        }));
        let last = last.unwrap();
        // The first way of a world has another made, which keeps what it needs for that.
        let still = World { floor: false, seen: None, pulled: false, things: two.into(), ahead: vec![] };
        let still = stands.named(Some(still)).unwrap();
        assert!(still.len() == 1 && still.seen.is_none() && !still.are(&last));
        assert_eq!(seen(last), Some(vec![-4.0]));
    }

    /// They are the same things too as another clip is to play, which it does at once. But what is named with
    /// another body begins with that: until it is whole the last one plays what it did, where the thing is now.
    #[test]
    fn a_thing_plays_with_its_body() {
        let (mut model, group) = cube(Material::Satin, Detail::High);
        model.clips =
            ["wave", "nod"].map(|name| Clip { name: name.into(), length: 1, repeats: false, tracks: vec![] }).into();
        let old = model.files(&[&group]).unwrap();
        let new = files(Material::Metal);
        let named = |files: &[Vec<u8>], right: f32, clip: &str, again: u64| {
            let plays = Plays { clip: Some(clip.into()), then: None, again, at: None };
            world(vec![Named { plays, ..thing(7, files, right) }])
        };
        let plays = |things: &Things| {
            let [(7, Plays { clip: Some(clip), again, .. })] = &things.plays[..] else { panic!("{:?}", things.plays) };
            (things[0].model.groups[0].material, things[0].pose.at[0], clip.clone(), *again)
        };
        let mut stands = Stands::default();
        stands.named(named(&old, 0.0, "wave", 0));
        old.iter().for_each(|file| _ = came(&mut stands, file));
        let waves = stands.named(named(&old, 0.0, "wave", 0)).unwrap();
        let nods = stands.named(named(&old, 0.0, "nod", 1)).unwrap();
        assert!(plays(&waves).2 == "wave" && nods.are(&waves));
        let was = |right| (Material::Satin, right, "nod".to_owned(), 1);
        assert_eq!(plays(&nods), was(0.0));
        // Also what the last body has, and what comes while the files are on their way.
        for (right, clip, again) in [(1.0, "wave", 1), (1.0, "nod", 2), (2.0, "bow", 3)] {
            assert_eq!(plays(&stands.named(named(&new, right, clip, again)).unwrap()), was(right));
        }
        // Its group, which the last has too, is there.
        came(&mut stands, &new[0]);
        assert_eq!(plays(stands.given.as_ref().unwrap()), (Material::Metal, 2.0, "bow".to_owned(), 3));
    }

    /// The view on a thing's screen shows once that does, as the document has it now: the first that names one. The log
    /// is told of a name that its model doesn't have.
    #[test]
    fn a_things_screen_shows_a_view() {
        let (model, groups) = board();
        let files = model.files(&groups.each_ref()).unwrap();
        let text = TypeRef::new(Identifier::new("s4.text").unwrap(), CORE_MAJOR).unwrap();
        let view = |id| WidgetInstance::leaf(id, text.clone());
        let named =
            |node, screen: &str, id| Named { screen: Some((screen.into(), view(id))), ..thing(node, &files, 0.0) };
        let shows = |stands: &Stands| stands.screen().map(|(node, _, view)| (node, view.id));
        let mut stands = Stands::default();
        let things = [thing(6, &files, 0.0), named(7, "front", 1), named(8, "front", 2)];
        stands.named(world(things.to_vec()));
        assert_eq!(shows(&stands), None);
        files.iter().for_each(|file| _ = came(&mut stands, file));
        assert_eq!(shows(&stands), Some((7, 1)));
        let first = stands.named(world(vec![named(7, "front", 3)])).unwrap();
        assert_eq!(shows(&stands), Some((7, 3)));
        assert!(first.are(&stands.named(world(vec![named(7, "front", 4)])).unwrap()), "no other world is made");
        let comes = Named { screen: Some(("front".into(), view(5))), ..thing(9, &[files[0].clone(), vec![1]], 0.0) };
        stands.named(world(vec![comes, named(7, "front", 4)]));
        assert_eq!(shows(&stands), None);
        stands.named(world(vec![named(7, "back", 5)]));
        assert!(shows(&stands).is_none() && refused(&stands)[0].contains("no screen \"back\""));
    }

    /// Any number of things have a picture on their screens, and the first with another view shows that, though one
    /// with a picture is before it. An image without a picture is another view: its alt shows.
    #[test]
    fn things_screens_have_pictures() {
        let (model, groups) = board();
        let files = model.files(&groups.each_ref()).unwrap();
        let image = TypeRef::new(Identifier::new("s4.image").unwrap(), CORE_MAJOR).unwrap();
        let of = |width| PictureRef { digest: [width as u8; 32], width, height: 1 };
        let named = |node, screen: &str, of: Option<PictureRef>| {
            let mut view = WidgetInstance::leaf(node, image.clone());
            view.props.extend(of.map(|of| ("picture".into(), of.into())));
            Named { screen: Some((screen.into(), view)), ..thing(node, &files, 0.0) }
        };
        let mut stands = Stands::default();
        let things = [named(1, "front", Some(of(1))), named(2, "front", None), named(3, "back", Some(of(3)))];
        stands.named(world(things.to_vec()));
        files.iter().for_each(|file| _ = came(&mut stands, file));
        assert_eq!(stands.pictures().collect::<Vec<_>>(), [(1, "front", of(1)), (3, "back", of(3))]);
        assert_eq!(stands.screen().map(|(node, ..)| node), Some(2));
        assert_eq!(refused(&stands), ["thing 2 of the world has no screen \"back\""]);
    }

    /// One whose files are not a model and the groups that it names is not drawn, and the others are.
    #[test]
    fn a_broken_thing_is_left_out() {
        let [satin, metal] = [Material::Satin, Material::Metal].map(files);
        let [model, group] = satin;
        for (files, why) in [
            (vec![], "the document has no files for it"),
            (vec![model.clone()], "its files are not those"),
            (vec![model.clone(), group.clone(), group.clone()], "its files are not those"),
            (vec![model, vec![1, 2, 3]], "its files are not those"),
            (vec![vec![9; 10]], ""),
        ] {
            let mut stands = Stands::default();
            let named = world(vec![thing(1, &files, 0.0), thing(2, &metal, 0.0)]);
            stands.named(named.clone());
            for file in files.iter().chain(&metal) {
                stands.came(name(file), &Bytes(file.clone()));
            }
            assert_eq!(shows(stands.named(named)), [(1, Material::Metal, 0.0)]);
            let says = format!("thing 0 of the world is not drawn: {why}");
            let refused = refused(&stands);
            assert!(refused.len() == 1 && refused[0].starts_with(&says), "{refused:?}");
        }
    }

    /// There is room for so many bytes of files, and what goes leaves its own to others.
    #[test]
    fn a_world_has_room_for_so_many_bytes() {
        let satin = files(Material::Satin);
        let mut stands = Stands::default();
        let named = world(vec![thing(1, &satin, 0.0)]);
        stands.named(named.clone());
        let model = File::Model(Arc::new(Model::read(&satin[0]).unwrap()));
        stands.files.insert(name(&satin[0]), (model, WORLD_BYTES as usize - satin[1].len() + 1));
        assert!(came(&mut stands, &satin[1]).is_empty());
        assert!(refused(&stands)[0].contains("bytes"));
        stands.named(world(vec![]));
        stands.named(named);
        came(&mut stands, &satin[0]);
        assert_eq!(came(&mut stands, &satin[1]).len(), 1);
    }

    /// What shows only until another body has come takes room too, and goes if that needs it. A file that comes
    /// again takes none.
    #[test]
    fn what_is_kept_to_show_is_counted() {
        let [satin, metal] = [Material::Satin, Material::Metal].map(files);
        let never = vec![vec![9; 10]];
        for (spare, stays) in [(metal[0].len(), true), (metal[0].len() - 1, false)] {
            let mut stands = Stands::default();
            stands.named(world(vec![thing(1, &satin, 0.0)]));
            satin.iter().for_each(|file| _ = came(&mut stands, file));
            stands.files.get_mut(&name(&satin[0])).unwrap().1 = WORLD_BYTES as usize - satin[1].len() - spare;
            assert_eq!(came(&mut stands, &satin[0]), [(0, Material::Satin, 0.0)]);
            let next = world(vec![thing(1, &never, 0.0), thing(2, &metal, 0.0)]);
            assert_eq!(shows(stands.named(next)), [(0, Material::Satin, 0.0)]);
            let last = stays.then_some((0, Material::Satin, 0.0));
            assert_eq!(
                came(&mut stands, &metal[0]),
                Vec::from_iter(last.into_iter().chain([(1, Material::Metal, 0.0)]))
            );
            stands.named(world(vec![thing(2, &metal, 0.0)]));
            assert_eq!(stands.files.len(), 2, "nothing is kept of what has gone");
        }
    }

    /// One past those that are looked at has its files, which no app sends again, and shows once it is one of
    /// the first.
    #[test]
    fn a_world_shows_so_many_things() {
        let satin = files(Material::Satin);
        let mut stands = Stands::default();
        let mut things: Vec<_> = (0..GIVEN as u64).map(|node| thing(node, &[], 0.0)).collect();
        things.push(thing(1000, &satin, 0.0));
        stands.named(world(things.clone()));
        satin.iter().for_each(|file| assert!(came(&mut stands, file).is_empty()));
        assert_eq!(refused(&stands).len(), 1 + GIVEN);
        assert_eq!(shows(stands.named(world(things.split_off(1)))), [(GIVEN - 1, Material::Satin, 0.0)]);
    }
}
