//! The world behind the panels: a floor of hexagons under a sky, and the things on it, drawn by
//! `world.wgsl` first of all, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    mem,
    ops::{Deref, Range},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ash::vk;
use models::{Detail, Group, Material, Model, Placed, Pose, limits};
use s4_conduit::{
    s4_protocol::NodeId,
    world::{FLOOR, Plays, REACH},
};
use scenery::{HIGHEST, HILLS, HORIZON, LOWEST, TILES, Texture, Textures};
use spatial::Matrix;

use super::{
    Binding, Draws, Gpu, Images, Mesh, Pipeline, STAGES, Shader, Staging, bytes, images, linear, mesh,
    moves::{Moves, Place},
    near,
    picture::{PART, lock},
    pipeline,
    screen::{Filled, Fills, Hung, Looked, On, Opening, Pane, Small},
    set_layout, shader,
    sharp::{Covers, Piece},
    sight::{Seen, Sight, shows},
    staged,
    sway::Sway,
};
use crate::{
    Result,
    rare::{self, Rare},
    scene::{Eye, Leans},
    watch::{Gives, Step, Watch},
};

/// How far away the floor ends, all but in haze there, and the sky is, in metres. What is further is over the
/// sky all the same, as that is drawn first and has no depth.
const FAR: f32 = 60.0;
const SKY: f32 = 70.0;
/// How long the leaves take to sway once, across and away, and how far, of their picture; and
/// how long the clouds take to drift by the whole of theirs.
const SWAYS: [Duration; 2] = [Duration::from_millis(10_500), Duration::from_millis(13_400)];
const SWAY: f32 = 0.012;
const DRIFTS: Duration = Duration::from_secs(625);
/// How long until it is drawn again where nothing else asks for a frame: the clouds and the shade go by
/// a pixel or two at most in that time, and their edges are soft. It is also how it comes to show once
/// it is made, which nothing else tells of.
const AGAIN: Duration = Duration::from_millis(100);
/// The colour of a thing's screen, as no view is on it yet.
const DARK: [u8; 3] = [17, 44, 37];
/// How dark the shade under a thing is that stands on the floor; and how high over it one is that
/// has none.
const SHADE: f32 = 0.6;
const ALOFT: f32 = 1.5;
/// How much of a sphere round the eye the glasses' view is, as a solid angle.
const VIEW: f32 = 0.28;
/// How many views the shades of a world cover before they fade, all of them together: one thing near can
/// have a shade as large as the view. As they are blended, each is drawn in full, whatever is over it: one
/// view of shade takes the A733's GPU 2.3 ms a frame. Reckoned by where the viewer is, not by where they
/// look, so that none goes as they turn their head.
const SHADED: f32 = 1.0;
/// How many more until none is left.
const FADES: f32 = 0.1;
/// How large a thing looks at the least to be drawn in high detail, its longest side to its distance: about where
/// the glasses stop showing the difference.
const SMALL: f32 = 0.17;
/// The world doesn't leave out high detail if that is no more triangles than this in all, nor its lightest things, up to
/// so many in all: they take the A733's GPU 0.2 to 0.5 ms a frame, by what `MOST` says. Nor the high detail of what is
/// round the things that keep their own, up to so many in all: without it the plants round an agent near by would be a
/// few spikes.
const LITTLE: usize = 4000;
/// How much of an eye's view the thing with the view takes up at the most to be as sharp as the panels, by a box about
/// it, and how much it may take up to become so: at 0.23 that takes the A733's GPU 1.5 to 2.3 ms a frame more, of the
/// 2 to 3 that a world leaves it, and longer the larger it is. Between the two it stays as it is, as what moves may go to
/// and fro.
const FILLS: [f32; 2] = [0.28, 0.25];
/// The same of the things with pictures, all of them together, which come before that one. In a room of an app 0.12 took
/// that GPU 1.5 ms more than with none of them sharp; and 0.345, seen from nearer, 2.6 more than the 8.7 of the same view
/// with none, with 11.5 for all of the frame: close to the most that it has.
const PICTURES_FILL: [f32; 2] = [0.35, 0.3];
/// How much of it any of them takes up at the least, and to become so: what is smaller is not what one looks at.
const LOOKS: [f32; 2] = [0.01, 0.015];
/// The most things that a world draws, and the most corners and triangles of all of them together.
/// It is an outer limit and no promise of 60 frames a second: five agents of 48,000 triangles take the
/// A733's GPU some 2 ms a frame, but as many that all face the eye, each a few pixels large, take 6, and
/// it has 4 left beside the panels and the rest of a world.
const MOST: [usize; 3] = [32, 40_000, 50_000];
/// The most corners and triangles of high detail that a world keeps besides, to draw what comes near in that.
const KEPT: [usize; 2] = [160_000, 200_000];
/// The most parts of all of them together: the thread of the frames reckons where each is, for every frame.
const PARTS: usize = 256;
/// The places for them, each an instance's. Nothing is at the first: Mesa's PowerVR driver has instance 0 read its
/// place from anywhere if another was drawn before it, and the GPU faults (26.3.2, `pvr_update_draw_state`).
pub(super) const PLACES: usize = 1 + PARTS;
/// How many of the things that an app names in its world are looked at.
pub(crate) const GIVEN: usize = 64;
/// How many of a world's faults a line of the log has.
const FAULTS: usize = 3;

/// A corner of the floor, or of the sky from the eye, and where in its first picture.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    at: [f32; 3],
    uv: [f32; 2],
}

impl Vertex {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Vertex>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Vertex, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
        ],
    };
}

/// A corner of a thing, in the frame of the part that moves it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Corner {
    at: [f32; 3],
    normal: [f32; 3],
    /// Its colour, as open to the light as it is, and as its alpha which of the light's balls it is
    /// lit as.
    color: [u8; 4],
}

impl Corner {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Corner>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, at)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, normal)),
            (vk::Format::R8G8B8A8_UNORM, mem::offset_of!(Corner, color)),
        ],
    };
}

/// A corner of the shade under a thing: where on the floor, where from the shade's middle, whose
/// edge is 1 away, and how dark that is.
#[repr(C)]
#[derive(Clone, Copy)]
struct Shade {
    at: [f32; 3],
    out: [f32; 2],
    dark: f32,
}

impl Shade {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Shade>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Shade, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Shade, out)),
            (vk::Format::R32_SFLOAT, mem::offset_of!(Shade, dark)),
        ],
    };

    /// That of a thing with these ends, round and a little wider than it.
    fn under([[left, right], [bottom, _], [back, front]]: Ends) -> [Shade; 4] {
        let dark = SHADE * (1.0 - (bottom - FLOOR) / ALOFT).clamp(0.0, 1.0);
        [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out| {
            let [x, z] = [(left, right, out[0]), (back, front, out[1])]
                .map(|(from, to, out)| (from + to) / 2.0 + 0.6 * (to - from) * out);
            Shade { at: [x, FLOOR, z], out, dark }
        })
    }

    /// How much of a view one with these corners covers at the most, whichever way one looks.
    fn covers([from, .., to]: &[Shade; 4]) -> f32 {
        // The solid angle over the floor between straight below the eye and there.
        let until = |x: f32, z: f32| (x * z / (-FLOOR * (x * x + z * z + FLOOR * FLOOR).sqrt())).atan();
        let ([left, _, back], [right, _, front]) = (from.at, to.at);
        let covers = until(right, front) - until(left, front) - until(right, back) + until(left, back);
        (covers / VIEW).min(1.0)
    }

    /// The same with so many views of shade `left`, less what it covers: past those it fades
    /// over `FADES`, and then there is none, nor any after it. A thing that comes down below
    /// `ALOFT` counts whole at once, as its shade costs, however faint: it may take that of one after it.
    fn fitted(shade: [Shade; 4], left: &mut f32) -> Option<[Shade; 4]> {
        *left -= Shade::covers(&shade);
        let part = (1.0 + *left / FADES).min(1.0);
        (part > 0.0).then(|| shade.map(|corner| Shade { dark: part * corner.dark, ..corner }))
    }
}

/// What `world.wgsl` is told of a frame, as it lays it out.
#[repr(C)]
pub(super) struct Told {
    pub clip: Matrix,
    pub eye: [f32; 3],
    drift: f32,
    pub horizon: [f32; 3],
    sky_to: f32,
    sway: [f32; 2],
    pub gone: f32,
}

/// The things of a world, and whether the shell's floor is under them. Others are other `Things`, also if
/// a single one has changed.
#[derive(Clone)]
pub struct Things {
    pub floor: bool,
    each: Arc<[Thing]>,
    /// What they play, by their nodes. They are the same things as it changes.
    pub plays: Arc<[(NodeId, Plays)]>,
    /// Where their world's origin is to be from the eye, if not at it. They are the same things as this changes.
    pub seen: Option<Seen>,
    /// The view on the screen of one of them. They are the same things as it changes.
    pub small: Option<Arc<Small>>,
    /// The pictures that fill others' screens. They are the same things as these change.
    pub pictures: Arc<[Fills]>,
    /// Why others are not among them, for the log.
    pub refused: Arc<[String]>,
}

impl Things {
    pub fn new(floor: bool, each: impl IntoIterator<Item = Thing>) -> Things {
        let each = each.into_iter().collect();
        let (plays, pictures, refused) = Default::default();
        Things { floor, each, plays, seen: None, small: None, pictures, refused }
    }

    /// Whether they are these, and not only like them; but none are as good as none. A world that is to be seen from
    /// elsewhere for the first time is another: it keeps more of its things.
    pub fn are(&self, other: &Things) -> bool {
        let none = self.is_empty() && other.is_empty();
        let same = self.floor == other.floor && self.refused == other.refused;
        same && (none || Arc::ptr_eq(&self.each, &other.each) && self.seen.is_some() == other.seen.is_some())
    }

    /// Whether something in it is to be looked at, a view or a picture on a screen, which their world may sway about.
    pub fn may_sway(&self) -> bool {
        !self.floor && (self.small.is_some() || !self.pictures.is_empty())
    }
}

/// None, on the shell's floor: the shell's own world.
impl Default for Things {
    fn default() -> Self {
        Things::new(true, [])
    }
}

impl Deref for Things {
    type Target = [Thing];

    fn deref(&self) -> &[Thing] {
        &self.each
    }
}

/// The world behind the panels, and the next, as its things change: a thread makes each, as that takes a
/// while. It is only a backdrop: if none can be made, that is said, and all goes on without.
pub struct Backdrop {
    world: Option<Arc<World>>,
    /// Where the next comes, if one is asked for.
    made: Option<Receiver<World>>,
    /// The thread, and where it is asked. It ends once nothing can ask it.
    maker: Option<(Sender<Asked>, JoinHandle<()>)>,
    /// What is in the world made last, or in the next.
    things: Things,
    watch: Watch,
    /// Whether something of it is before the panels, as the thread found last; of which things, and from where they
    /// are seen; and whether the panels are to be nearer.
    found: Arc<AtomicBool>,
    looked: Option<(Weak<[Thing]>, Pose)>,
    is_near: bool,
}

/// What the maker's thread is asked.
enum Asked {
    /// To make a world of these things, and where it is to go.
    Make(Things, Sender<World>),
    /// To find whether some of these things are before the panels, with their world seen from there.
    Near(Things, Pose),
    /// To free what is done with: so much at once would hold a frame up.
    Free(Box<dyn Send>),
    /// To have the log say how far the world gives way; or nothing more of the last world, as that is gone.
    Says(String),
    Gone,
    /// To have the log say, if there is a line, which things are to play a clip that they don't have.
    Plays(Option<String>),
}

impl Backdrop {
    /// Begins to make the first, of these `things`, for `gpu`.
    pub fn begin(gpu: &Gpu, things: &Things) -> Backdrop {
        let (device, memory, render_pass) = (gpu.device.clone(), gpu.memory, gpu.render_pass);
        let of_picture = gpu.texture_layout;
        let ((ask, asked), (next, made)) = (mpsc::channel(), mpsc::channel());
        let _ = ask.send(Asked::Make(things.clone(), next));
        let found = Arc::new(AtomicBool::new(false));
        let finds = found.clone();
        let makes = move || {
            cores::leave();
            // SAFETY: the GPU's own, which is valid for good.
            let ground = unsafe { Ground::new(device, memory, render_pass, of_picture, Textures::compute()) };
            let Ok(ground) = ground.inspect_err(|e| eprintln!("no world behind the panels: {e}")) else { return };
            let ground = Arc::new(ground);
            // Of what is not drawn at all, of what is left out for the panels, and of clips.
            let mut log = [(); 3].map(|()| Rare::default());
            loop {
                let now = Instant::now();
                log.iter_mut().filter_map(|line| line.due(now)).for_each(|line| eprintln!("{line}"));
                let after = log.iter().filter_map(|line| line.after(now)).min();
                let Ok(first) = rare::next(&asked, after) else { return };
                // Only the one asked for last is waited for.
                let (mut last, mut near) = (None, None);
                for one in first.into_iter().chain(asked.try_iter()) {
                    match one {
                        Asked::Make(things, next) => last = Some((things, next)),
                        Asked::Near(things, seen) => near = Some((things, seen)),
                        Asked::Free(done) => drop(done),
                        Asked::Says(line) => log[1].says(Some(line)),
                        Asked::Plays(line) => log[2].says(line),
                        Asked::Gone => {
                            last = None;
                            log.iter_mut().for_each(|line| line.says(None));
                        }
                    }
                }
                if let Some((things, seen)) = near {
                    finds.store(near::is_near(&things, &seen), Ordering::Relaxed);
                }
                if let Some((things, next)) = last {
                    let (world, faults) = World::new(ground.clone(), &things);
                    log[0].says(in_a_line(&faults));
                    // One that nobody waits for any more is dropped here.
                    let _ = next.send(world);
                }
            }
        };
        let failed = |e: &_| eprintln!("no world behind the panels: no thread to make it: {e}");
        let thread = thread::Builder::new().name("backdrop".into()).spawn(makes).inspect_err(failed);
        let maker = thread.ok().map(|thread| (ask, thread));
        let (things, watch) = (things.clone(), Watch::new());
        Backdrop { world: None, made: Some(made), maker, things, watch, found, looked: None, is_near: false }
    }

    /// Whether the panels are to be nearer in glasses, as something of it would be before them: from when it sets out
    /// to where that is so, until it rests where it isn't.
    pub fn is_near(&mut self) -> bool {
        let to = self.things.seen.as_ref().and_then(|seen| seen.way.last()).map_or(Pose::IDENTITY, |&(to, _)| to);
        let looked = Some((Arc::downgrade(&self.things.each), to));
        if !self.looked.as_ref().zip(looked.as_ref()).is_some_and(|(a, b)| a.0.ptr_eq(&b.0) && a.1 == b.1) {
            self.looked = looked;
            self.asks(Asked::Near(self.things.clone(), to));
        }
        let goes = self.world.as_ref().is_some_and(|world| lock(&world.ground.sight).goes_on());
        self.is_near = self.found.load(Ordering::Relaxed) || self.is_near && goes;
        self.is_near
    }

    /// How long after a frame with it the next is due: at once as long as each copies a part of it, and while a
    /// thing in it moves, so that these are at the display's own pace. None if it isn't there, nor will be.
    pub fn again(&self) -> Option<Duration> {
        match &self.world {
            Some(world) if !world.is_there() || world.goes_on() => Some(Duration::ZERO),
            world => (world.is_some() || self.made.is_some()).then_some(AGAIN),
        }
    }

    /// Whether it sways about something, as the last frame had it.
    pub fn sways(&self) -> bool {
        self.world.as_ref().is_some_and(|world| lock(&world.ground.sway).sways())
    }

    /// Where who looks from a place this way, as long as 1, looks on the view on a screen in it, and how far away that
    /// is, as the last frame had it.
    pub fn looked_on(&self, look: [[f32; 3]; 2]) -> Option<(Looked, f32)> {
        lock(&self.world.as_ref()?.opening).as_ref()?.looked_on(look)
    }

    /// Told, at `now`, how long the GPU `took` for the last frame, if that is known, how many panels are `open`, and whether
    /// the user `types`: the world gives way to them if it took too long, and comes back as there is room, or as one closes.
    pub fn took(&mut self, now: Duration, took: Option<Duration>, open: usize, types: bool) {
        self.watch.opens(now, open);
        let turns = self.watch.types(now, types);
        if let Some(world) = &self.world {
            let gives = world.gives();
            let took = self.watch.frame(now, took, &gives);
            let line = world.leaves(self.watch.left(), took, &gives);
            let line = line.map(|line| match (turns, types) {
                (true, true) => "The user types: nothing in the world is sharper than the rest".into(),
                (true, false) => "The user is done typing: what shows a view or a picture is sharp again".into(),
                (false, _) => line,
            });
            line.into_iter().for_each(|line| self.asks(Asked::Says(line)));
        }
    }

    /// The world to show, if one is to be shown, which `things` are to be in. The frames copy it to the GPU,
    /// and show it once it is there. As others are to be in it, it is the last one until the next is made;
    /// but if none is to be shown, the things go at once, so that the next doesn't begin with them; nor
    /// does it with a floor that it is not to have. What the things play, and from where they are seen, changes in
    /// the world that shows.
    pub fn world(&mut self, things: Option<&Things>) -> Option<&Arc<World>> {
        match self.made.as_ref().map(Receiver::try_recv) {
            Some(Ok(world)) => {
                self.made = None;
                self.becomes(world);
            }
            // It can't be made: the log says why.
            Some(Err(TryRecvError::Disconnected)) => self.made = None,
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let world = self.world.as_ref()?;
        let bare = |floor| World::new(world.ground.clone(), &Things::new(floor, [])).0;
        let nothing = Things::new(self.things.floor, []);
        if things.is_none() {
            self.things.seen = None;
            lock(&world.ground.sight).becomes(None);
        }
        match things {
            None if !self.things.are(&nothing) => {
                let bare = bare(self.things.floor);
                // The next may have come by now.
                let done = (mem::replace(&mut self.things, nothing), self.made.take());
                self.asks(Asked::Free(Box::new(done)));
                self.becomes(bare);
                self.asks(Asked::Gone);
            }
            Some(things) if self.made.is_none() && !things.are(&self.things) => {
                if self.things.is_empty() && things.floor != self.things.floor {
                    let bare = bare(things.floor);
                    self.becomes(bare);
                }
                let last = mem::replace(&mut self.things, things.clone());
                self.asks(Asked::Free(Box::new(last)));
                let (next, made) = mpsc::channel();
                self.asks(Asked::Make(things.clone(), next));
                // Without the thread it says so.
                self.made = Some(made);
            }
            Some(things) if things.are(&self.things) => {
                let plays = !Arc::ptr_eq(&things.plays, &self.things.plays);
                (self.things.plays, self.things.seen) = (things.plays.clone(), things.seen.clone());
                (self.things.small, self.things.pictures) = (things.small.clone(), things.pictures.clone());
                // The next is told as it comes: those that show may still have other clips, and be elsewhere.
                if self.made.is_none() {
                    lock(&world.ground.sight).becomes(self.things.seen.as_ref());
                    world.fills(self.things.pictures.clone());
                    world.shows(self.things.small.clone());
                    if plays {
                        self.asks(Asked::Plays(world.plays(&self.things.plays)));
                    }
                }
            }
            _ => {}
        }
        self.world.as_ref().filter(|_| things.is_some())
    }

    /// Where the world that shows is seen from, if its app has it go to places and it rests at one.
    pub fn rests(&self) -> Option<Pose> {
        let world = self.world.as_ref().filter(|world| world.is_there())?;
        lock(&world.ground.sight).rests()
    }

    /// Goes on with this world. The last frames may still use the last one: then they are who frees it.
    fn becomes(&mut self, world: World) {
        if let Some(last) = &self.world {
            world.goes_on_from(last);
        }
        world.shows(self.things.small.clone());
        world.fills(self.things.pictures.clone());
        lock(&world.ground.sight).becomes(self.things.seen.as_ref());
        // What is new in it is there, whatever the last left out.
        let line = world.leaves(self.watch.left(), None, &world.gives());
        line.into_iter().for_each(|line| self.asks(Asked::Says(line)));
        self.asks(Asked::Plays(world.plays(&self.things.plays)));
        let last = self.world.replace(Arc::new(world));
        self.asks(Asked::Free(Box::new(last)));
    }

    fn asks(&self, one: Asked) {
        if let Some((ask, _)) = &self.maker {
            let _ = ask.send(one);
        }
    }
}

/// The shell and its window keep it until they end. They then wait for the thread, up to as long as it
/// makes what it was asked for, as the driver must not still be at work for it while the process ends.
impl Drop for Backdrop {
    fn drop(&mut self) {
        if let Some((ask, thread)) = self.maker.take() {
            drop(ask);
            // Its panic is said by itself.
            let _ = thread.join();
        }
    }
}

/// A thing in the world.
#[derive(Clone)]
pub struct Thing {
    /// Its node in its app's document, by which it is the same as it changes.
    pub node: NodeId,
    /// Which of its app's it is, for the log.
    pub nth: usize,
    /// As `Model::read` accepted it: only then has each part its parent before it, so that the way up ends.
    pub model: Arc<Model>,
    /// Those that the model names, in its order, as `Group::read` gave them, with their triangles
    /// [`in_order`](super::in_order), or what is cut out of the sharp thing takes longer.
    pub groups: Vec<Arc<Group>>,
    /// Where it stands in its world, with y up and what is ahead towards -z.
    pub pose: Pose,
    /// Whether that is from the eye wherever its world is seen from.
    pub in_sky: bool,
}

/// What of a world stays as its things change: its sky and its floor, what draws these, shades and
/// things, and what of the pictures for them is left to copy to the GPU. Dropped, it is destroyed: once
/// no world has it.
struct Ground {
    device: Arc<ash::Device>,
    memory: vk::PhysicalDeviceMemoryProperties,
    /// Of the sky, the floor, the shades, the things, the pictures on their screens and the ground of a view on one, in
    /// the order that they are drawn in.
    pipelines: Vec<Pipeline>,
    sky: Drawn,
    floor: Drawn,
    pictures: Images,
    /// Of the pictures.
    layout: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    left: Mutex<Vec<Staging>>,
    /// From where the world that shows is seen. It goes on as its things change.
    sight: Mutex<Sight>,
    /// How it sways. So does that.
    sway: Mutex<Sway>,
}

impl Ground {
    /// That with these pictures, of which nothing is copied yet.
    ///
    /// # Safety
    /// `device` is valid, `memory` its GPU's, and `render_pass` its, and `of_picture`, the layout of a picture's set.
    unsafe fn new(
        device: Arc<ash::Device>,
        memory: vk::PhysicalDeviceMemoryProperties,
        render_pass: vk::RenderPass,
        of_picture: vk::DescriptorSetLayout,
        Textures { tiles, leaves, sky, clouds, light }: Textures,
    ) -> Result<Ground> {
        // As `world.wgsl` has them.
        let pictures = [tiles, leaves, sky, clouds, light];
        // SAFETY: as the caller ensures; no padding in a `Vertex`, which is of floats.
        unsafe {
            let (mut textures, mut left) = (Vec::new(), Vec::new());
            for Texture { size, levels } in pictures {
                let levels: Vec<_> = levels.iter().map(|level| level.as_flattened()).collect();
                let (texture, staging) = staged(&device, &memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                textures.push(texture);
                left.push(staging);
            }
            let [sky, floor] =
                [dome(), floor()].map(|(corners, triangles)| mesh(&device, &memory, &corners, &triangles));
            let (sky, floor) = (Drawn::whole(sky?), Drawn::whole(floor?));
            let repeated = linear(vk::SamplerAddressMode::REPEAT);
            let (layout, sampler) = set_layout(&device, textures.len() as u32, &repeated)?;
            let pictures = images(&device, layout, textures).inspect_err(|_| {
                device.destroy_descriptor_set_layout(layout, None);
                device.destroy_sampler(sampler, None);
            })?;
            // Before the rest that may fail, so that all of it goes with it.
            let (pipelines, left) = (Vec::new(), Mutex::new(left));
            let (sight, sway) = Default::default();
            let mut ground =
                Ground { device, memory, pipelines, sky, floor, pictures, layout, sampler, left, sight, sway };
            let (sets, of_picture) = (&[layout], &[of_picture]);
            for draws in [
                Draws { sets, ..draws(shader!("world", "vs_sky"), shader!("world", "fs_sky")) },
                Draws { sets, ..draws(shader!("world", "vs_floor"), shader!("world", "fs_floor")) },
                Draws {
                    sets,
                    bindings: &[Shade::BINDING],
                    blended: true,
                    ..draws(shader!("world", "vs_shade"), shader!("world", "fs_shade"))
                },
                Draws {
                    sets,
                    bindings: &[Corner::BINDING, Place::BINDING],
                    closed: true,
                    ..draws(shader!("world", "vs_thing"), shader!("world", "fs_thing"))
                },
                Draws {
                    sets: of_picture,
                    bindings: &[Corner::BINDING, Place::BINDING],
                    constants: size_of::<Hung>(),
                    closed: true,
                    ..draws(shader!("world", "vs_picture"), shader!("world", "fs_picture"))
                },
                Draws {
                    sets,
                    bindings: &[Corner::BINDING, Place::BINDING],
                    constants: size_of::<Pane>(),
                    blended: true,
                    ..draws(shader!("world", "vs_pane"), shader!("world", "fs_pane"))
                },
                Draws {
                    sets,
                    bindings: &[Corner::BINDING, Place::BINDING],
                    closed: true,
                    ..draws(shader!("world", "vs_thing"), shader!("world", "fs_hole"))
                },
            ] {
                ground.pipelines.push(pipeline(&ground.device, render_pass, &draws)?);
            }
            Ok(ground)
        }
    }

    /// What of `thing`, one of `things`, is drawn, with so much `room`, of which it takes its own. What is about the
    /// viewer has no shade. All is reckoned as the thing is at rest, and its shade stays as it moves.
    fn meshes(
        &self,
        thing: &Thing,
        things: &Things,
        faults: &mut Vec<String>,
        room: &mut Room,
    ) -> Result<(Weighs, Meshes)> {
        let shapes = thing.placed(room, things.seen.is_some())?;
        let ends = shapes.iter().flatten().next().ok_or("nothing of it is to be seen")?.ends;
        let (under, about) = (Shade::under(ends), is_about(ends, things.seen.is_some()));
        let mut shade = None;
        if things.floor && !about && !thing.in_sky && under[0].dark > 0.0 {
            shade = Shade::fitted(under, &mut room.shaded);
            if shade.is_none() {
                faults.push(format!("thing {} of the world has no shade: there is too much of it already", thing.nth));
            }
        }
        let takes = shapes.each_ref().map(|shape| Some(shape.as_ref()?.takes()));
        let weighs = Weighs {
            node: thing.node,
            nth: thing.nth,
            takes,
            shaded: shade.is_some(),
            middle: middle(ends),
            in_sky: thing.in_sky,
            size: size(ends),
            about,
        };
        let (device, memory) = (&self.device, &self.memory);
        // SAFETY: its device, which is valid; no padding in a `Shade` or a `Corner`: they are of floats, and
        // of four bytes.
        let shade = shade.map(|shade| unsafe { mesh(device, memory, &shade, &grid(1, 1)) });
        let [high, low] = shapes.map(|shape| {
            shape.map(|Shape { corners, triangles, parts, screens, pieces, .. }| -> Result<Drawn> {
                // SAFETY: as above.
                let mesh = unsafe { mesh(device, memory, &corners, &triangles)? };
                Ok(Drawn { mesh, parts, screens, pieces })
            })
        });
        Ok((
            weighs,
            Meshes { shade: shade.transpose()?.map(Drawn::whole), high: high.transpose()?, low: low.transpose()? },
        ))
    }
}

/// Which of the `pipelines` of a `Ground` draw things, the pictures on their screens, the ground of a view on one, and
/// what cuts out what is behind it. Those before are of what `World::record` draws first.
const THINGS: usize = 3;
const PICTURES: usize = 4;
const VIEWS: usize = 5;
const HOLES: usize = 6;

/// What a world has room for still.
#[derive(Clone)]
struct Room {
    /// Of the things, each in its lowest detail, and of high detail besides.
    left: [usize; 3],
    kept: [usize; 2],
    /// Of shades, in views.
    shaded: f32,
}

impl Room {
    const ALL: Room = Room { left: MOST, kept: KEPT, shaded: SHADED };
}

/// What of a thing is drawn: its shade, if it has one, and itself in high detail or in low, as far as it has them.
struct Meshes {
    shade: Option<Drawn>,
    high: Option<Drawn>,
    low: Option<Drawn>,
}

/// The world: its ground, the shade under its things, then these. Dropped, it is destroyed: once no
/// frame uses it (`Used`).
pub struct World {
    ground: Arc<Ground>,
    /// Whether that's floor is drawn.
    floor: bool,
    /// Its things, and what these do: the parts of one after the other are the instances.
    stands: Mutex<Vec<Stands>>,
    /// The view on the screen of one of them.
    small: Mutex<Option<Arc<Small>>>,
    /// Where that was in the last frame, if it showed.
    opening: Mutex<Option<Opening>>,
    /// The pictures on others' screens, and those that are there, as the last frame had them.
    pictures: Mutex<Arc<[Fills]>>,
    filled: Mutex<Vec<Filled>>,
    /// The same as the GPU's time goes to them, and what is left out for the panels' sake.
    weighs: Vec<Weighs>,
    left: Mutex<Vec<Step>>,
    /// The nodes of the last two of them that had a view: whoever pressed in one may still look at it.
    viewed: Mutex<Vec<NodeId>>,
    /// Which of its things are to be as sharp as the panels, by their nodes, as the eyes saw them last.
    sharp: Mutex<Vec<NodeId>>,
    /// Whether a thing is on the move.
    goes_on: AtomicBool,
}

impl World {
    /// The world of these things, on this ground, and what of them is not drawn, and why: what is not a
    /// whole model, is too small or too large, reaches too far, has nothing to be seen, is one too many or
    /// has too many parts beside the others, or whose mesh can't be made.
    fn new(ground: Arc<Ground>, things: &Things) -> (World, Vec<String>) {
        let (floor, mut faults, mut room) = (things.floor, things.refused.to_vec(), Room::ALL);
        let (mut weighs, mut stands) = (Vec::new(), Vec::<Stands>::new());
        for thing in things.iter() {
            let mut less = room.clone();
            let first = 1 + stands.iter().map(|stands| stands.model.parts.len()).sum::<usize>();
            let made = if first + thing.model.parts.len() > PLACES {
                Err("there is no room for its parts".into())
            } else {
                ground.meshes(thing, things, &mut faults, &mut less)
            };
            match made {
                Ok((weight, mut meshes)) => {
                    room = less;
                    weighs.push(weight);
                    let details = [&mut meshes.high, &mut meshes.low];
                    for drawn in details.into_iter().flatten() {
                        let parts = drawn.parts.iter_mut().map(|(instance, _)| instance);
                        let screens = drawn.screens.iter_mut().map(|(_, instance, _)| instance);
                        parts.chain(screens).for_each(|instance| *instance += first as u32);
                    }
                    stands.push(Stands::new(thing, meshes, first as u32));
                }
                Err(e) => faults.push(format!("thing {} of the world is not drawn: {e}", thing.nth)),
            }
        }
        let (stands, goes_on) = (Mutex::new(stands), AtomicBool::new(false));
        let (small, opening, pictures, filled, left, viewed, sharp) = Default::default();
        let world =
            World { ground, floor, stands, small, opening, pictures, filled, weighs, left, viewed, sharp, goes_on };
        (world, faults)
    }

    /// Whether all of it is copied: it can be drawn.
    pub fn is_there(&self) -> bool {
        lock(&self.ground.left).is_empty()
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. It is copied only once these are `submitted`.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) {
        // SAFETY: as the caller ensures.
        lock(&self.ground.left).iter_mut().for_each(|left| unsafe { left.copy(commands, most) });
    }

    /// Told that the commands which copy are submitted. What it was copied from, of the pictures that
    /// are now there: no longer to be used once they are done.
    pub(super) fn submitted(&self) -> Vec<Staging> {
        lock(&self.ground.left).extract_if(.., Staging::submitted).collect()
    }

    /// Has the screen of one of its things show this view from the next frame on, or none a view.
    fn shows(&self, small: Option<Arc<Small>>) {
        let mut viewed = lock(&self.viewed);
        if let Some(small) = small.as_ref().filter(|small| viewed.first() != Some(&small.node)) {
            viewed.insert(0, small.node);
            viewed.truncate(2);
        }
        *lock(&self.small) = small;
    }

    /// Has these pictures fill its things' screens from the next frame on.
    pub(super) fn fills(&self, pictures: Arc<[Fills]>) {
        *lock(&self.pictures) = pictures;
    }

    pub(super) fn pictures(&self) -> Arc<[Fills]> {
        lock(&self.pictures).clone()
    }

    /// The nodes of its things that show a view or a picture, or whose view ended last.
    fn showing(&self) -> Vec<NodeId> {
        lock(&self.viewed).iter().copied().chain(lock(&self.pictures).iter().map(|on| on.node)).collect()
    }

    /// How it can give way to the panels, as it was seen last.
    pub(super) fn gives(&self) -> Gives {
        let (seen, flies) = {
            let sight = lock(&self.ground.sight);
            (sight.now(), sight.flies())
        };
        let is_sharp = !lock(&self.sharp).is_empty();
        Gives { flies, ..gives(&self.weighs, is_sharp, &self.showing(), &seen) }
    }

    /// Leaves this out for the panels' sake from the next frame on, but for things that it doesn't have or that it keeps
    /// as it `gives` way now: what the log is to say of it, if that is another number of steps than before, as frames
    /// `took` the GPU so long by the watch's count, of the bound it held them to, or without that as other things came, one
    /// came near or a panel closed.
    pub(super) fn leaves(&self, left: Vec<Step>, took: Option<[Duration; 2]>, gives: &Gives) -> Option<String> {
        let goes = |step: &Step| !matches!(step, Step::Thing(_)) || gives.steps.contains(step);
        let left: Vec<_> = left.into_iter().filter(goes).collect();
        let before = mem::replace(&mut *lock(&self.left), left.clone());
        // What it leaves out more now, or less.
        let [longer, shorter] = if left.len() > before.len() { [&left, &before] } else { [&before, &left] };
        let mut others = longer.iter().filter(|step| !shorter.contains(step));
        let what = others.next_back().filter(|_| left.len() != before.len()).map(|&step| self.says(step))?;
        let what = match others.count() {
            0 => what,
            more => format!("{what}, and {more} more"),
        };
        let more = gives.steps.iter().filter(|step| !left.contains(step)).count();
        let by = format!("by {} of {} steps", left.len(), left.len() + more);
        let ms = |time: Duration| 1000.0 * time.as_secs_f32();
        Some(match took.map(|took| took.map(ms)) {
            Some([took, bound]) if left.len() > before.len() => {
                // Under the bound it is these.
                let late = if took > bound { "" } else { ", and some came late" };
                let frames = format!("frames take the GPU {took:.1} ms of {bound}{late}");
                format!("The world gives way {by}, as {frames}. The last: {what}")
            }
            Some([took, bound]) => {
                let frames = format!("nine in ten frames take the GPU at most {took:.1} ms of {bound}");
                format!("The world has room again, as {frames}: it gives way {by}. Until now: {what}")
            }
            None => format!("The world is another or seen from elsewhere, or a panel closed: it gives way {by}"),
        })
    }

    /// What the log says that this step leaves out.
    fn says(&self, step: Step) -> String {
        match step {
            Step::Sharp => "what shows a view or a picture is no sharper than the others".into(),
            Step::Detail => {
                "only the nearest thing, what shows something and what little is round them are in high detail".into()
            }
            Step::Shades => "no thing has a shade".into(),
            Step::Thing(node) => {
                let thing = self.weighs.iter().find(|thing| thing.node == node);
                let [nth, triangles] = thing.map_or([0; 2], |thing| [thing.nth, thing.least()[1]]);
                format!("thing {nth} is gone, of {triangles} triangles")
            }
        }
    }

    /// Has its things play this from the next frame on, by their nodes: what the log is to say of those that don't
    /// have what they are to play, if there are any.
    fn plays(&self, plays: &[(NodeId, Plays)]) -> Option<String> {
        let mut faults = Vec::new();
        let mut all = lock(&self.stands);
        for stands in &mut *all {
            let Some((_, plays)) = plays.iter().find(|(node, _)| *node == stands.node) else { continue };
            for name in [&plays.clip, &plays.then].into_iter().flatten() {
                if stands.model.clip(name).is_none() {
                    faults.push(format!("thing {} of the world has no clip {name:?}", stands.nth));
                }
            }
            stands.plays = plays.clone();
        }
        // The next frame tells.
        self.goes_on.store(!all.is_empty(), Ordering::Relaxed);
        in_a_line(&faults)
    }

    /// Has its things go on as they moved in the `last` world, which shows no more.
    fn goes_on_from(&self, last: &World) {
        lock(&self.sharp).clone_from(&lock(&last.sharp));
        lock(&self.viewed).clone_from(&lock(&last.viewed));
        let mut last = lock(&last.stands);
        for stands in &mut *lock(&self.stands) {
            if let Some(last) = last.iter_mut().find(|last| last.node == stands.node) {
                stands.moves = mem::take(&mut last.moves);
            }
        }
    }

    /// Whether the next frame has something in it elsewhere.
    pub(super) fn goes_on(&self) -> bool {
        let pictures = self.pictures();
        let comes = lock(&self.small).is_some() || !pictures.is_empty();
        let sight = lock(&self.ground.sight);
        let pictured = pictures.iter().filter_map(|on| on.picture.as_ref()).any(|picture| picture.comes());
        let calms = comes && sight.calm() < 1.0;
        let sways = lock(&self.ground.sway).goes_on();
        self.goes_on.load(Ordering::Relaxed) || pictured || sight.goes_on() || calms || sways
    }

    /// Has all be as it is at `time`: writes where the parts of the things that are drawn are from the eye, each in
    /// its instance's place, and finds which of them are near enough for high detail. The view on a screen as it
    /// shows then, if one does: about that it sways, or about a picture that these `eyes` see, as who looks at it
    /// `leans`, unless the shell's floor is in it, which stays.
    pub(super) fn places(
        &self,
        time: Duration,
        leans: Option<Leans>,
        eyes: &[Eye],
        to: &mut [Place],
    ) -> Option<Opening> {
        let (left, mut goes_on, mut all) = (lock(&self.left).clone(), false, Vec::new());
        let (seen, calm) = {
            let mut sight = lock(&self.ground.sight);
            sight.goes(time);
            (sight.now(), sight.calm())
        };
        let (small, mut opening) = (lock(&self.small).clone(), None);
        let (pictures, mut filled, mut pictured) = (self.pictures(), Vec::new(), Vec::new());
        let mut sway = lock(&self.ground.sway);
        let few = left.contains(&Step::Detail).then(|| self.showing());
        let high = in_high(&self.weighs, few.as_deref(), &seen);
        let [world, sky] = [&seen[0], &Pose::IDENTITY].map(|from| (Place::new(from), from.scale[0]));
        let mut each_stands = lock(&self.stands);
        for (nth, (stands, high)) in each_stands.iter_mut().zip(high).enumerate() {
            stands.high = high;
            let (from, scale) = if stands.in_sky { &sky } else { &world };
            let Stands { node, model, pose, plays, moves, .. } = stands;
            let mut places = Vec::new();
            if !left.contains(&Step::Thing(*node)) {
                let poses = moves.poses(*node, model, plays, time);
                goes_on |= moves.goes_on(model);
                places = from.all(pose, &model.parts, poses);
                if let Some(small) = small.as_ref().filter(|small| small.node == stands.node) {
                    // One without the screen in this detail would have no ground for it.
                    let screen = stands.detail().and_then(|drawn| drawn.screen(small.glass.screen).next());
                    opening = screen.and_then(|_| small.at(&places, calm)).map(|opening| (opening, stands.in_sky));
                }
                if let Some(Fills { node, screen, picture }) = pictures.iter().find(|on| on.node == stands.node)
                    && let Some(on) = On::of(&stands.model, screen, &places)
                {
                    let picture = picture.clone().filter(|picture| picture.is_there());
                    // It stays with one whose next picture is still to come.
                    let may_sway = !stands.in_sky && (picture.is_some() || sway.is_on((*node, on.nth)));
                    pictured.extend(may_sway.then(|| on.about(*node, eyes)));
                    filled.extend(picture.map(|picture| Filled::on(nth, &on, picture)));
                }
            }
            all.push(places);
            stands.ball = (from.at(stands.pose.at), scale * stands.reach);
        }
        // What is in the sky stays, and nothing sways about that.
        let view = opening.as_ref().filter(|(_, in_sky)| !in_sky).map(|(opening, _)| opening.about(eyes));
        sway.goes(time, leans.filter(|_| !self.floor), view, &pictured, calm);
        let sways = sway.takes();
        let sways = |in_sky: bool| sways.as_ref().filter(|_| !in_sky);
        let mut left = &mut to[1..];
        for (stands, mut places) in each_stands.iter_mut().zip(all) {
            if let Some(place) = sways(stands.in_sky) {
                places.iter_mut().for_each(|part| *part = place.takes(part));
                stands.ball.0 = place.at(stands.ball.0);
            }
            let (to, rest) = left.split_at_mut(stands.model.parts.len());
            left = rest;
            // There are none of what isn't drawn.
            to[..places.len()].copy_from_slice(&places);
            stands.places = places;
        }
        let opening = opening.map(|(opening, in_sky)| match sways(in_sky) {
            Some(place) => opening.taken(place),
            None => opening,
        });
        self.goes_on.store(goes_on, Ordering::Relaxed);
        lock(&self.opening).clone_from(&opening);
        *lock(&self.filled) = filled;
        opening
    }

    /// Which of its things are drawn on the panels' plane if the world has one of its own, as long as there is room for
    /// that.
    fn sharp(&self, left: &[Step]) -> Vec<NodeId> {
        if left.contains(&Step::Sharp) { Vec::new() } else { lock(&self.sharp).clone() }
    }

    /// Finds which of its things are to be sharp to these `eyes`: those with pictures, first those that are so already and
    /// then from the largest on, but none that looks small, and each that doesn't fill their view with those before; or
    /// if there is none, that with the view, unless it looks small or fills theirs.
    pub(super) fn looks(&self, eyes: &[Eye]) {
        let (has_view, stands) = (lock(&self.small).as_ref().map(|small| small.node), lock(&self.stands));
        let mut sharp = lock(&self.sharp);
        // Of the `limits` the first is for what is so already, so that what moves doesn't go to and fro.
        let limit = |limits: [f32; 2], on: &Stands| limits[usize::from(!sharp.contains(&on.node))];
        let share = |on: &Stands| {
            let covers = eyes.iter().filter_map(|eye| Covers::of(&eye.world_behind, &on.detail()?.pieces, &on.places));
            covers.map(|covers| covers.share()).fold(0.0, f32::max)
        };
        let filled = lock(&self.filled);
        let others = filled.iter().map(|on| &stands[on.thing]).filter(|on| Some(on.node) != has_view);
        let mut pictured: Vec<_> = others.map(|on| (share(on), on)).collect();
        pictured.retain(|(share, on)| *share >= limit(LOOKS, on));
        // Those that are so already first: of two alike, the largest may be another in each frame.
        let was = |on: &Stands| sharp.contains(&on.node);
        pictured.sort_by(|(a, one), (b, other)| was(other).cmp(&was(one)).then(b.total_cmp(a)));
        let mut all = 0.0;
        pictured.retain(|(share, on)| {
            let fits = all + share <= limit(PICTURES_FILL, on);
            all += if fits { *share } else { 0.0 };
            fits
        });
        let mut next: Vec<_> = pictured.into_iter().map(|(_, on)| on.node).collect();
        if next.is_empty() {
            let view = stands.iter().find(|on| Some(on.node) == has_view).filter(|on| {
                let share = share(on);
                share >= limit(LOOKS, on) && share <= limit(FILLS, on)
            });
            next.extend(view.map(|on| on.node));
        }
        *sharp = next;
    }

    /// Records it at `time` for `eye`, whose part of the screen is set, with the `places` of its parts
    /// in this buffer from there on: without the things that are wholly out of its view, and without the sharp ones if
    /// it is `apart` from the panels, as those come on their plane then.
    ///
    /// # Safety
    /// It is there, and `commands` are of its device, being recorded in its render pass; the buffer is one of
    /// vertices of that device, and has the `PLACES` there.
    pub(super) unsafe fn record(
        &self,
        commands: vk::CommandBuffer,
        eye: &Eye,
        time: Duration,
        places: (vk::Buffer, u64),
        apart: bool,
    ) {
        let Ground { sky, floor, pictures, .. } = &*self.ground;
        let told = told(eye, time, self.floor, lock(&self.ground.sight).haze());
        let (left, stands) = (lock(&self.left), lock(&self.stands));
        let shown = || stands.iter().filter(|stands| !left.contains(&Step::Thing(stands.node)));
        let sharp = if apart { self.sharp(&left) } else { Vec::new() };
        let here = shown().filter(|stands| !sharp.contains(&stands.node));
        let in_view = here.filter(|&&Stands { ball: (middle, radius), .. }| shows(&told.clip, middle, radius));
        let layers = [
            vec![sky],
            Vec::from_iter(self.floor.then_some(floor)),
            shown()
                .filter(|_| !left.contains(&Step::Shades))
                .filter_map(|stands| stands.meshes.shade.as_ref())
                .collect(),
            in_view.filter_map(Stands::detail).collect(),
        ];
        for (nth, all) in layers.into_iter().enumerate() {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                self.binds(commands, nth, &told, pictures.set, places);
                all.into_iter().for_each(|drawn| self.draws(commands, drawn, drawn.parts.iter().cloned()));
            }
        }
        // SAFETY: as above.
        unsafe {
            self.hangs(commands, &told, places, &stands, |on| !sharp.contains(&stands[on.thing].node));
            self.ground_of_view(commands, eye, places, &stands, |on| !sharp.contains(&on));
        }
    }

    /// Records the sharp things in the same way, on the panels' plane, whose part for `eye` has this `height`, and what
    /// others hide of them cut out: where it did, if one is in view, so that no panel is behind them.
    ///
    /// # Safety
    /// As that of [`World::record`].
    pub(super) unsafe fn record_sharp(
        &self,
        commands: vk::CommandBuffer,
        eye: &Eye,
        time: Duration,
        places: (vk::Buffer, u64),
        height: u32,
    ) -> Option<vk::Rect2D> {
        let told = told(eye, time, self.floor, lock(&self.ground.sight).haze());
        let (left, stands) = (lock(&self.left), lock(&self.stands));
        let nodes = self.sharp(&left);
        let is_sharp = |on: &Stands| nodes.contains(&on.node);
        let sharp = stands.iter().filter(|on| is_sharp(on)).filter_map(|on| {
            let drawn = on.detail()?;
            Some((drawn, Covers::of(&told.clip, &drawn.pieces, &on.places)?))
        });
        // Each on its own, as what is before one may be behind another.
        let (sharp, covers): (Vec<_>, Vec<_>) = sharp.unzip();
        let on = Covers::on(&covers, [eye.x, eye.width, height])?;
        let set = self.ground.pictures.set;
        // SAFETY: as the caller ensures; what it is told is floats only.
        unsafe {
            self.ground.device.cmd_set_scissor(commands, 0, &[on]);
            self.binds(commands, THINGS, &told, set, places);
            sharp.into_iter().for_each(|drawn| self.draws(commands, drawn, drawn.parts.iter().cloned()));
            self.hangs(commands, &told, places, &stands, |on| is_sharp(&stands[on.thing]));
            self.binds(commands, HOLES, &told, set, places);
            for other in &*stands {
                if !is_sharp(other)
                    && !left.contains(&Step::Thing(other.node))
                    && let Some(drawn) = other.detail()
                {
                    let before = covers.iter().flat_map(|covers| {
                        drawn.pieces.iter().flat_map(|piece| {
                            let all = piece.before(covers, &other.places[piece.part]);
                            all.into_iter().map(|indices| (other.first + piece.part as u32, indices))
                        })
                    });
                    self.draws(commands, drawn, before);
                }
            }
            self.ground_of_view(commands, eye, places, &stands, |on| nodes.contains(&on));
        }
        Some(on)
    }

    /// Has what is drawn next be so by this one of the pipelines, which is `told` this and has this `set` of pictures.
    ///
    /// # Safety
    /// As that of [`World::record`], and what it is told is of floats, as many as the pipeline takes.
    unsafe fn binds<T>(
        &self,
        commands: vk::CommandBuffer,
        nth: usize,
        told: &T,
        set: vk::DescriptorSet,
        places: (vk::Buffer, u64),
    ) {
        let Ground { device, pipelines, .. } = &*self.ground;
        let (&Pipeline { layout, handle }, graphics) = (&pipelines[nth], vk::PipelineBindPoint::GRAPHICS);
        // SAFETY: as the caller ensures.
        unsafe {
            device.cmd_bind_pipeline(commands, graphics, handle);
            device.cmd_bind_descriptor_sets(commands, graphics, layout, 0, &[set], &[]);
            device.cmd_push_constants(commands, layout, STAGES, 0, bytes(told));
            device.cmd_bind_vertex_buffers(commands, 1, &[places.0], &[places.1]);
        }
    }

    /// Draws these of its instances and indices.
    ///
    /// # Safety
    /// As that of [`World::record`], with a pipeline for it bound.
    unsafe fn draws(&self, commands: vk::CommandBuffer, drawn: &Drawn, all: impl Iterator<Item = (u32, Range<u32>)>) {
        let device = &self.ground.device;
        let mut all = all.peekable();
        // SAFETY: as the caller ensures.
        unsafe {
            if all.peek().is_some() {
                drawn.mesh.bind(commands);
            }
            for (instance, Range { start, end }) in all {
                device.cmd_draw_indexed(commands, end - start, 1, start, 0, instance);
            }
        }
    }

    /// Records the pictures of these, each over its screen: those that are there, which the frame uses.
    ///
    /// # Safety
    /// As that of [`World::record`].
    unsafe fn hangs(
        &self,
        commands: vk::CommandBuffer,
        told: &Told,
        places: (vk::Buffer, u64),
        stands: &[Stands],
        these: impl Fn(&Filled) -> bool,
    ) {
        for on in lock(&self.filled).iter().filter(|on| these(on)) {
            let Stands { ball: (middle, radius), .. } = stands[on.thing];
            let set = on.picture.set().filter(|_| shows(&told.clip, middle, radius));
            let (Some(set), Some(drawn)) = (set, stands[on.thing].detail()) else { continue };
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                self.binds(commands, PICTURES, &on.told(told), set, places);
                self.draws(commands, drawn, drawn.screen(on.screen));
            }
        }
    }

    /// Records the ground of the view, over the screen that has one, if its thing is one of `these`.
    ///
    /// # Safety
    /// As that of [`World::record`].
    unsafe fn ground_of_view(
        &self,
        commands: vk::CommandBuffer,
        eye: &Eye,
        places: (vk::Buffer, u64),
        stands: &[Stands],
        these: impl Fn(NodeId) -> bool,
    ) {
        let opening = lock(&self.opening);
        let Some((opening, pane)) = opening.as_ref().and_then(|opening| Some((opening, opening.pane(eye)?))) else {
            return;
        };
        let (node, screen) = opening.screen();
        let on = stands.iter().find(|stands| stands.node == node).filter(|_| these(node));
        let Some(drawn) = on.and_then(Stands::detail) else { return };
        // SAFETY: as the caller ensures.
        unsafe {
            self.binds(commands, VIEWS, &pane, self.ground.pictures.set, places);
            self.draws(commands, drawn, drawn.screen(screen));
        }
    }
}

impl Drop for Ground {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            for &Pipeline { layout, handle } in &self.pipelines {
                self.device.destroy_pipeline(handle, None);
                self.device.destroy_pipeline_layout(layout, None);
            }
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
    }
}

/// How a layer of the world is drawn by these shaders: over what is, not blended, and without depth.
const fn draws(vertex: Shader, fragment: Shader) -> Draws<'static> {
    let constants = size_of::<Told>();
    let bindings = &[Vertex::BINDING];
    Draws { vertex, fragment, constants, sets: &[], bindings, closed: false, blended: false }
}

/// The first of the `faults` in a line, and how many there are more.
fn in_a_line(faults: &[String]) -> Option<String> {
    let (first, more) = faults.split_at(faults.len().min(FAULTS));
    let more = (!more.is_empty()).then(|| format!("and {} more faults", more.len()));
    let line = first.iter().cloned().chain(more).collect::<Vec<_>>().join("; ");
    (!line.is_empty()).then_some(line)
}

/// A mesh, and which of its indices are of which instance: that is where they are, if it is a thing's. And which of
/// these are its screens', by their numbers; and its triangles, by where they are.
struct Drawn {
    mesh: Mesh,
    parts: Parts,
    screens: Screens,
    pieces: Vec<Piece>,
}

type Parts = Vec<(u32, Range<u32>)>;
type Screens = Vec<(u8, u32, Range<u32>)>;

impl Drawn {
    fn whole(mesh: Mesh) -> Drawn {
        let parts = vec![(0, 0..mesh.indices)];
        Drawn { mesh, parts, screens: Screens::new(), pieces: Vec::new() }
    }

    /// What of it is the screen of this number: the instances, and which indices.
    fn screen(&self, screen: u8) -> impl Iterator<Item = (u32, Range<u32>)> {
        self.screens.iter().filter(move |(nth, ..)| *nth == screen).map(|(_, instance, of)| (*instance, of.clone()))
    }
}

/// A thing that is drawn: where it stands, and what it does there.
struct Stands {
    node: NodeId,
    nth: usize,
    model: Arc<Model>,
    pose: Pose,
    in_sky: bool,
    plays: Plays,
    moves: Moves,
    meshes: Meshes,
    /// How far from where it stands it may reach.
    reach: f32,
    /// As seen from the eye in the frame that is drawn: a ball that has all of it, and whether it is in high detail.
    ball: ([f32; 3], f32),
    high: bool,
    /// Where its parts are then, and which instance the first is.
    places: Vec<Place>,
    first: u32,
}

impl Stands {
    /// At rest, until it is told what it plays.
    fn new(thing: &Thing, meshes: Meshes, first: u32) -> Stands {
        let &Thing { node, nth, ref model, pose, in_sky, .. } = thing;
        let (model, plays, moves, reach) = (model.clone(), Plays::default(), Moves::default(), thing.reach());
        let (ball, high, places) = (([0.0; 3], 0.0), false, Vec::new());
        Stands { node, nth, model, pose, in_sky, plays, moves, meshes, reach, ball, high, places, first }
    }

    fn detail(&self) -> Option<&Drawn> {
        let Meshes { high, low, .. } = &self.meshes;
        if self.high { high.as_ref() } else { low.as_ref() }
    }
}

/// Corners, each in the frame of its part, and the triangles between them, each by three of their numbers;
/// which of these each part moves, and where in its frame they are; and the ends of all of it in the world, at rest.
struct Shape {
    corners: Vec<Corner>,
    triangles: Vec<u16>,
    parts: Parts,
    screens: Screens,
    pieces: Vec<Piece>,
    ends: Ends,
}

impl Shape {
    /// How many corners and triangles.
    fn takes(&self) -> [usize; 2] {
        [self.corners.len(), self.triangles.len() / 3]
    }
}

/// What of a thing the GPU's time goes to, and what decides whether it does.
struct Weighs {
    node: NodeId,
    nth: usize,
    /// How many corners and triangles it has in high detail and in low, as far as it has them.
    takes: [Option<[usize; 2]>; 2],
    shaded: bool,
    /// Where its middle is in the world, or from the eye if it is in the sky, and how long its longest side.
    middle: [f32; 3],
    in_sky: bool,
    size: f32,
    /// Whether the viewer is on, in or under it.
    about: bool,
}

impl Weighs {
    /// What it takes at the least.
    fn least(&self) -> [usize; 2] {
        self.takes.iter().flatten().last().copied().unwrap_or_default()
    }

    /// What it takes more in high detail, if it has low too.
    fn more(&self) -> Option<[usize; 2]> {
        let [Some(high), Some(low)] = self.takes else { return None };
        Some([0, 1].map(|n| high[n].saturating_sub(low[n])))
    }
}

/// How a world of these things gives way to the panels, if one `is_sharp`, and those of these nodes are `showing` a view
/// or a picture, as it is `seen` now and will be in the end: by what is seen least. First by the high detail of the others,
/// if that makes room, and by the shades, then by how sharp those are, as one may be reading there, and then thing by
/// thing: what is in the sky first, and what looks smallest. Never by one that shows something, as that can be pressed
/// too, nor by what one looks at or is on: the nearest, what is about the viewer, and what looks large, as what a card
/// that is open came out of. Nor by the lightest of the others, which make no room together.
fn gives(things: &[Weighs], is_sharp: bool, showing: &[NodeId], seen: &[Pose; 2]) -> Gives {
    let far = seen.each_ref().map(|seen| far(things, seen));
    let looks = |n: usize| far.iter().map(|far| things[n].size / far[n]).fold(0.0, f32::max);
    // As far as its next side may be; and what looks small only if there is nothing else.
    let nearest = far.each_ref().map(|far| {
        let near = |n: usize| (things[n].size < SMALL * far[n], far[n] - things[n].size / 2.0);
        let all = (0..things.len()).filter(|&n| !things[n].about && !things[n].in_sky);
        all.min_by(|&a, &b| near(a).0.cmp(&near(b).0).then(near(a).1.total_cmp(&near(b).1)))
    });
    let is_kept = |n: usize| {
        let Weighs { node, about, in_sky, .. } = things[n];
        about || showing.contains(&node) || looks(n) >= if in_sky { 1.0 } else { 0.5 } || nearest.contains(&Some(n))
    };
    let (mut kept, mut others): (Vec<_>, Vec<_>) = (0..things.len()).partition(|&n| is_kept(n));
    let [all, few] = [None, Some(showing)].map(|few| in_high(things, few, seen));
    let goes = (0..things.len()).filter(|&n| all[n] && !few[n]).filter_map(|n| things[n].more());
    let thins = goes.map(|more| more[1]).sum::<usize>() > LITTLE;
    // In the detail that they have by the time that they would go.
    let high = if thins { few } else { all };
    let takes = |n: usize| things[n].least()[1] + things[n].more().filter(|_| high[n]).map_or(0, |more| more[1]);
    others.sort_by_key(|&n| (takes(n), n));
    let mut sum = 0;
    let lightest = others.iter().take_while(|&&n| {
        sum += takes(n);
        sum <= LITTLE
    });
    kept.extend(others.drain(..lightest.count()));
    others.sort_by(|&a, &b| things[b].in_sky.cmp(&things[a].in_sky).then(looks(a).total_cmp(&looks(b))));
    let first =
        [(thins, Step::Detail), (things.iter().any(|thing| thing.shaded), Step::Shades), (is_sharp, Step::Sharp)];
    let first = first.into_iter().filter(|(any, _)| *any).map(|(_, step)| step);
    let node = |n: usize| things[n].node;
    let steps = first.chain(others.into_iter().map(node).map(Step::Thing)).collect();
    Gives { steps, kept: kept.into_iter().map(node).collect(), flies: false }
}

/// How far away the middles of these things are as their world is `seen`, in the metres of who sees it, to the size of
/// the world.
fn far(things: &[Weighs], seen: &Pose) -> Vec<f32> {
    let from = Place::new(seen);
    let far = |thing: &Weighs| {
        if thing.in_sky { away(thing.middle) } else { away(from.at(thing.middle)) / seen.scale[0] }
    };
    things.iter().map(far).collect()
}

/// Which of these things are in high detail, as their world is `seen` now and will be in the end: those that have no
/// other, and the nearest first those that look large, as far as there is room for them, also beside what is out of
/// view, so that none changes as one turns one's head. What will look large does so from twice as far. If only a `few`
/// are to be, it is the nearest of them, unless that is about the viewer, as a ground is not what one looks at, those of
/// these nodes, on whose screens something may show that they have in this detail only, and what is round one of these,
/// as the plants round an agent, the nearest first, with only a `LITTLE` more in all.
fn in_high(things: &[Weighs], few: Option<&[NodeId]>, seen: &[Pose; 2]) -> Vec<bool> {
    let [now, then] = seen.each_ref().map(|seen| far(things, seen));
    let mut left = things
        .iter()
        .map(Weighs::least)
        .fold([MOST[1], MOST[2]], |left, takes| [0, 1].map(|n: usize| left[n].saturating_sub(takes[n])));
    let mut high: Vec<_> = things.iter().map(|thing| thing.takes[1].is_none()).collect();
    let mut nearest_first: Vec<_> = (0..things.len()).filter(|&n| things[n].more().is_some()).collect();
    nearest_first.sort_by(|&a, &b| things[a].about.cmp(&things[b].about).then(now[a].total_cmp(&now[b])));
    nearest_first.retain(|&n| {
        let small = if things[n].size >= SMALL * then[n] { SMALL / 2.0 } else { SMALL };
        things[n].size >= small * now[n]
    });
    let nearest = nearest_first.first().copied().filter(|&n| !things[n].about);
    let keeps = |n: usize, few: &[NodeId]| nearest == Some(n) || few.contains(&things[n].node);
    let is_round = |n: usize, one: usize| {
        let apart = [0, 1, 2].map(|axis| things[n].middle[axis] - things[one].middle[axis]);
        !things[n].about && things[n].in_sky == things[one].in_sky && away(apart) <= things[n].size / 2.0
    };
    let mut little = LITTLE;
    for n in nearest_first {
        let Some(more) = things[n].more() else { continue };
        if more[0] <= left[0] && more[1] <= left[1] {
            left = [0, 1].map(|n| left[n] - more[n]);
            let is_one = few.is_none_or(|few| keeps(n, few));
            let mut ones = (0..things.len()).filter(|&one| few.is_some_and(|few| keeps(one, few)));
            let is_round = !is_one && more[1] <= little && ones.any(|one| is_round(n, one));
            if is_round {
                little -= more[1];
            }
            high[n] = is_one || is_round;
        }
    }
    high
}

impl Thing {
    /// Whether it is this one, of the same files and in the same place, whatever it plays.
    pub fn is(&self, other: &Thing) -> bool {
        let same = |(one, other): (&Arc<Group>, &Arc<Group>)| Arc::ptr_eq(one, other);
        (self.node, self.nth, self.pose, self.in_sky) == (other.node, other.nth, other.pose, other.in_sky)
            && Arc::ptr_eq(&self.model, &other.model)
            && self.groups.len() == other.groups.len()
            && self.groups.iter().zip(&other.groups).all(same)
    }

    /// How many things, corners and triangles it takes in high detail and in low.
    fn takes(&self) -> [[usize; 3]; 2] {
        [Detail::High, Detail::Low].map(|detail| {
            self.groups_in(detail).fold([1, 0, 0], |[things, corners, triangles], (_, group)| {
                [things, corners + group.corners.len(), triangles + group.triangles.len()]
            })
        })
    }

    /// Its shape in high detail and in low, as far as it has them and there is `room`: that takes what it has at the
    /// least, and the high detail besides only if it looks large from the world's origin, or its world may be `seen`
    /// from elsewhere and it goes with that. What there is no room for is refused before any of its corners is placed.
    fn placed(&self, room: &mut Room, seen: bool) -> Result<[Option<Shape>; 2]> {
        self.model.check(&self.groups.iter().map(|group| &**group).collect::<Vec<_>>())?;
        let Pose { at, turn, scale } = self.pose;
        if !at.iter().all(|c| c.is_finite()) || !turn.iter().map(|c| c * c).sum::<f32>().is_normal() {
            return Err("it is nowhere, or faces nowhere".into());
        }
        if !scale.iter().all(|scale| limits::SCALE.contains(scale)) {
            return Err("it is too small or too large".into());
        }
        let moves = self.model.clips.iter().any(|clip| !clip.tracks.is_empty());
        if moves && away(self.pose.at) + self.reach() >= REACH {
            return Err("it may reach too far as it moves".into());
        }
        let [high, low] = self.takes();
        let least = if low[2] > 0 { low } else { high };
        if least[2] == 0 {
            return Err("nothing of it is to be seen".into());
        }
        if (0..3).any(|n| least[n] > room.left[n]) {
            return Err("there is no room for it".into());
        }
        let low = (low[2] > 0).then(|| self.in_detail(Detail::Low)).transpose()?;
        let besides = low.as_ref().is_none_or(|low| {
            let large = seen && !self.in_sky || size(low.ends) >= SMALL * away(middle(low.ends));
            large && high[2] > 0 && high[1] <= room.kept[0] && high[2] <= room.kept[1]
        });
        let shape = besides.then(|| self.in_detail(Detail::High)).transpose()?;
        if low.is_some() && shape.is_some() {
            room.kept = [0, 1].map(|n| room.kept[n] - high[n + 1]);
        }
        room.left = [0, 1, 2].map(|n| room.left[n] - least[n]);
        Ok([shape, low])
    }

    /// How far from where it stands it may reach at the most, in whatever clips it is: each part turned as may be.
    fn reach(&self) -> f32 {
        let far = |at: [f32; 3]| at.iter().map(|c| c * c).sum::<f32>().sqrt();
        let Model { parts, groups, clips, .. } = &*self.model;
        // How far each part's own reach from it, and then those that move with it too.
        let mut reach = vec![0.0f32; parts.len()];
        for (placed, group) in groups.iter().zip(&self.groups) {
            let reach = &mut reach[usize::from(placed.part)];
            *reach = group.corners.iter().map(|corner| far(corner.at)).fold(*reach, f32::max);
        }
        let in_its = |poses: &mut dyn Iterator<Item = &Pose>, reach: f32| {
            let most = |[at, scale]: [f32; 2], pose: &Pose| {
                [at.max(far(pose.at)), pose.scale.into_iter().fold(scale, f32::max)]
            };
            let [at, scale] = poses.fold([0.0; 2], most);
            at + scale * reach
        };
        let mut all = 0.0f32;
        for (n, part) in parts.iter().enumerate().rev() {
            let tracks = clips.iter().flat_map(|clip| &clip.tracks).filter(|track| usize::from(track.part) == n);
            let mut poses = tracks.flat_map(|track| &track.keys).map(|key| &key.pose).chain([&part.rest]);
            let own = in_its(&mut poses, reach[n]);
            let under = part.parent.map_or(&mut all, |parent| &mut reach[usize::from(parent)]);
            *under = under.max(own);
        }
        self.pose.scale.into_iter().fold(0.0, f32::max) * all
    }

    /// The groups that it has in this detail, and how its model places each.
    pub(super) fn groups_in(&self, detail: Detail) -> impl Iterator<Item = (&Placed, &Group)> {
        let groups = self.model.groups.iter().zip(self.groups.iter().map(|group| &**group));
        groups.filter(move |(placed, _)| placed.detail == detail)
    }

    /// The corners and triangles that it has in this detail. It ends at the first corner too far away.
    fn in_detail(&self, detail: Detail) -> Result<Shape> {
        let within = |at: [f32; 3]| at.iter().map(|c| c * c).sum::<f32>() < REACH * REACH;
        let (mut corners, mut triangles, mut parts) = (Vec::new(), Vec::new(), Parts::new());
        let (mut screens, mut pieces, mut ends) = (Screens::new(), Vec::<Piece>::new(), [[f32::MAX, f32::MIN]; 3]);
        let places = Place::new(&Pose::IDENTITY).all(
            &self.pose,
            &self.model.parts,
            self.model.parts.iter().map(|part| part.rest),
        );
        let mut groups: Vec<_> = self.groups_in(detail).collect();
        groups.sort_by_key(|(placed, _)| placed.part);
        for (placed, group) in groups {
            let (first, from) = (corners.len() as u16, triangles.len() as u32);
            let part = usize::from(placed.part);
            if pieces.last().is_none_or(|piece| piece.part != part) {
                pieces.push(Piece::new(part));
            }
            if let Some(piece) = pieces.last_mut() {
                piece.add(group, from);
            }
            triangles.extend(group.triangles.iter().flatten().map(|corner| first + corner));
            let to = triangles.len() as u32;
            let part = placed.part.into();
            match parts.last_mut() {
                Some((last, indices)) if *last == part => indices.end = to,
                _ => parts.push((part, from..to)),
            }
            if let Material::Screen(nth) = placed.material {
                screens.push((nth, part, from..to));
            }
            let ball = match placed.material {
                Material::Satin => 0,
                Material::Metal => 1,
                Material::Glows | Material::Screen(_) => 2,
                Material::Glazed => 3,
            };
            let place = places[usize::from(placed.part)];
            for corner in &group.corners {
                let [r, g, b] = match placed.material {
                    Material::Satin | Material::Metal | Material::Glazed => {
                        corner.color.map(|c| (u16::from(c) * (128 + u16::from(corner.open) / 2) / 255) as u8)
                    }
                    Material::Glows => corner.color,
                    Material::Screen(_) => DARK,
                };
                let at = place.at(corner.at);
                if !within(at) {
                    return Err("it reaches too far".into());
                }
                for ([low, high], at) in ends.iter_mut().zip(at) {
                    (*low, *high) = (low.min(at), high.max(at));
                }
                corners.push(Corner { at: corner.at, normal: corner.normal, color: [r, g, b, ball] });
            }
        }
        Ok(Shape { corners, triangles, parts, screens, pieces, ends })
    }
}

/// The least and the most of a thing's corners along each axis, in the world.
pub(super) type Ends = [[f32; 2]; 3];

/// The longest side of what has these ends.
fn size(ends: Ends) -> f32 {
    ends.map(|[low, high]| high - low).into_iter().fold(0.0, f32::max)
}

fn middle(ends: Ends) -> [f32; 3] {
    ends.map(|[low, high]| (low + high) / 2.0)
}

/// How far that is from where the eye is, or the world's origin.
fn away(at: [f32; 3]) -> f32 {
    at.iter().map(|c| c * c).sum::<f32>().sqrt()
}

/// Whether the viewer is on, in or under what has these ends, or if their world is `seen` from elsewhere, whether its
/// origin is in it, as in a round ground.
fn is_about([across, up, along]: Ends, seen: bool) -> bool {
    let has = |[from, to]: [f32; 2]| from <= 0.0 && to >= 0.0;
    has(across) && has(along) && (!seen || has(up))
}

/// How the world is at `time`, seen by `eye`, so far `gone` in a haze; without its `floor` the sky is clear down to
/// the horizon.
fn told(eye: &Eye, time: Duration, floor: bool, gone: f32) -> Told {
    let through = |period: Duration| time.div_duration_f64(period).fract() as f32;
    let sky_to = if floor { 2.0 } else { (HIGHEST - HILLS) / (HIGHEST - LOWEST) };
    let sway = SWAYS.map(|period| SWAY * (TAU * through(period)).sin());
    Told { clip: eye.world_behind, eye: eye.at, drift: through(DRIFTS), horizon: HORIZON, sky_to, sway, gone }
}

/// The floor: rings round the viewer, closer together near by, as the haze is reckoned at their
/// corners.
fn floor() -> (Vec<Vertex>, Vec<u16>) {
    let (rings, around) = (32, 72);
    let vertices = (0..=rings).flat_map(|ring| {
        (0..=around).map(move |n| {
            let (sin, cos) = (TAU * n as f32 / around as f32).sin_cos();
            let out = FAR * (ring as f32 / rings as f32).powi(3);
            let [x, z] = [out * cos, out * sin];
            Vertex { at: [x, FLOOR, z], uv: [x / TILES[0], z / TILES[1]] }
        })
    });
    (vertices.collect(), grid(around, rings))
}

/// The dome of the sky, from the eye, closer near the horizon.
fn dome() -> (Vec<Vertex>, Vec<u16>) {
    let (up, across) = (24, 64);
    let vertices = (0..=up).flat_map(|row| {
        (0..=across).map(move |column| {
            let (turned, part) = (column as f32 / across as f32, row as f32 / up as f32);
            let rise = LOWEST + part * part * (FRAC_PI_2 - LOWEST);
            let ((sin, cos), (y, out)) = ((TAU * turned).sin_cos(), rise.sin_cos());
            // Clear of the picture's edges, over which it would go on.
            let v = ((HIGHEST - rise) / (HIGHEST - LOWEST)).clamp(0.004, 0.996);
            Vertex { at: [out * sin, y, -out * cos].map(|c| SKY * c), uv: [turned, v] }
        })
    });
    (vertices.collect(), grid(across, up))
}

/// The triangles of a grid of `across` by `up` cells, whose vertices are row by row.
fn grid(across: usize, up: usize) -> Vec<u16> {
    let cells = (0..up).flat_map(|row| (0..across).map(move |column| (row * (across + 1) + column) as u16));
    let next = across as u16 + 1;
    cells.flat_map(|at| [at, at + 1, at + next + 1, at, at + next + 1, at + next]).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use models::{Part, name};

    use super::*;
    use crate::{
        gpu::moves::tests::clip,
        scene::{CUBE, Point},
    };

    /// How many of the leaves' pictures there are to a metre of the floor, and of the clouds' to
    /// a turn round the sky, as `world.wgsl` has them.
    const LEAVES: f32 = 0.17;
    const CLOUDS: f32 = 3.0;

    /// The colour of a `cube`.
    pub const RED: [u8; 3] = [200, 30, 30];

    /// A red cube, 1 m wide, on a part that is 1 m above the model's own.
    pub fn cube(material: Material, detail: Detail) -> (Model, Group) {
        let (points, triangles) = &*CUBE;
        let corner = |&Point { at, normal }| models::Corner { at, normal, color: RED, open: 255 };
        let triangles = triangles.chunks_exact(3).map(|corners| [corners[0], corners[1], corners[2]]).collect();
        let group = Group { corners: points.iter().map(corner).collect(), triangles };
        let part = |parent, up| Part { parent, rest: Pose { at: [0.0, up, 0.0], ..Pose::IDENTITY }, role: None };
        let parts = vec![part(None, 0.0), part(Some(0), 1.0)];
        let groups = vec![Placed { group: name(&group.write().unwrap()), part: 1, material, detail }];
        (Model { parts, groups, screens: vec![], clips: vec![] }, group)
    }

    /// The instance that each part is which it draws, thing by thing.
    pub fn instances(world: &World) -> Vec<u32> {
        let stands = lock(&world.stands);
        let drawn = stands.iter().flat_map(|stands| [&stands.meshes.high, &stands.meshes.low]).flatten();
        drawn.flat_map(|drawn| &drawn.parts).map(|&(instance, _)| instance).collect()
    }

    pub fn thing(model: &Model, groups: &[&Group], pose: Pose) -> Thing {
        let groups = groups.iter().map(|&group| Arc::new(group.clone())).collect();
        Thing { node: 0, nth: 0, model: Arc::new(model.clone()), groups, pose, in_sky: false }
    }

    /// A thing that has both details is kept in both if it looks large, by its size as by its distance, or may be
    /// seen from elsewhere, as one in the sky never is, and there is room for that; else in low. One with a
    /// single detail is in that.
    #[test]
    fn a_thing_that_looks_small_is_in_low_detail() {
        let (high, group) = cube(Material::Satin, Detail::High);
        let mut both = high.clone();
        both.groups.push(Placed { detail: Detail::Low, ..both.groups[0] });
        // The low one of a single triangle, so that it is told apart.
        let low = Group { corners: group.corners.clone(), triangles: group.triangles[..1].to_vec() };
        let triangles = |model: &Model, groups: &[&Group], away: f32, size: f32, kept: usize, how: [bool; 2]| {
            let [seen, in_sky] = how;
            let pose = Pose { at: [0.0, -size, -away], scale: [size; 3], ..Pose::IDENTITY };
            let mut room = Room { left: [2, 100, 12], kept: [100, kept], ..Room::ALL };
            let shapes = Thing { in_sky, ..thing(model, groups, pose) }.placed(&mut room, seen).unwrap();
            (shapes.map(|shape| shape.map_or(0, |shape| shape.triangles.len() / 3)), room.left[2], room.kept[1])
        };
        let groups = [&group, &low];
        for size in [1.0, 2.0] {
            assert_eq!(triangles(&both, &groups, 5.0 * size, size, 12, [false; 2]), ([12, 1], 11, 0));
            assert_eq!(triangles(&both, &groups, 7.0 * size, size, 12, [false; 2]), ([0, 1], 11, 12));
        }
        assert_eq!(triangles(&both, &groups, 7.0, 1.0, 12, [true, false]), ([12, 1], 11, 0));
        assert_eq!(triangles(&both, &groups, 7.0, 1.0, 12, [true; 2]), ([0, 1], 11, 12));
        assert_eq!(triangles(&both, &groups, 5.0, 1.0, 12, [true; 2]), ([12, 1], 11, 0));
        assert_eq!(triangles(&both, &groups, 5.0, 1.0, 11, [true, false]), ([0, 1], 11, 11));
        assert_eq!(triangles(&high, &[&group], 7.0, 1.0, 0, [false; 2]), ([12, 0], 0, 0));
    }

    /// The nearest things are in high detail as they are seen now, as long as they look large and there is room beside
    /// all others: by the metres of who sees them, however large their world is. If only a few are to be so, it is the
    /// nearest, whichever that is, and what shows something; and what the viewer is on is so after all others.
    #[test]
    fn the_nearest_are_in_high_detail() {
        // Side by side, 4 m apart, and the second about the viewer.
        let weighs = |nth: usize, high: usize| Weighs {
            node: nth as u64,
            nth,
            takes: [Some([high, high]), Some([100, 100])],
            shaded: false,
            middle: [4.0 * nth as f32, 0.0, 0.0],
            in_sky: false,
            size: 1.8,
            about: nth == 1,
        };
        let from = |right: f32, back: f32, scale: f32| Pose {
            at: [-scale * right, 0.0, -scale * back],
            scale: [scale; 3],
            ..Pose::IDENTITY
        };
        let high = |high: usize, few: Option<&[NodeId]>, seen: Pose| {
            in_high(&[0, 1, 2, 3].map(|nth| weighs(nth, high)), few, &[seen; 2])
        };
        assert_eq!(high(1000, None, from(0.0, 2.0, 1.0)), [true, true, true, false]);
        assert_eq!(high(1000, None, from(12.0, 2.0, 1.0)), [false, true, true, true]);
        // A globe of it, nearby, and a large one far away.
        assert_eq!(high(1000, None, from(0.0, 2.0, 0.1)), [true, true, true, false]);
        assert_eq!(high(1000, None, from(0.0, 20.0, 0.1)), [false; 4]);
        // Room for one, and for two.
        assert_eq!(high(30_000, None, from(0.0, 2.0, 1.0)), [true, false, false, false]);
        assert_eq!(high(18_000, None, from(0.0, 2.0, 1.0)), [true, false, true, false]);
        for (right, nearest) in [(0.0, 0), (12.0, 3)] {
            let only = |also: usize| (0..4).map(|nth| nth == nearest || nth == also).collect::<Vec<_>>();
            assert_eq!(high(5000, Some(&[]), from(right, 2.0, 1.0)), only(nearest));
            assert_eq!(high(5000, Some(&[2]), from(right, 2.0, 1.0)), only(2));
        }
        // What little is round one that keeps its detail does too, but not so much, nor what is only beside it.
        let round = |high: usize, right: f32| {
            let plants = Weighs { middle: [right, -0.5, 0.0], ..weighs(3, high) };
            in_high(&[weighs(0, 9000), plants, weighs(2, 1000)], Some(&[]), &[from(0.0, 2.0, 1.0); 2])
        };
        assert_eq!(round(4000, 0.5), [true, true, false]);
        assert_eq!([round(4200, 0.5), round(4000, 1.0)], [[true, false, false]; 2]);
        // Nor more than that in all: of three the two nearest.
        let plants = |nth: usize| Weighs { middle: [0.1 * nth as f32, -0.5, 0.0], ..weighs(nth, 1600) };
        let things = [weighs(0, 9000), plants(4), plants(2), plants(3)];
        assert_eq!(in_high(&things, Some(&[]), &[from(0.0, 2.0, 1.0); 2]), [true, false, true, true]);
        // What is nearer still but looks small doesn't count as the nearest.
        let things = [Weighs { size: 0.1, ..weighs(0, 5000) }, weighs(2, 5000), weighs(3, 5000)];
        assert_eq!(in_high(&things, Some(&[]), &[from(0.0, 2.0, 1.0); 2]), [false, true, false]);
        // On the way to another it has its detail from twice as far, and the first none any more.
        let things = [0, 3].map(|nth| weighs(nth, 1000));
        let on_the_way = |back| in_high(&things, None, &[from(6.0, back, 1.0), from(12.0, 2.0, 1.0)]);
        assert_eq!([25.0, 19.0, 11.0].map(on_the_way), [[false; 2], [false, true], [false, true]]);
        // One in the sky is as near as it is from the eye, wherever its world is.
        let near_or_far = |back: f32, ahead: f32| {
            let in_sky = Weighs { middle: [0.0, 0.0, -ahead], in_sky: true, ..weighs(2, 1000) };
            let things = [weighs(0, 1000), in_sky];
            in_high(&things, None, &[from(0.0, back, 1.0); 2])
        };
        assert_eq!([near_or_far(20.0, 2.0), near_or_far(2.0, 20.0)], [[false, true], [true, false]]);
        // What has no other is in high always, and what has only low never.
        let single = [
            Weighs { takes: [Some([9; 2]), None], ..weighs(0, 9) },
            Weighs { takes: [None, Some([9; 2])], ..weighs(2, 9) },
        ];
        assert_eq!(in_high(&single, Some(&[]), &[from(0.0, 90.0, 1.0); 2]), [true, false]);
    }

    /// However many faults a world has, the log's line is short.
    #[test]
    fn faults_are_in_one_line() {
        let faults = |n: usize| in_a_line(&vec!["a fault".to_owned(); n]);
        assert!(faults(0).is_none());
        assert_eq!(faults(2).unwrap(), "a fault; a fault");
        assert_eq!(faults(65).unwrap(), "a fault; a fault; a fault; and 62 more faults");
    }

    /// A thing is where its pose has it, its parts where they rest. It
    /// takes itself, its corners and its triangles of what is left, and one that there is no room for, that
    /// has no size, that reaches too far, or of which nothing is to be seen, is refused and takes none.
    #[test]
    fn a_thing_is_placed_or_refused() {
        let (model, group) = cube(Material::Metal, Detail::Low);
        // A quarter turn to the left, and twice as large.
        let turn = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
        let pose = Pose { at: [3.0, 0.0, -5.0], turn, scale: [2.0; 3] };
        let cube = thing(&model, &[&group], pose);
        let mut room = Room { left: [3, 60, 30], ..Room::ALL };
        let [None, Some(shape)] = cube.placed(&mut room, false).unwrap() else { panic!() };
        let Shape { corners, triangles, parts, ends, .. } = shape;
        assert_eq!((corners.len(), triangles.len(), room.left), (24, 36, [2, 36, 18]));
        assert_eq!(parts, [(1, 0..36)]);
        let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(ends.iter().zip([[2.0, 4.0], [1.0, 3.0], [-6.0, -4.0]]).all(|(a, b)| near(*a, b)), "{ends:?}");
        for (corner, from) in corners.iter().zip(&group.corners) {
            assert_eq!((corner.at, corner.normal, corner.color), (from.at, from.normal, [200, 30, 30, 1]));
        }
        let refused = |thing: &Thing, left| {
            let mut room = Room { left, ..Room::ALL };
            assert!(thing.placed(&mut room, false).is_err());
            assert_eq!(room.left, left);
        };
        let left = room.left;
        for left in [[0, 36, 18], [2, 23, 18], [2, 36, 11]] {
            refused(&cube, left);
        }
        for pose in [
            Pose { at: [0.0, 0.0, -REACH], ..pose },
            Pose { scale: [2.0, 0.0, 2.0], ..pose },
            Pose { turn: [0.0; 4], ..pose },
            Pose { at: [0.0, f32::NAN, 0.0], ..pose },
        ] {
            refused(&thing(&model, &[&group], pose), left);
        }
        refused(&thing(&model, &[], pose), left);
        let nothing = Model { groups: vec![], ..model.clone() };
        refused(&thing(&nothing, &[], pose), left);
    }

    /// One that could come too far away in a clip, or between two, is refused, however near it rests.
    #[test]
    fn a_thing_that_may_move_too_far_is_refused() {
        let (mut model, group) = cube(Material::Metal, Detail::Low);
        let pose = Pose { at: [0.0, 0.0, -100.0], scale: [10.0; 3], ..Pose::IDENTITY };
        let placed = |model: &Model| thing(model, &[&group], pose).placed(&mut Room { ..Room::ALL }, false).map(|_| ());
        for (right, is) in [(8.0, true), (10.0, false)] {
            model.clips = vec![clip("away", false, 120, &[(0, 0.0), (60, right), (120, 0.0)])];
            assert_eq!(placed(&model).is_ok(), is, "{right}");
        }
        model.clips[0].tracks.clear();
        assert!(placed(&model).is_ok());
    }

    /// The triangles of a thing are part by part, whatever the order of its groups.
    #[test]
    fn each_part_has_its_triangles() {
        let (mut model, group) = cube(Material::Satin, Detail::High);
        model.groups = [1, 0, 1].map(|part| Placed { part, ..model.groups[0] }).to_vec();
        let shape = thing(&model, &[&group; 3], Pose::IDENTITY).in_detail(Detail::High).unwrap();
        assert_eq!(shape.parts, [(0, 0..36), (1, 36..108)]);
        assert_eq!(shape.ends, [[-0.5, 0.5], [-0.5, 1.5], [-0.5, 0.5]]);
        assert!((0..3).all(|nth| shape.triangles[36 * nth..][..36].iter().all(|&at| usize::from(at) / 24 == nth)));
    }

    /// A world gives way by what is seen least: the detail of what shows nothing and isn't the nearest, the shades, how
    /// sharp a view and pictures are, and then what is in the sky and what looks smallest. What shows something, the
    /// nearest, what one is on and what is near for its size always stay, by where one is and where one goes.
    #[test]
    fn a_world_gives_way_step_by_step() {
        let thing = |nth: usize, at: [f32; 3], size: f32| Weighs {
            node: nth as u64,
            nth,
            takes: [Some([100, 9000]), Some([10, 4001])],
            shaded: nth == 0,
            middle: at,
            in_sky: false,
            size,
            about: false,
        };
        let things = [
            thing(0, [0.0, 0.0, -2.0], 1.0),
            Weighs { about: true, ..thing(1, [0.0, -1.0, 0.0], 20.0) },
            thing(2, [0.0, 0.0, -9.0], 3.0),
            thing(3, [0.0, 0.0, -8.0], 2.0),
            Weighs { in_sky: true, ..thing(4, [0.0, 0.0, -5.0], 4.0) },
            thing(5, [0.0, 0.0, -20.0], 1.0),
            // Its near side is far before its middle.
            thing(6, [9.0, 0.0, 0.0], 9.0),
        ];
        let all = |steps: &[Step], nodes: &[NodeId]| {
            [steps, &nodes.iter().copied().map(Step::Thing).collect::<Vec<_>>()].concat()
        };
        let here = [Pose::IDENTITY; 2];
        let few = [Step::Detail, Step::Shades];
        let Gives { steps, kept, .. } = gives(&things, false, &[], &here);
        assert_eq!((steps, kept), (all(&few, &[4, 5, 3, 2]), vec![0, 1, 6]));
        // Little detail makes no room, unless it is that of many.
        let first = |many: u64, high: usize| {
            let one = |nth| Weighs {
                takes: [Some([high; 2]), Some([0; 2])],
                ..thing(nth as usize, [0.0, 0.0, -2.0 - nth as f32], 1.5)
            };
            gives(&(0..many).map(one).collect::<Vec<_>>(), false, &[], &here).steps[0]
        };
        assert_eq!([first(5, 1000), first(5, 1001), first(2, 4000)], [Step::Shades, Step::Detail, Step::Shades]);
        // Nor do the lightest things, in the detail that they have once what makes room of that went. The first is the
        // nearest, and the heaviest of the others looks larger than what stays.
        let go = |high: [usize; 5], low: [usize; 5]| {
            let one = |nth: usize| Weighs {
                takes: [Some([high[nth]; 2]), Some([low[nth]; 2])],
                ..thing(nth, [0.0, 0.0, -3.0 - 2.0 * nth as f32], 2.0)
            };
            let Gives { steps, kept, .. } = gives(&[0, 1, 2, 3, 4].map(one), false, &[], &here);
            let go: Vec<_> = steps.into_iter().filter(|step| matches!(step, Step::Thing(_))).collect();
            assert_eq!(go.len() + kept.len(), 5);
            go
        };
        assert_eq!(go([1000; 5], [1000; 5]), []);
        assert_eq!(go([1001; 5], [1001; 5]), [Step::Thing(4)]);
        assert_eq!(go([2000; 5], [10; 5]), []);
        let heavy = [9, 22_678, 10, 50, 720];
        assert_eq!(go(heavy, heavy), [Step::Thing(1)]);
        assert_eq!(go([9, 4000, 10, 50, 4000], [9, 4000, 10, 50, 4000]), [Step::Thing(4), Step::Thing(1)]);
        let shows = gives(&things, true, &[5, 4], &here);
        let three = [Step::Detail, Step::Shades, Step::Sharp];
        assert_eq!((shows.steps, shows.kept), (all(&three, &[3, 2]), vec![0, 1, 4, 5, 6]));
        // On the way to the one far off that is there already, and the one that it comes from still.
        let there = Pose { at: [0.0, 0.0, 18.0], ..Pose::IDENTITY };
        assert_eq!(gives(&things, false, &[], &[Pose::IDENTITY, there]).kept, [0, 1, 5, 6]);
        // What is small and near by isn't what one looks at, unless there is nothing else.
        let tiny = |nth| thing(nth, [0.0, 0.0, -1.0], 0.05);
        assert_eq!(gives(&[tiny(0), thing(1, [0.0, 0.0, -3.0], 1.0)], false, &[], &here).kept, [1]);
        assert_eq!(gives(&[tiny(0)], false, &[], &here).kept, [0]);
        // What a card came out of stays, as it is on a ground that is nearer.
        let ground = thing(0, [0.0, -3.0, 0.0], 15.0);
        let held = [
            ground,
            thing(1, [0.0, 0.0, -1.85], 1.2),
            thing(2, [0.0, 0.0, -1.7], 0.5),
            thing(3, [0.0, 0.0, -9.0], 1.2),
        ];
        assert_eq!(gives(&held, true, &[2], &here).kept, [0, 1, 2]);
        // A thing alone, in the detail that it has, has nothing to give; nor has a world of none.
        assert_eq!(gives(&[Weighs { shaded: false, ..thing(0, [0.0, 0.0, -2.0], 1.0) }], false, &[], &here).steps, []);
        assert_eq!(gives(&[], false, &[], &here).steps, []);
    }

    /// The shade under a thing on the floor is as dark as any, and there is none under a high one.
    #[test]
    fn the_shade_is_under_its_thing() {
        let (model, group) = cube(Material::Satin, Detail::High);
        let shade = |up| {
            let thing = thing(&model, &[&group], Pose { at: [2.0, up, -6.0], ..Pose::IDENTITY });
            Shade::under(thing.placed(&mut Room { ..Room::ALL }, false).unwrap()[0].as_ref().unwrap().ends)
        };
        // Its underside is half a metre above the model's origin.
        let on_floor = shade(FLOOR - 0.5);
        let middle = [0, 1, 2].map(|n| on_floor.iter().map(|corner| corner.at[n]).sum::<f32>() / 4.0);
        assert!((middle[0] - 2.0).abs() < 1e-5 && middle[1] == FLOOR && (middle[2] + 6.0).abs() < 1e-5);
        assert!(on_floor.iter().all(|corner| (corner.dark - SHADE).abs() < 1e-5));
        assert!(shade(FLOOR + 2.0).iter().all(|corner| corner.dark == 0.0));
    }

    /// What is under the feet, over the head or all round is about the viewer, and what is beside is not. In a world
    /// that is seen from elsewhere only what is all round its origin is.
    #[test]
    fn what_is_about_the_viewer() {
        let ends = |[from, to]: [[f32; 3]; 2]| [0, 1, 2].map(|axis| [from[axis], to[axis]]);
        for (at, is) in [
            ([[-9.0, -9.0, -40.0], [9.0, FLOOR, 2.0]], true),
            ([[-1.0, 2.0, -1.0], [1.0, 3.0, 1.0]], true),
            ([[-9.0, -9.0, -40.0], [9.0, FLOOR, -0.5]], false),
            ([[0.5, -1.0, -1.0], [1.0, 1.0, 1.0]], false),
        ] {
            assert_eq!(is_about(ends(at), false), is, "{at:?}");
            assert!(!is_about(ends(at), true), "{at:?}");
        }
        assert!(is_about(ends([[-25.0; 3], [25.0; 3]]), true));
    }

    /// A shade covers more of a view the nearer it is, and never more than all of it.
    #[test]
    fn a_shade_covers_a_part_of_the_view() {
        // That of a thing so wide, so far away.
        let shade = |wide: f32, away: f32| {
            let ends = [-0.5, 0.5].map(|end| end * wide);
            Shade::under([ends, [FLOOR; 2], ends.map(|end| end - away)])
        };
        let covers = |wide, away| Shade::covers(&shade(wide, away));
        // A small one: its size, as slanted and as far away as it is.
        let small = 0.12f32.powi(2) * -FLOOR / (9.0 + FLOOR * FLOOR).powf(1.5) / VIEW;
        assert!((covers(0.1, 3.0) / small - 1.0).abs() < 0.01);
        assert!(covers(0.5, 2.0) > 2.0 * covers(0.5, 3.0));
        assert!(covers(8.0, 0.0) == 1.0 && covers(100.0, 20.0) == 1.0);
    }

    /// The shades of a world cover so much at the most: one of the whole view is there in full, one that
    /// passes it goes, as do all after it, and none goes at once.
    #[test]
    fn the_shades_are_bounded() {
        let shade = |wide: f32, away: f32| {
            [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out: [f32; 2]| Shade {
                at: [wide * out[0], FLOOR, wide * out[1] - away],
                out,
                dark: SHADE,
            })
        };
        let dark = |left: &mut f32, wide| Shade::fitted(shade(wide, 2.0), left).map_or(0.0, |shade| shade[0].dark);
        // As that of an agent some 1.2 m away, which has the whole view and all of its shade.
        let near = shade(0.8, 1.2);
        assert!(Shade::covers(&near) == 1.0 && Shade::fitted(near, &mut { SHADED }).unwrap()[0].dark == SHADE);
        let mut left = SHADED;
        assert_eq!([8.0, 8.0, 0.1].map(|wide| dark(&mut left, wide)), [SHADE, 0.0, 0.0]);
        let covers = Shade::covers(&shade(0.2, 2.0));
        let [whole, half, hardly] = [0.0, 0.5, 0.99].map(|past| dark(&mut (covers - past * FADES), 0.2) / SHADE);
        assert!(whole > 0.999 && (half - 0.5).abs() < 1e-3 && hardly > 0.0 && hardly < 0.02);
    }

    /// What moves goes on as smoothly after a month as at first, and by as little: less than
    /// 5 mm of the floor and a fiftieth of a degree of the sky from a window's picture to its next.
    #[test]
    fn it_moves_slowly_and_smoothly() {
        let [world, world_behind, on_head] = Default::default();
        let eye = Eye { x: 0, width: 1, at: [0.0; 3], world, world_behind, on_head };
        for start in [Duration::ZERO, Duration::from_secs(30 * 24 * 3600)] {
            for nth in 0..200 {
                let [now, next] =
                    [nth, nth + 1].map(|nth| told(&eye, start + nth * Duration::from_millis(100), true, 0.0));
                let sways = [0, 1].map(|way| (next.sway[way] - now.sway[way]).abs() / LEAVES);
                assert!(sways.iter().all(|&by| by < 0.005) && sways != [0.0; 2], "{sways:?} m");
                let drifts = (next.drift - now.drift).rem_euclid(1.0) / CLOUDS * 360.0;
                assert!(drifts > 0.0 && drifts < 0.02, "{drifts}°");
            }
        }
    }
}
